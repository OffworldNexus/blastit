//! The dynamic loader's view of an object: the `PT_DYNAMIC` array, read once into a
//! [`LoaderView`], and the addresses it names, each mapped through the `PT_LOAD` that
//! holds it (the `placement` module), exactly as `ld.so` maps them.
//!
//! The section header table is not consulted. `strip` removes it and a linker writes
//! it for debuggers, so a symbol or a search path must not depend on it: a spoofed
//! table could advertise a clean `.dynstr` while the loader searches the `DT_RUNPATH`
//! its `PT_DYNAMIC` names. Every refusal here is fail-closed. An address mapped by no
//! `PT_LOAD` or by two, a dynamic array with no `DT_NULL`, and a tag named twice where
//! one value is the only reading are all `Err`, never "no value".
//!
//! [`LoaderView`] is shared by the two walks that need the dynamic array: the search
//! paths (`dynamic_strings_any`, in this module) and the symbols (the `dynsym`
//! module), so there is one reader of `PT_DYNAMIC` in the crate.

use std::io::{Read, Seek};

use super::placement::{Segment, check_loads, file_offset, load_of, load_span};
use super::{
    Class, Elf, ElfError, MAX_DYNAMIC_STRING_BYTES, MAX_DYNAMIC_STRING_TOTAL_BYTES, c_str, le_u32,
    le_u64,
};

/// `PT_DYNAMIC`: the segment that names the dynamic array.
const PT_DYNAMIC: u32 = 2;

/// `DT_NULL`: the entry that ends the dynamic array.
const DT_NULL: u64 = 0;

/// `DT_HASH`: the SysV hash table, whose `nchain` is the symbol count.
pub(super) const DT_HASH: u64 = 4;

/// `DT_STRTAB`: the virtual address of the string table the entries index.
pub(super) const DT_STRTAB: u64 = 5;

/// `DT_SYMTAB`: the virtual address of the dynamic symbol table.
pub(super) const DT_SYMTAB: u64 = 6;

/// `DT_STRSZ`: the size in bytes of the string table.
pub(super) const DT_STRSZ: u64 = 10;

/// `DT_GNU_HASH`: the GNU hash table, which the loader prefers to `DT_HASH`.
pub(super) const DT_GNU_HASH: u64 = 0x6fff_fef5;

/// `DT_VERSYM`: the table of one 16-bit version index per dynamic symbol, whose
/// `0x8000` bit marks a hidden version the unversioned lookup passes over.
pub(super) const DT_VERSYM: u64 = 0x6fff_fff0;

/// The `(d_tag, d_val)` pairs of a dynamic array up to its `DT_NULL`.
///
/// The array is strided by the loader's own `Elf*_Dyn` width (16 bytes for ELF64, 8
/// for ELF32), never by anything the file says about it.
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

/// The `PT_DYNAMIC` array, as the loader reads it: every `(d_tag, d_val)` up to its
/// `DT_NULL`, and the program headers the addresses in it are mapped through.
#[derive(Debug)]
pub(super) struct LoaderView {
    segments: Vec<Segment>,
    entries: Vec<(u64, u64)>,
}

impl LoaderView {
    /// The one value `tag` holds, when it is named once.
    ///
    /// `missing` is the refusal when no entry names `tag`; `duplicate` when two do.
    /// The loader's choice between two is not one this walk will guess.
    ///
    /// # Errors
    ///
    /// Whichever of `missing` or `duplicate` applies.
    pub(super) fn single(
        &self,
        tag: u64,
        missing: ElfError,
        duplicate: ElfError,
    ) -> Result<u64, ElfError> {
        self.optional(tag, duplicate)?.ok_or(missing)
    }

    /// The value `tag` holds, or `None` when no entry names it.
    ///
    /// # Errors
    ///
    /// `duplicate` when two entries name `tag`.
    pub(super) fn optional(&self, tag: u64, duplicate: ElfError) -> Result<Option<u64>, ElfError> {
        let mut values = self
            .entries
            .iter()
            .filter(|(entry, _)| *entry == tag)
            .map(|(_, value)| *value);
        let Some(value) = values.next() else {
            return Ok(None);
        };
        if values.next().is_some() {
            return Err(duplicate);
        }
        Ok(Some(value))
    }

    /// The file offset of the `len` bytes the loader reads at `vaddr`, inside the
    /// file-backed part of its `PT_LOAD`.
    ///
    /// # Errors
    ///
    /// As [`file_offset`].
    pub(super) fn file_offset(&self, vaddr: u64, len: u64) -> Result<u64, ElfError> {
        file_offset(&self.segments, vaddr, len)
    }

    /// The file offset of `vaddr` and the file-backed bytes the loader holds from it.
    ///
    /// # Errors
    ///
    /// As [`load_span`].
    pub(super) fn file_span(&self, vaddr: u64) -> Result<(u64, u64), ElfError> {
        load_span(&self.segments, vaddr)
    }
}

impl<F: Read + Seek> Elf<F> {
    /// Every `PT_*` program header, read one entry at a time.
    ///
    /// [`Elf::parse`] has already checked that the table lies inside the file, so each
    /// entry is a bounded read and nothing is sized by the file.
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

