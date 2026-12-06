//! Where the loader maps each address: the `PT_LOAD` segments, the placement rules
//! the loader enforces on them, and the file bytes behind an address.
//!
//! glibc and musl map every `PT_LOAD` on whole pages, in order. A walk that reads an
//! address therefore reads the one segment that maps it, and never a byte past that
//! segment's file-backed part (`p_filesz`): the loader's bytes there are zeros, not the
//! file's. Two segments that share a page, or a segment whose `p_vaddr` and `p_offset`
//! disagree within a page, are refused, because the loader would map one over the
//! other or refuse the object.

use super::{Class, ElfError, le_u32, le_u64};

/// `PT_LOAD`: a segment the loader maps.
const PT_LOAD: u32 = 1;

/// The page every `PT_LOAD` is mapped at: the floor the loader rounds to.
///
/// glibc and musl map each segment on page boundaries, so a span is measured in pages.
/// 4 KiB is the smallest page this build's targets use; a larger page only widens the
/// spans, so a check at this floor still refuses every overlap a larger page would.
const PAGE: u64 = 0x1000;

/// One `Elf*_Phdr`, with the fields the loader's mapping reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Segment {
    /// `p_type`.
    pub(super) kind: u32,
    /// `p_offset`: where the segment's file bytes start.
    pub(super) offset: u64,
    /// `p_vaddr`: the address the segment is mapped at.
    pub(super) vaddr: u64,
    /// `p_filesz`: how many bytes of the file the segment holds.
    pub(super) filesz: u64,
    /// `p_memsz`: how many bytes the loader maps; the file's, then zeros.
    pub(super) memsz: u64,
}

impl Segment {
    /// The fields of one program header of `class`, or `None` when `bytes` is short.
    pub(super) fn parse(class: Class, bytes: &[u8]) -> Option<Self> {
        match class {
            Class::Elf64 => Some(Self {
                kind: le_u32(bytes, 0x00)?,
                offset: le_u64(bytes, 0x08)?,
                vaddr: le_u64(bytes, 0x10)?,
                filesz: le_u64(bytes, 0x20)?,
                memsz: le_u64(bytes, 0x28)?,
            }),
            Class::Elf32 => Some(Self {
                kind: le_u32(bytes, 0x00)?,
                offset: u64::from(le_u32(bytes, 0x04)?),
                vaddr: u64::from(le_u32(bytes, 0x08)?),
                filesz: u64::from(le_u32(bytes, 0x10)?),
                memsz: u64::from(le_u32(bytes, 0x14)?),
            }),
        }
    }

    /// Whether the loader maps `vaddr` into this segment's memory image.
    fn maps(&self, vaddr: u64) -> bool {
        self.vaddr <= vaddr
            && self
                .vaddr
                .checked_add(self.memsz)
                .is_some_and(|end| vaddr < end)
    }
}

/// The one `PT_LOAD` that maps `vaddr`.
///
/// # Errors
///
/// [`ElfError::UnmappedAddress`] when no segment maps it and
/// [`ElfError::AmbiguousAddress`] when more than one does: the loader would read from
/// a segment this walk cannot name, so neither is guessed.
pub(super) fn load_of(segments: &[Segment], vaddr: u64) -> Result<Segment, ElfError> {
    let mut loads = segments
        .iter()
        .filter(|segment| segment.kind == PT_LOAD && segment.maps(vaddr));
    let Some(load) = loads.next() else {
        return Err(ElfError::UnmappedAddress);
    };
    if loads.next().is_some() {
        return Err(ElfError::AmbiguousAddress);
    }
    Ok(*load)
}

/// The file offset of `vaddr`, and how many file-backed bytes the loader holds from it
/// to the end of its `PT_LOAD`.
///
/// A byte past `p_filesz` is the loader's zero, not the file's, so the count stops at
/// `p_filesz`: a read never takes a zero as data.
///
/// # Errors
///
/// [`ElfError::UnmappedAddress`] or [`ElfError::AmbiguousAddress`] from [`load_of`],
/// and [`ElfError::SectionPastEnd`] when the file offset itself overflows.
pub(super) fn load_span(segments: &[Segment], vaddr: u64) -> Result<(u64, u64), ElfError> {
    let load = load_of(segments, vaddr)?;
    let file_end = load
        .vaddr
        .checked_add(load.filesz)
        .ok_or(ElfError::OutsideLoadSegment)?;
    let delta = vaddr
        .checked_sub(load.vaddr)
        .ok_or(ElfError::UnmappedAddress)?;
    let offset = load
        .offset
        .checked_add(delta)
        .ok_or(ElfError::SectionPastEnd)?;
    Ok((offset, file_end.saturating_sub(vaddr)))
}

/// The file offset of the `len` bytes the loader reads at `vaddr`.
///
/// The whole range must lie inside the file-backed part of the one `PT_LOAD` that maps
/// `vaddr`, so a byte past `p_filesz` is never read as data.
///
/// # Errors
///
/// [`ElfError::UnmappedAddress`], [`ElfError::AmbiguousAddress`] from [`load_span`],
/// and [`ElfError::OutsideLoadSegment`] when the range leaves the file-backed part.
pub(super) fn file_offset(segments: &[Segment], vaddr: u64, len: u64) -> Result<u64, ElfError> {
    let (offset, available) = load_span(segments, vaddr)?;
    if len > available {
        return Err(ElfError::OutsideLoadSegment);
    }
    Ok(offset)
}

/// The page-rounded span the loader maps for one `PT_LOAD`: from the page its `p_vaddr`
/// starts in, to the page after its last byte in memory.
///
/// Saturating arithmetic: a segment at the top of the address space gets a span clamped
/// to the end of the address space, which can only make the overlap check refuse more,
/// never less.
fn page_span(load: &Segment) -> (u64, u64) {
    let start = load.vaddr & !(PAGE - 1);
    let end = load
        .vaddr
        .saturating_add(load.filesz.max(load.memsz))
        .saturating_add(PAGE - 1)
        & !(PAGE - 1);
    (start, end)
}

/// The loader's placement rules for `PT_LOAD`, checked before any walk reads through
/// them.
///
/// glibc and musl map every `PT_LOAD` at page granularity, in order, with `MAP_FIXED`:
/// a later segment that shares a page with an earlier one replaces the earlier one's
/// file bytes in that page. Two segments whose page-rounded spans meet therefore have
/// no byte-exact mapping this walk could report, so they are refused. A segment whose
/// `p_vaddr` and `p_offset` disagree within a page is refused too: glibc refuses that
/// object, and the walk must not map it another way.
///
/// # Errors
///
/// [`ElfError::UnalignedLoad`] for a `PT_LOAD` with `(p_vaddr ^ p_offset) & 0xfff`
/// non-zero, and [`ElfError::OverlappingLoad`] when two page spans intersect.
pub(super) fn check_loads(segments: &[Segment]) -> Result<(), ElfError> {
    let mut spans = Vec::new();
    for load in segments.iter().filter(|segment| segment.kind == PT_LOAD) {
        if (load.vaddr ^ load.offset) & (PAGE - 1) != 0 {
            return Err(ElfError::UnalignedLoad);
        }
        if load.filesz.max(load.memsz) > 0 {
            spans.push(page_span(load));
        }
    }
    // Sorted by start, every span that begins before the furthest end so far shares a
    // page with an earlier one.
    spans.sort_unstable();
    let mut reach = 0;
    for (start, end) in spans {
        if start < reach {
            return Err(ElfError::OverlappingLoad);
        }
        reach = reach.max(end);
    }
    Ok(())
}
