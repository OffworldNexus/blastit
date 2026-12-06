//! The dynamic loader's view of an object: the `PT_DYNAMIC` array and the
//! `DT_STRTAB` string table it names, both by virtual address and mapped through
//! the `PT_LOAD` that holds them, exactly as `ld.so` reads them.
//!
//! The section header table is not consulted. `strip` removes it and a linker
//! writes it for debuggers, so a search path must not depend on it: a spoofed
//! table could advertise a clean `.dynstr` while the loader searches the
//! `DT_RUNPATH` its `PT_DYNAMIC` names. Every refusal here is fail-closed. An
//! address mapped by no `PT_LOAD` or by two, a dynamic array with no `DT_NULL`,
//! and two `PT_DYNAMIC` or two `DT_STRTAB` entries are all `Err`, never "no search
//! path".

use std::io::{Read, Seek};

use super::{
    Class, Elf, ElfError, MAX_DYNAMIC_STRING_BYTES, MAX_DYNAMIC_STRING_TOTAL_BYTES, c_str, le_u32,
    le_u64,
};

/// `PT_LOAD`: a segment the loader maps.
const PT_LOAD: u32 = 1;

/// `PT_DYNAMIC`: the segment that names the dynamic array.
const PT_DYNAMIC: u32 = 2;

/// `DT_NULL`: the entry that ends the dynamic array.
const DT_NULL: u64 = 0;

/// `DT_STRTAB`: the virtual address of the string table the entries index.
const DT_STRTAB: u64 = 5;

/// One `Elf*_Phdr`, with the fields the loader's mapping reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Segment {
    /// `p_type`.
    kind: u32,
    /// `p_offset`: where the segment's file bytes start.
    offset: u64,
    /// `p_vaddr`: the address the segment is mapped at.
    vaddr: u64,
    /// `p_filesz`: how many bytes of the file the segment holds.
    filesz: u64,
    /// `p_memsz`: how many bytes the loader maps; the file's, then zeros.
    memsz: u64,
}