    /// The loader's view of this object: its checked `PT_LOAD` placement and the
    /// entries of its one `PT_DYNAMIC`.
    ///
    /// # Errors
    ///
    /// [`ElfError::UnalignedLoad`] and [`ElfError::OverlappingLoad`] when the `PT_LOAD`
    /// placement is one the loader would map over itself; [`ElfError::NoDynamic`] for
    /// no dynamic segment; [`ElfError::MultipleDynamic`] for more than one;
    /// [`ElfError::SectionTooLarge`] when the array is over `limit`;
    /// [`ElfError::OutsideLoadSegment`] when the array lies outside its file-backed
    /// part; [`ElfError::UnterminatedDynamic`] when it has no `DT_NULL`; and the read
    /// failures.
    pub(super) fn loader_view(&mut self, limit: u64) -> Result<LoaderView, ElfError> {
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
        Ok(LoaderView { segments, entries })
    }

    /// The file offset of `vaddr` and the file-backed bytes the loader holds from it,
    /// for a reader that wants one address the loader maps (a function's body, a
    /// constant it returns). The section header table is not consulted.
    ///
    /// # Errors
    ///
    /// [`ElfError::UnalignedLoad`] and [`ElfError::OverlappingLoad`] when the `PT_LOAD`
    /// placement is one the loader would map over itself, and
    /// [`ElfError::UnmappedAddress`], [`ElfError::AmbiguousAddress`] or
    /// [`ElfError::SectionPastEnd`] when `vaddr` is not one address the loader maps.
    pub fn file_span(&mut self, vaddr: u64) -> Result<(u64, u64), ElfError> {
        let segments = self.segments()?;
        check_loads(&segments)?;
        load_span(&segments, vaddr)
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
    /// The walk is the loader's. The `PT_DYNAMIC` array is located by its `p_vaddr` and
    /// mapped through the `PT_LOAD` that holds it, and the string table is the
    /// `DT_STRTAB` address, mapped the same way. The section header table is never
    /// read, so a stripped object is read and a spoofed one is read as the loader reads
    /// it.
    ///
    /// The interleaved walk a provenance scan needs: `DT_RPATH` and `DT_RUNPATH` come
    /// back in the order the linker wrote them, so a refusal names the first entry the
    /// loader would read. A `PT_DYNAMIC` array is read whole, under `limit`. The string
    /// table is never read whole: each matching entry reads the one NUL-terminated name
    /// at its offset, inside the segment that holds the table, and the matching entries
    /// together may read at most [`MAX_DYNAMIC_STRING_TOTAL_BYTES`].
    ///
    /// An object with no `PT_DYNAMIC` (a static binary) is [`ElfError::NoDynamic`]: it
    /// has no search path, and the caller says so.
    ///
    /// # Errors
    ///
    /// [`ElfError::UnalignedLoad`] and [`ElfError::OverlappingLoad`] when the `PT_LOAD`
    /// placement is one the loader would map over itself; [`ElfError::NoDynamic`] for no
    /// dynamic segment; [`ElfError::MultipleDynamic`] for more than one;
    /// [`ElfError::SectionTooLarge`] when the array is over `limit`;
    /// [`ElfError::UnmappedAddress`], [`ElfError::AmbiguousAddress`] and
    /// [`ElfError::OutsideLoadSegment`] when the loader's addresses do not map cleanly;
    /// [`ElfError::UnterminatedDynamic`]; [`ElfError::NoDynamicStringTable`] and
    /// [`ElfError::DuplicateStringTable`]; [`ElfError::DynamicString`] for an entry that
    /// is not a readable name; and the read failures.
    pub fn dynamic_strings_any(
        &mut self,
        tags: &[u64],
        limit: u64,
    ) -> Result<Vec<String>, ElfError> {
        let view = self.loader_view(limit)?;
        let table = view.single(
            DT_STRTAB,
            ElfError::NoDynamicStringTable,
            ElfError::DuplicateStringTable,
        )?;
        let load = load_of(&view.segments, table)?;
        let mut budget = MAX_DYNAMIC_STRING_TOTAL_BYTES;
        let mut found = Vec::new();
        for (tag, offset) in &view.entries {
            if tags.contains(tag) {
                found.push(self.string_at(load, table, *offset, &mut budget)?);
            }
        }
        Ok(found)
    }

    /// The NUL-terminated name at `offset` from the string table at `table`, read on
    /// its own: the window is the name's own bytes, never the table.
    ///
    /// `load` is the `PT_LOAD` that holds the table. The window is the name's bytes
    /// inside that segment's file-backed part, at most [`MAX_DYNAMIC_STRING_BYTES`],
    /// and `budget` is what the enclosing walk has left: the window is charged against
    /// it before the read, so a refused name costs no I/O.
    ///
    /// # Errors
    ///
    /// [`ElfError::DynamicString`] when the name starts outside the segment, no NUL ends
    /// it inside the window, it is not UTF-8, or its window is more than `budget` has
    /// left; [`ElfError::SectionPastEnd`] when the window runs past the file's end; and
    /// [`ElfError::Io`] when the read fails.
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