impl Segment {
    /// The fields of one program header of `class`, or `None` when `bytes` is short.
    fn parse(class: Class, bytes: &[u8]) -> Option<Self> {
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
/// [`ElfError::AmbiguousAddress`] when more than one does: the loader would
/// read from a segment this walk cannot name, so neither is guessed.
fn load_of(segments: &[Segment], vaddr: u64) -> Result<Segment, ElfError> {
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

/// The file offset of the `len` bytes the loader reads at `vaddr`.
///
/// The whole range must lie inside the file-backed part of the one `PT_LOAD`
/// that maps `vaddr`: a byte past `p_filesz` is the loader's zero, not the
/// file's, so it is never read as data.
///
/// # Errors
///
/// [`ElfError::UnmappedAddress`] or [`ElfError::AmbiguousAddress`] from
/// [`load_of`], and [`ElfError::OutsideLoadSegment`] when the range leaves the
/// file-backed part of its segment.
fn file_offset(segments: &[Segment], vaddr: u64, len: u64) -> Result<u64, ElfError> {
    let load = load_of(segments, vaddr)?;
    let end = vaddr.checked_add(len).ok_or(ElfError::OutsideLoadSegment)?;
    let file_end = load
        .vaddr
        .checked_add(load.filesz)
        .ok_or(ElfError::OutsideLoadSegment)?;
    if end > file_end {
        return Err(ElfError::OutsideLoadSegment);
    }
    let delta = vaddr
        .checked_sub(load.vaddr)
        .ok_or(ElfError::UnmappedAddress)?;
    load.offset
        .checked_add(delta)
        .ok_or(ElfError::SectionPastEnd)
}

/// The page every `PT_LOAD` is mapped at: the floor the loader rounds to.
///
/// glibc and musl map each segment on page boundaries, so a span is measured in
/// pages. 4 KiB is the smallest page this build's targets use; a larger page only
/// widens the spans, so a check at this floor still refuses every overlap a larger
/// page would.
const PAGE: u64 = 0x1000;

/// The page-rounded span the loader maps for one `PT_LOAD`: from the page its
/// `p_vaddr` starts in, to the page after its last byte in memory.
///
/// Saturating arithmetic: a segment at the top of the address space gets a span
/// clamped to the end of the address space, which can only make the overlap check
/// refuse more, never less.
fn page_span(load: &Segment) -> (u64, u64) {
    let start = load.vaddr & !(PAGE - 1);
    let end = load
        .vaddr
        .saturating_add(load.filesz.max(load.memsz))
        .saturating_add(PAGE - 1)
        & !(PAGE - 1);
    (start, end)
}

/// The loader's placement rules for `PT_LOAD`, checked before any walk reads
/// through them.
///
/// glibc and musl map every `PT_LOAD` at page granularity, in order, with
/// `MAP_FIXED`: a later segment that shares a page with an earlier one replaces
/// the earlier one's file bytes in that page. Two segments whose page-rounded spans
/// meet therefore have no byte-exact mapping this walk could report, so they are
/// refused. A segment whose `p_vaddr` and `p_offset` disagree within a page is
/// refused too: glibc refuses that object, and the walk must not map it another way.
///
/// # Errors
///
/// [`ElfError::UnalignedLoad`] for a `PT_LOAD` with `(p_vaddr ^ p_offset) & 0xfff`
/// non-zero, and [`ElfError::OverlappingLoad`] when two page spans intersect.
fn check_loads(segments: &[Segment]) -> Result<(), ElfError> {
    let mut spans = Vec::new();
    for load in segments.iter().filter(|segment| segment.kind == PT_LOAD) {
        if (load.vaddr ^ load.offset) & (PAGE - 1) != 0 {
            return Err(ElfError::UnalignedLoad);
        }
        if load.filesz.max(load.memsz) > 0 {
            spans.push(page_span(load));
        }
    }
    // Sorted by start, every span that begins before the furthest end so far
    // shares a page with an earlier one.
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

/// The `(d_tag, d_val)` pairs of a dynamic array up to its `DT_NULL`.
///
/// The array is strided by the loader's own `Elf*_Dyn` width (16 bytes for
/// ELF64, 8 for ELF32), never by anything the file says about it.
///
/// # Errors
///
/// [`ElfError::UnterminatedDynamic`] when the array ends before a `DT_NULL`.
fn dynamic_entries(class: Class, bytes: &[u8]) -> Result<Vec<(u64, u64)>, ElfError> {
    let width = if class.is_64() { 16 } else { 8 };
    let mut entries = Vec::new();
    for chunk in bytes.chunks_exact(width) {
        let (tag, value) = if class.is_64() {
            (le_u64(chunk, 0), le_u64(chunk, 8))
        } else {
            (
                le_u32(chunk, 0).map(u64::from),
                le_u32(chunk, 4).map(u64::from),
            )
        };
        let (Some(tag), Some(value)) = (tag, value) else {
            break;
        };
        if tag == DT_NULL {
            return Ok(entries);
        }
        entries.push((tag, value));
    }
    Err(ElfError::UnterminatedDynamic)
}

/// The address of the one `DT_STRTAB` entry.
///
/// # Errors
///
/// [`ElfError::NoDynamicStringTable`] when there is none and
/// [`ElfError::DuplicateStringTable`] when there are two: the loader's choice
/// between them is not one this walk will guess.
fn string_table_of(entries: &[(u64, u64)]) -> Result<u64, ElfError> {
    let mut tables = entries
        .iter()
        .filter(|(tag, _)| *tag == DT_STRTAB)
        .map(|(_, value)| *value);
    let Some(table) = tables.next() else {
        return Err(ElfError::NoDynamicStringTable);
    };
    if tables.next().is_some() {
        return Err(ElfError::DuplicateStringTable);
    }
    Ok(table)
}

impl<F: Read + Seek> Elf<F> {
    /// Every `PT_*` program header, read one entry at a time.
    ///
    /// [`Elf::parse`] has already checked that the table lies inside the file, so
    /// each entry is a bounded read and nothing is sized by the file.
    fn segments(&mut self) -> Result<Vec<Segment>, ElfError> {
        let width = self.class.program_header_size();
        let stride = u64::try_from(self.phentsize).map_err(|_| ElfError::ProgramTableTooLarge)?;
        let mut segments = Vec::with_capacity(self.phnum);
        for index in 0..self.phnum {
            let index = u64::try_from(index).map_err(|_| ElfError::ProgramTableTooLarge)?;
            let at = index
                .checked_mul(stride)
                .and_then(|relative| self.phoff.checked_add(relative))
                .ok_or(ElfError::ProgramTableTooLarge)?;
            let bytes = self.read(at, width)?;
            segments
                .push(Segment::parse(self.class, &bytes).ok_or(ElfError::ProgramHeaderTruncated)?);
        }
        Ok(segments)
    }

    /// Every dynamic entry whose `d_tag` is `tag`, rendered through the string table.
    ///
    /// The one-tag form of [`Elf::dynamic_strings_any`]; `DT_SONAME` is read this way.
    ///
    /// # Errors
    ///
    /// The same failures [`Elf::dynamic_strings_any`] reports.
    pub fn dynamic_strings(&mut self, tag: u64, limit: u64) -> Result<Vec<String>, ElfError> {
        self.dynamic_strings_any(&[tag], limit)
    }

    /// Every dynamic entry whose `d_tag` is one of `tags`, in file order.
    ///
    /// The walk is the loader's. The `PT_DYNAMIC` array is located by its
    /// `p_vaddr` and mapped through the `PT_LOAD` that holds it, and the string
    /// table is the `DT_STRTAB` address, mapped the same way. The section header
    /// table is never read, so a stripped object is read and a spoofed one is
    /// read as the loader reads it.
    ///
    /// The interleaved walk a provenance scan needs: `DT_RPATH` and `DT_RUNPATH`
    /// come back in the order the linker wrote them, so a refusal names the first
    /// entry the loader would read. A `PT_DYNAMIC` array is read whole, under
    /// `limit`. The string table is never read whole: each matching entry reads the
    /// one NUL-terminated name at its offset, inside the segment that holds the
    /// table, and the matching entries together may read at most
    /// [`MAX_DYNAMIC_STRING_TOTAL_BYTES`].
    ///
    /// An object with no `PT_DYNAMIC` (a static binary) is
    /// [`ElfError::NoDynamic`]: it has no search path, and the caller says so.
    ///
    /// # Errors
    ///
    /// [`ElfError::UnalignedLoad`] and [`ElfError::OverlappingLoad`] when the
    /// `PT_LOAD` placement is one the loader would map over itself;
    /// [`ElfError::NoDynamic`] for no dynamic segment; [`ElfError::MultipleDynamic`]
    /// for more than one; [`ElfError::SectionTooLarge`] when the array is over
    /// `limit`; [`ElfError::UnmappedAddress`], [`ElfError::AmbiguousAddress`] and
    /// [`ElfError::OutsideLoadSegment`] when the loader's addresses do not map
    /// cleanly; [`ElfError::UnterminatedDynamic`]; [`ElfError::NoDynamicStringTable`]
    /// and [`ElfError::DuplicateStringTable`]; [`ElfError::DynamicString`] for an
    /// entry that is not a readable name; and the read failures.
    pub fn dynamic_strings_any(
        &mut self,
        tags: &[u64],
        limit: u64,
    ) -> Result<Vec<String>, ElfError> {
        let segments = self.segments()?;
        check_loads(&segments)?;
        let mut dynamics = segments
            .iter()
            .filter(|segment| segment.kind == PT_DYNAMIC)
            .copied();
        let Some(dynamic) = dynamics.next() else {
            return Err(ElfError::NoDynamic);
        };
        if dynamics.next().is_some() {
            return Err(ElfError::MultipleDynamic);
        }
        if dynamic.filesz > limit {
            return Err(ElfError::SectionTooLarge {
                size: dynamic.filesz,
            });
        }
        let len =
            usize::try_from(dynamic.filesz).map_err(|_| ElfError::SectionTooLargeToAddress)?;
        let at = file_offset(&segments, dynamic.vaddr, dynamic.filesz)?;
        let bytes = self.read(at, len)?;
        let entries = dynamic_entries(self.class, &bytes)?;
        let table = string_table_of(&entries)?;
        let load = load_of(&segments, table)?;
        let mut budget = MAX_DYNAMIC_STRING_TOTAL_BYTES;
        let mut found = Vec::new();
        for (tag, offset) in entries {
            if tags.contains(&tag) {
                found.push(self.string_at(load, table, offset, &mut budget)?);
            }
        }
        Ok(found)
    }

    /// The NUL-terminated name at `offset` from the string table at `table`,
    /// read on its own: the window is the name's own bytes, never the table.
    ///
    /// `load` is the `PT_LOAD` that holds the table. The window is the name's
    /// bytes inside that segment's file-backed part, at most
    /// [`MAX_DYNAMIC_STRING_BYTES`], and `budget` is what the enclosing walk has
    /// left: the window is charged against it before the read, so a refused name
    /// costs no I/O.
    ///
    /// # Errors
    ///
    /// [`ElfError::DynamicString`] when the name starts outside the segment, no NUL
    /// ends it inside the window, it is not UTF-8, or its window is more than
    /// `budget` has left; [`ElfError::SectionPastEnd`] when the window runs past
    /// the file's end; and [`ElfError::Io`] when the read fails.
    fn string_at(
        &mut self,
        load: Segment,
        table: u64,
        offset: u64,
        budget: &mut u64,
    ) -> Result<String, ElfError> {
        let name = table.checked_add(offset).ok_or(ElfError::DynamicString)?;
        let end = load
            .vaddr
            .checked_add(load.filesz)
            .ok_or(ElfError::DynamicString)?;
        if name < load.vaddr || name >= end {
            return Err(ElfError::DynamicString);
        }
        let window = (end - name).min(MAX_DYNAMIC_STRING_BYTES);
        let Some(left) = budget.checked_sub(window) else {
            return Err(ElfError::DynamicString);
        };
        *budget = left;
        let window = usize::try_from(window).map_err(|_| ElfError::DynamicString)?;
        let relative = name
            .checked_sub(load.vaddr)
            .ok_or(ElfError::DynamicString)?;
        let at = load
            .offset
            .checked_add(relative)
            .ok_or(ElfError::SectionPastEnd)?;
        let bytes = self.read(at, window)?;
        if !bytes.contains(&0) {
            return Err(ElfError::DynamicString);
        }
        let Some(text) = c_str(&bytes, 0) else {
            return Err(ElfError::DynamicString);
        };
        let text = std::str::from_utf8(text).map_err(|_| ElfError::DynamicString)?;
        Ok(text.to_owned())
    }
}
