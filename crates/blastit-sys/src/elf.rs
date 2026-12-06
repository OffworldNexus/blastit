//! A bounds-checked, panic-free reader for the parts of an ELF object blastit
//! inspects statically.
//!
//! Two places in blastit read an ELF object **without loading it**: the boot's
//! `DT_RPATH`/`DT_RUNPATH` provenance scan (`blastit::host`) and the `.dynsym`
//! walks of the `entrypoint php` discovery gate and the Python loader gate
//! (`blastit_view_php::discovery`, `blastit_py_sapi::loader`). Both are handed a
//! file a deployment may not control, so both need the same guarantee: every
//! offset and length is checked against the file's own length before a byte is
//! read, and a truncated or hostile object is an [`ElfError`], never a panic.
//!
//! Each walk reads the part of the object its consumer needs. A search path is
//! what the **dynamic loader** searches, so only that walk follows the program
//! headers: the `PT_DYNAMIC` array and the `DT_STRTAB` it names, each mapped
//! through the `PT_LOAD` that holds it (the `dynamic` module). The `.dynsym` walk
//! reads the **section** header table, because the gates name symbols by their
//! section; the loader itself resolves symbols through `DT_SYMTAB` and the hash
//! table, not through sections. So a stripped object has no `.dynsym` walk here,
//! and that walk refuses it, while the search-path walk still reads it.
//!
//! This module knows an ELF class, its program and section headers and the
//! little-endian widths; it does **not** know what a segment *means*: `DT_RPATH`
//! is the provenance scan's vocabulary and a Zend symbol the PHP gate's, so each
//! keeps its own thin walk on top of [`Elf`].
//!
//! # Rules this module implements
//!
//! * **Little-endian, both classes.** Every object blastit embeds is
//!   little-endian, so a big-endian one is refused ([`ElfError::BigEndian`])
//!   rather than misread; ELF32 and ELF64 differ only in field width.
//! * **No `unsafe`, no `mmap`, no `dlopen`.** [`Elf`] wraps a `Read + Seek` the
//!   caller already opened read-only and reads at most one entry at a time.
//! * **No panics on file bytes.** Extractions go through [`slice::get`] with
//!   `checked_add`/`checked_mul`; a short read or an oversized length is an `Err`.
//! * **The caller owns the bound.** A section or a dynamic array is read only
//!   under the limit the caller's own walk is willing to allocate: this layer
//!   never decides on its behalf.
//! * **The loader's view decides.** A search path is read where the loader reads
//!   it. A section table may be absent (`strip`) or lie about the object, so it
//!   is never the source of a search path, and an address the loader would map
//!   twice, or not at all, is refused rather than guessed.
//!
//! ```
//! use std::io::Cursor;
//!
//! use blastit_sys::elf::Elf;
//!
//! let text = Cursor::new(b"not an ELF object".to_vec());
//! assert!(Elf::parse(text).is_err(), "a text file is refused, not panicked on");
//! ```

use std::io::{self, Read, Seek, SeekFrom};

mod dynamic;

/// The four bytes every ELF object starts with.
const MAGIC: &[u8; 4] = b"\x7fELF";

/// The size of `e_ident`: the part of the header both classes spell identically.
const IDENT_LEN: usize = 16;

/// `EI_CLASS`: a 32-bit object.
const ELFCLASS32: u8 = 1;

/// `EI_CLASS`: a 64-bit object.
const ELFCLASS64: u8 = 2;

/// `EI_DATA`: little-endian. The only byte order this build reads.
const ELFDATA2LSB: u8 = 1;

/// `SHT_STRTAB`: a string table.
pub const SHT_STRTAB: u32 = 3;

/// `SHT_DYNAMIC`: the section holding an object's dynamic array.
pub const SHT_DYNAMIC: u32 = 6;

/// `SHT_DYNSYM`: the dynamic symbol table.
pub const SHT_DYNSYM: u32 = 11;

/// `STT_FUNC`: a symbol whose value is code.
pub const STT_FUNC: u8 = 2;

/// `SHN_UNDEF`: the symbol is imported, not defined by this object.
pub const SHN_UNDEF: u16 = 0;

/// The largest section any walk in blastit reads into memory.
///
/// A `libphp`/`libpython` `.dynsym` is tens of kilobytes; this is the bound that
/// keeps a hostile file from being an allocation.
pub const MAX_SECTION_BYTES: u64 = 64 * 1024 * 1024;

/// The longest name a dynamic entry may point at (`DT_RPATH`, `DT_RUNPATH`,
/// `DT_NEEDED`, `DT_SONAME`).
///
/// A dynamic walk never reads a whole string table: it reads the one
/// NUL-terminated name each entry points at, at most this many bytes of it. A
/// search-path element is a directory name and `PATH_MAX` is 4096, so a name
/// with no NUL inside that window is refused, never read on.
pub const MAX_DYNAMIC_STRING_BYTES: u64 = 4096;

/// The most bytes one dynamic walk may read from its string table, summed over
/// every entry it matches.
///
/// Each matching entry costs a seek and a read of up to
/// [`MAX_DYNAMIC_STRING_BYTES`], and a 1 MiB dynamic array holds about 65 000
/// `DT_RUNPATH` entries: without a total the walk would pay for all of them. A
/// real object carries a handful of search paths, so the budget admits sixteen
/// full windows and refuses the seventeenth.
pub const MAX_DYNAMIC_STRING_TOTAL_BYTES: u64 = 64 * 1024;

/// `SHF_WRITE`: the section is writable — never where a compile-time string is.
pub const SHF_WRITE: u64 = 0x1;

/// `SHF_ALLOC`: the section is mapped into the process image.
pub const SHF_ALLOC: u64 = 0x2;

/// Which width of ELF header, program header and section header a walk is reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// 32-bit (`e_ident[EI_CLASS] == 1`).
    Elf32,
    /// 64-bit (`e_ident[EI_CLASS] == 2`).
    Elf64,
}

impl Class {
    /// Whether this is the 64-bit class, which is the only thing most field
    /// tables turn on.
    #[must_use]
    pub const fn is_64(self) -> bool {
        matches!(self, Self::Elf64)
    }

    /// The size of the ELF header.
    #[must_use]
    pub const fn header_size(self) -> usize {
        match self {
            Self::Elf32 => 52,
            Self::Elf64 => 64,
        }
    }

    /// The size of one `Elf*_Phdr`: the only `e_phentsize` a program header table
    /// may declare.
    #[must_use]
    pub const fn program_header_size(self) -> usize {
        match self {
            Self::Elf32 => 32,
            Self::Elf64 => 56,
        }
    }

    /// The smallest `e_shentsize` that is a real section header.
    #[must_use]
    pub const fn section_header_size(self) -> usize {
        match self {
            Self::Elf32 => 40,
            Self::Elf64 => 64,
        }
    }

    /// The size of one `Elf*_Sym`: the stride a `.dynsym` is read at, whatever
    /// its section header says.
    #[must_use]
    pub const fn symbol_entry_size(self) -> usize {
        match self {
            Self::Elf32 => 16,
            Self::Elf64 => 24,
        }
    }

    /// The offset of `st_shndx` in one `Elf*_Sym`.
    const fn symbol_shndx_offset(self) -> usize {
        match self {
            Self::Elf32 => 14,
            Self::Elf64 => 6,
        }
    }
}

/// Why an object could not be read.
///
/// Every case is an object this build refuses to inspect, so every case is an
/// `Err` at the caller's boundary; none of them is ever a panic and none of them
/// is ever read as "no such segment" or "no such section".
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ElfError {
    /// The first four bytes are not `\x7fELF`, or there are fewer than four.
    #[error("no ELF magic")]
    NoMagic,

    /// The magic is there, but `e_ident` is cut short.
    #[error("it is shorter than an ELF identification")]
    IdentTooShort,

    /// `e_ident[EI_CLASS]` is neither 1 (32-bit) nor 2 (64-bit). The byte stays
    /// in the error for a caller that wants it; the sentence both callers print
    /// leaves it out, because a number a broken file carried is not actionable.
    #[error("not an ELF file: unknown class")]
    UnknownClass(u8),

    /// `e_ident[EI_DATA]` says big-endian.
    #[error("a big-endian ELF object: only little-endian objects are embedded")]
    BigEndian,

    /// The file ends before the header does.
    #[error("the header is truncated")]
    HeaderTruncated,

    /// `e_phentsize` is not the size of one program header of this class. glibc
    /// refuses any other size, so the table is refused rather than read at a stride
    /// the loader would not use.
    #[error("a program header table whose entries are not program headers")]
    ProgramEntriesWrongSize,

    /// `e_phentsize * e_phnum` does not fit a `u64`.
    #[error("the program header table is too large")]
    ProgramTableTooLarge,

    /// `e_phoff + e_phentsize * e_phnum` is past the end of the file.
    #[error("the program header table is past the end of the file")]
    ProgramTablePastEnd,

    /// The bytes read at a program header do not hold every field.
    #[error("a program header is truncated")]
    ProgramHeaderTruncated,

    /// The object has more than one `PT_DYNAMIC`: the loader reads one of them and
    /// this build cannot tell which, so it reads neither.
    #[error("it has more than one dynamic segment")]
    MultipleDynamic,

    /// No `PT_LOAD` maps an address the loader reads from.
    #[error("an address the loader reads from is not mapped by any segment")]
    UnmappedAddress,

    /// More than one `PT_LOAD` maps an address the loader reads from.
    #[error("an address the loader reads from is mapped by more than one segment")]
    AmbiguousAddress,

    /// Dynamic data the loader reads lies outside the file-backed part of its
    /// `PT_LOAD`, in the zero-filled memory the file does not hold.
    #[error("dynamic data lies outside the file-backed part of its segment")]
    OutsideLoadSegment,

    /// Two `PT_LOAD` segments share a page. The loader maps each on whole pages in
    /// order, so the later one replaces the earlier one's bytes in that page.
    #[error("two loadable segments share a page, so the loader maps one over the other")]
    OverlappingLoad,

    /// A `PT_LOAD`'s `p_vaddr` and `p_offset` disagree within a page, which the
    /// loader refuses.
    #[error("a loadable segment's address and file offset are not congruent within a page")]
    UnalignedLoad,

    /// The dynamic array has no `DT_NULL` inside its `PT_DYNAMIC`.
    #[error("its dynamic array has no DT_NULL terminator")]
    UnterminatedDynamic,

    /// `e_shnum` is zero, so there is no section header table to read a section from.
    #[error("it has no section headers")]
    NoSections,

    /// `e_shentsize` is smaller than a section header.
    #[error("a section header table whose entries are too small")]
    SectionEntriesTooSmall,

    /// `e_shentsize * e_shnum` does not fit a `u64`.
    #[error("the section header table is too large")]
    SectionTableTooLarge,

    /// `e_shoff + e_shentsize * e_shnum` is past the end of the file.
    #[error("the section header table is past the end of the file")]
    SectionTablePastEnd,

    /// A section index is past the table.
    #[error("section {index} is past the section table")]
    SectionIndexOutOfRange {
        /// The index that was asked for.
        index: usize,
    },

    /// The bytes read at a section header do not hold every field.
    #[error("the section header is truncated")]
    SectionHeaderTruncated,

    /// A section's `sh_size` (or a dynamic array's `p_filesz`) is larger than the
    /// caller's own limit.
    #[error("a {size}-byte section is larger than this build will inspect")]
    SectionTooLarge {
        /// The size the header states.
        size: u64,
    },

    /// `sh_offset + sh_size` overflowed or ran past the end of the file.
    #[error("a section runs past the end of the file")]
    SectionPastEnd,

    /// A section's length does not fit this build's `usize`.
    #[error("a section is larger than this build can address")]
    SectionTooLargeToAddress,

    /// The object has no `.dynsym` section.
    #[error("it has no .dynsym section")]
    NoDynsym,

    /// The object has no `PT_DYNAMIC` segment: it is static, so it has no search path.
    #[error("it has no dynamic segment")]
    NoDynamic,

    /// The dynamic array names no `DT_STRTAB`, or the `.dynsym` names no string table.
    #[error("it names no string table")]
    NoDynamicStringTable,

    /// The dynamic array names two `DT_STRTAB` entries.
    #[error("its dynamic array names more than one string table")]
    DuplicateStringTable,

    /// A `dyn_tag` value does not name a string this build can read, or the
    /// names the walk has read so far have spent its
    /// [`MAX_DYNAMIC_STRING_TOTAL_BYTES`].
    #[error("a dynamic string entry is not a string this build can read")]
    DynamicString,

    /// `seek`/`read` on the file the caller opened failed.
    #[error("the file could not be read ({0})")]
    Io(#[from] io::Error),
}

/// The fields of one section header (`sh_*`) a walk reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionHeader {
    /// `sh_name`: the offset in the section-name table (`e_shstrndx`).
    pub name: u32,
    /// `sh_type`: one of the `SHT_*` values.
    pub kind: u32,
    /// `sh_flags`: the `SHF_*` bits.
    pub flags: u64,
    /// `sh_addr`: the address the section is mapped at, or zero.
    pub addr: u64,
    /// `sh_offset`: the section's first byte in the file.
    pub offset: u64,
    /// `sh_size`: its length in bytes.
    pub size: u64,
    /// `sh_link`: the section-table index the section refers to.
    pub link: u32,
    /// `sh_info`: the section's type-dependent extra information.
    pub info: u32,
    /// `sh_addralign`: its alignment.
    pub addralign: u64,
    /// `sh_entsize`: what the header says one entry is. A `.dynsym` walk does
    /// not use it: the symbol stride is the class's own.
    pub entsize: u64,
}

/// An ELF object that is open behind `reader`, with its headers checked.
///
/// [`Elf::parse`] is the only constructor, and it refuses everything a walk below
/// it could not trust: a short identification, an unknown class, the wrong byte
/// order, a truncated header, and a program or section header table that is
/// present but does not fit the file. An object with **no** section table is
/// accepted (a stripped object is still loadable); the walks that need sections
/// report [`ElfError::NoSections`]. Everything after that — a program header, a
/// section header, a segment's bytes, a section looked up by name — is one
/// bounds-checked read, so the callers keep their own domain walks instead of
/// re-deriving offsets.
#[derive(Debug)]
pub struct Elf<F> {
    reader: F,
    class: Class,
    machine: u16,
    phoff: u64,
    phentsize: usize,
    phnum: usize,
    shoff: u64,
    shentsize: usize,
    shnum: usize,
    file_len: u64,
}

impl<F: Read + Seek> Elf<F> {
    /// Checks the header of the object `reader` is open on, and the tables it
    /// names.
    ///
    /// The program header table is checked whenever `e_phnum > 0`, because the
    /// dynamic loader reads it. The section header table is checked only when
    /// `e_shnum > 0`: a stripped object has none, and a walk that needs one is told
    /// so by [`Elf::section`].
    ///
    /// # Errors
    ///
    /// [`ElfError`] for a file that is not a little-endian ELF, for a header or a
    /// present table that does not fit the file, and for any `seek`/`read` failure.
    /// Under four bytes is [`ElfError::NoMagic`]; `\x7fELF` under sixteen is
    /// `IdentTooShort`.
    pub fn parse(mut reader: F) -> Result<Self, ElfError> {
        let file_len = reader.seek(SeekFrom::End(0)).map_err(ElfError::Io)?;
        reader.seek(SeekFrom::Start(0)).map_err(ElfError::Io)?;
        let mut ident = Vec::with_capacity(IDENT_LEN);
        reader
            .by_ref()
            .take(IDENT_LEN as u64)
            .read_to_end(&mut ident)
            .map_err(ElfError::Io)?;
        if ident.get(..MAGIC.len()) != Some(MAGIC.as_slice()) {
            return Err(ElfError::NoMagic);
        }
        if ident.len() < IDENT_LEN {
            return Err(ElfError::IdentTooShort);
        }
        let class = match ident.get(4).copied() {
            Some(ELFCLASS32) => Class::Elf32,
            Some(ELFCLASS64) => Class::Elf64,
            Some(other) => return Err(ElfError::UnknownClass(other)),
            None => return Err(ElfError::IdentTooShort),
        };
        if ident.get(5).copied() != Some(ELFDATA2LSB) {
            return Err(ElfError::BigEndian);
        }
        let header_len = class.header_size();
        if file_len < header_len as u64 {
            return Err(ElfError::HeaderTruncated);
        }
        let mut head = vec![0_u8; header_len];
        reader.seek(SeekFrom::Start(0)).map_err(ElfError::Io)?;
        reader.read_exact(&mut head).map_err(ElfError::Io)?;
        let machine = le_u16(&head, 0x12).ok_or(ElfError::HeaderTruncated)?;
        // `e_phoff` and `e_shoff` are the only fields that change width between the
        // classes; the `u16` fields after them keep their order.
        let (phoff, shoff, ph_at, sh_at) = match class {
            Class::Elf64 => (le_u64(&head, 0x20), le_u64(&head, 0x28), 0x36, 0x3a),
            Class::Elf32 => (
                le_u32(&head, 0x1c).map(u64::from),
                le_u32(&head, 0x20).map(u64::from),
                0x2a,
                0x2e,
            ),
        };
        let phoff = phoff.ok_or(ElfError::HeaderTruncated)?;
        let shoff = shoff.ok_or(ElfError::HeaderTruncated)?;
        let phentsize = usize::from(le_u16(&head, ph_at).ok_or(ElfError::HeaderTruncated)?);
        let phnum = usize::from(le_u16(&head, ph_at + 2).ok_or(ElfError::HeaderTruncated)?);
        let shentsize = usize::from(le_u16(&head, sh_at).ok_or(ElfError::HeaderTruncated)?);
        let shnum = usize::from(le_u16(&head, sh_at + 2).ok_or(ElfError::HeaderTruncated)?);
        // `e_shstrndx` has no reader left, but a header too short to hold it is
        // still refused here, as it always was.
        le_u16(&head, sh_at + 4).ok_or(ElfError::HeaderTruncated)?;
        if phnum > 0 {
            if phentsize != class.program_header_size() {
                return Err(ElfError::ProgramEntriesWrongSize);
            }
            let table_len = u64::try_from(phentsize)
                .ok()
                .and_then(|entsize| entsize.checked_mul(u64::try_from(phnum).ok()?))
                .ok_or(ElfError::ProgramTableTooLarge)?;
            let table_end = phoff
                .checked_add(table_len)
                .ok_or(ElfError::ProgramTableTooLarge)?;
            if table_end > file_len {
                return Err(ElfError::ProgramTablePastEnd);
            }
        }
        if shnum > 0 {
            if shentsize < class.section_header_size() {
                return Err(ElfError::SectionEntriesTooSmall);
            }
            let table_len = u64::try_from(shentsize)
                .ok()
                .and_then(|entsize| entsize.checked_mul(u64::try_from(shnum).ok()?))
                .ok_or(ElfError::SectionTableTooLarge)?;
            let table_end = shoff
                .checked_add(table_len)
                .ok_or(ElfError::SectionTableTooLarge)?;
            if table_end > file_len {
                return Err(ElfError::SectionTablePastEnd);
            }
        }
        Ok(Self {
            reader,
            class,
            machine,
            phoff,
            phentsize,
            phnum,
            shoff,
            shentsize,
            shnum,
            file_len,
        })
    }

    /// The width of this object's header, program headers and section headers.
    #[must_use]
    pub fn class(&self) -> Class {
        self.class
    }

    /// `e_machine`: which instruction set the object was built for.
    #[must_use]
    pub fn machine(&self) -> u16 {
        self.machine
    }

    /// The file's length in bytes, as [`Elf::parse`] saw it.
    #[must_use]
    pub fn file_len(&self) -> u64 {
        self.file_len
    }

    /// How many section headers the table holds: zero for a stripped object.
    #[must_use]
    pub fn section_count(&self) -> usize {
        self.shnum
    }

    /// The section header at `index`.
    ///
    /// # Errors
    ///
    /// [`ElfError::NoSections`] when the object has no section header table at
    /// all, [`ElfError::SectionIndexOutOfRange`] for an index at or past
    /// [`Elf::section_count`], and [`ElfError::Io`] when the file cannot be read
    /// at the table offset.
    pub fn section(&mut self, index: usize) -> Result<SectionHeader, ElfError> {
        if self.shnum == 0 {
            return Err(ElfError::NoSections);
        }
        if index >= self.shnum {
            return Err(ElfError::SectionIndexOutOfRange { index });
        }
        let index = u64::try_from(index).map_err(|_| ElfError::SectionIndexOutOfRange { index })?;
        let entsize = u64::try_from(self.shentsize).map_err(|_| ElfError::SectionTableTooLarge)?;
        let at = index
            .checked_mul(entsize)
            .and_then(|at| self.shoff.checked_add(at))
            .ok_or(ElfError::SectionTableTooLarge)?;
        let bytes = self.read(at, self.shentsize)?;
        SectionHeader::parse(self.class, &bytes).ok_or(ElfError::SectionHeaderTruncated)
    }

    /// `len` bytes at `offset`, refused when the range is not inside the file.
    ///
    /// # Errors
    ///
    /// [`ElfError::SectionPastEnd`] when `offset + len` overflows or is past the
    /// file's end, [`ElfError::SectionTooLargeToAddress`] when `len` does not fit
    /// this build, and [`ElfError::Io`] when the read fails.
    pub fn read(&mut self, offset: u64, len: usize) -> Result<Vec<u8>, ElfError> {
        let length = u64::try_from(len).map_err(|_| ElfError::SectionTooLargeToAddress)?;
        let end = offset.checked_add(length).ok_or(ElfError::SectionPastEnd)?;
        if end > self.file_len {
            return Err(ElfError::SectionPastEnd);
        }
        self.reader
            .seek(SeekFrom::Start(offset))
            .map_err(ElfError::Io)?;
        let mut bytes = vec![0_u8; len];
        self.reader.read_exact(&mut bytes).map_err(ElfError::Io)?;
        Ok(bytes)
    }

    /// A section's bytes, refused when it is larger than `limit`.
    ///
    /// `limit` is the caller's own allocation bound: the walks in blastit inspect
    /// tens of kilobytes of symbols, and this layer must not decide that a 4 GiB
    /// section is fine.
    ///
    /// # Errors
    ///
    /// [`ElfError::SectionTooLarge`] when `sh_size` is over `limit`,
    /// [`ElfError::SectionPastEnd`] when `sh_offset + sh_size` leaves the file,
    /// [`ElfError::SectionTooLargeToAddress`] when the size does not fit this
    /// build, and [`ElfError::Io`] when the read fails.
    pub fn section_bytes(
        &mut self,
        section: &SectionHeader,
        limit: u64,
    ) -> Result<Vec<u8>, ElfError> {
        if section.size > limit {
            return Err(ElfError::SectionTooLarge { size: section.size });
        }
        let len = usize::try_from(section.size).map_err(|_| ElfError::SectionTooLargeToAddress)?;
        self.read(section.offset, len)
    }

    /// The first section of `kind`, or `None`.
    ///
    /// # Errors
    ///
    /// [`ElfError::NoSections`] when the object has no section header table.
    fn section_by_kind(&mut self, kind: u32) -> Result<Option<SectionHeader>, ElfError> {
        if self.shnum == 0 {
            return Err(ElfError::NoSections);
        }
        for index in 0..self.shnum {
            let section = self.section(index)?;
            if section.kind == kind {
                return Ok(Some(section));
            }
        }
        Ok(None)
    }

    /// Every symbol in `.dynsym`, with `st_shndx` honoured: `defined` is false
    /// for `SHN_UNDEF`, so an object that merely **imports** a name is never
    /// reported as exporting it.
    ///
    /// The table is strided by the class's `Elf*_Sym` width (24 bytes for ELF64,
    /// 16 for ELF32) and never by the section's `sh_entsize`: a hostile
    /// `sh_entsize` must not change which bytes are symbols. The table and its
    /// linked string table are read whole under `limit`, so the symbol count is
    /// bounded by `limit / width`.
    ///
    /// # Errors
    ///
    /// [`ElfError::NoSections`] when the object has no section header table,
    /// [`ElfError::NoDynsym`] when it has no `.dynsym`, [`ElfError::NoDynamicStringTable`]
    /// when the `.dynsym` does not link a string table, and the section-read
    /// failures.
    pub fn dynsym_symbols(&mut self, limit: u64) -> Result<Vec<ElfSymbol>, ElfError> {
        let Some(dynsym) = self.section_by_kind(SHT_DYNSYM)? else {
            return Err(ElfError::NoDynsym);
        };
        let strings = self.section(usize::try_from(dynsym.link).unwrap_or(usize::MAX))?;
        if strings.kind != SHT_STRTAB {
            return Err(ElfError::NoDynamicStringTable);
        }
        let names = self.section_bytes(&strings, limit)?;
        let table = self.section_bytes(&dynsym, limit)?;
        let stride = self.class.symbol_entry_size();
        let shndx_at = self.class.symbol_shndx_offset();
        let mut symbols = Vec::new();
        for symbol in table.chunks_exact(stride) {
            let Some(offset) = le_u32(symbol, 0) else {
                continue;
            };
            let Some(name) = c_str(&names, usize::try_from(offset).unwrap_or(usize::MAX)) else {
                continue;
            };
            symbols.push(ElfSymbol {
                name: String::from_utf8_lossy(name).into_owned(),
                defined: le_u16(symbol, shndx_at).unwrap_or(SHN_UNDEF) != SHN_UNDEF,
                kind: symbol.get(4).copied().unwrap_or(0) & 0x0f,
                value: symbol_value(self.class, symbol),
                size: symbol_size(self.class, symbol),
            });
        }
        Ok(symbols)
    }

    /// [`Elf::dynsym_symbols`] without the body fields: the shape a gate that
    /// only asks "is this name exported here?" needs.
    ///
    /// # Errors
    ///
    /// Everything [`Elf::dynsym_symbols`] reports.
    pub fn dynsym_names(&mut self, limit: u64) -> Result<Vec<DynSymbol>, ElfError> {
        Ok(self
            .dynsym_symbols(limit)?
            .into_iter()
            .map(|symbol| DynSymbol {
                name: symbol.name,
                defined: symbol.defined,
            })
            .collect())
    }
}

/// One `.dynsym` entry, with the identity fact a gate needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynSymbol {
    /// The symbol's name, from `.dynstr`.
    pub name: String,
    /// `st_shndx != SHN_UNDEF`: this object defines it rather than importing it.
    pub defined: bool,
}

/// One `.dynsym` entry, including the body fields a decoder reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElfSymbol {
    /// The symbol's name, from `.dynstr`.
    pub name: String,
    /// `st_shndx != SHN_UNDEF`.
    pub defined: bool,
    /// `st_info`'s type nibble (`STT_FUNC` is 2).
    pub kind: u8,
    /// `st_value`: the load address of the body.
    pub value: u64,
    /// `st_size`: the body's length in bytes.
    pub size: u64,
}

/// `st_value` of one `Elf*_Sym`.
fn symbol_value(class: Class, symbol: &[u8]) -> u64 {
    match class {
        Class::Elf64 => le_u64(symbol, 8).unwrap_or(0),
        Class::Elf32 => le_u32(symbol, 4).map(u64::from).unwrap_or(0),
    }
}

/// `st_size` of one `Elf*_Sym`.
fn symbol_size(class: Class, symbol: &[u8]) -> u64 {
    match class {
        Class::Elf64 => le_u64(symbol, 16).unwrap_or(0),
        Class::Elf32 => le_u32(symbol, 8).map(u64::from).unwrap_or(0),
    }
}

impl SectionHeader {
    /// Parses one section header of `class` from `bytes`.
    fn parse(class: Class, bytes: &[u8]) -> Option<Self> {
        match class {
            Class::Elf64 => Some(Self {
                name: le_u32(bytes, 0x00)?,
                kind: le_u32(bytes, 0x04)?,
                flags: le_u64(bytes, 0x08)?,
                addr: le_u64(bytes, 0x10)?,
                offset: le_u64(bytes, 0x18)?,
                size: le_u64(bytes, 0x20)?,
                link: le_u32(bytes, 0x28)?,
                info: le_u32(bytes, 0x2c)?,
                addralign: le_u64(bytes, 0x30)?,
                entsize: le_u64(bytes, 0x38)?,
            }),
            Class::Elf32 => Some(Self {
                name: le_u32(bytes, 0x00)?,
                kind: le_u32(bytes, 0x04)?,
                flags: u64::from(le_u32(bytes, 0x08)?),
                addr: u64::from(le_u32(bytes, 0x0c)?),
                offset: u64::from(le_u32(bytes, 0x10)?),
                size: u64::from(le_u32(bytes, 0x14)?),
                link: le_u32(bytes, 0x18)?,
                info: le_u32(bytes, 0x1c)?,
                addralign: u64::from(le_u32(bytes, 0x20)?),
                entsize: u64::from(le_u32(bytes, 0x24)?),
            }),
        }
    }
}

/// The NUL-terminated name at `offset`, or `None` when `offset` is past the
/// table.
///
/// Public because every caller that reads a `.dynstr`/`.shstrtab` (this crate's
/// walkers, the PHP gate's body decode, the boot's provenance scan) must spell
/// the same bounds check once.
#[must_use]
pub fn c_str(bytes: &[u8], offset: usize) -> Option<&[u8]> {
    let rest = bytes.get(offset..)?;
    let end = rest
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(rest.len());
    rest.get(..end)
}

/// A little-endian `u16` at `offset`, or `None` past the end.
#[must_use]
pub fn le_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice: [u8; 2] = bytes.get(offset..offset.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_le_bytes(slice))
}

/// A little-endian `u32` at `offset`, or `None` past the end.
#[must_use]
pub fn le_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice: [u8; 4] = bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(slice))
}

/// A little-endian `u64` at `offset`, or `None` past the end.
#[must_use]
pub fn le_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice: [u8; 8] = bytes.get(offset..offset.checked_add(8)?)?.try_into().ok()?;
    Some(u64::from_le_bytes(slice))
}

// The one surviving non-§7 suite in this crate: a malformed ELF object cannot be
// produced by any end-to-end run of the real binary (the binary either refuses to
// boot or never writes one), so these byte-level refusals are only reachable here.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::io::Cursor;

    use super::*;

    /// The largest section either walk would ask for, for the positive cases.
    const LIMIT: u64 = 64 * 1024 * 1024;

    /// A little-endian ELF64 header for a file of `len` bytes whose section
    /// table starts at `shoff` and holds `shnum` entries of `shentsize` bytes.
    /// There is no program header table (`e_phnum == 0`).
    fn elf64_file(shoff: u64, shentsize: u16, shnum: u16, len: usize) -> Vec<u8> {
        let mut file = vec![0_u8; 64.max(len)];
        file[..4].copy_from_slice(MAGIC);
        file[4] = ELFCLASS64;
        file[5] = ELFDATA2LSB;
        file[6] = 1;
        file[0x28..0x30].copy_from_slice(&shoff.to_le_bytes());
        file[0x3a..0x3c].copy_from_slice(&shentsize.to_le_bytes());
        file[0x3c..0x3e].copy_from_slice(&shnum.to_le_bytes());
        file.truncate(len);
        file
    }

    /// An ELF64 object with two sections: the null header, then one at `offset`
    /// holding `size` bytes, named by itself (`e_shstrndx = 1`).
    fn elf64_with_one_section(offset: u64, size: u64) -> Vec<u8> {
        let shoff = 128u64;
        let mut file = elf64_file(shoff, 64, 2, 256);
        file[0x3e..0x40].copy_from_slice(&1u16.to_le_bytes());
        let at = usize::try_from(shoff).unwrap() + 64;
        file[at + 4..at + 8].copy_from_slice(&SHT_STRTAB.to_le_bytes());
        file[at + 0x18..at + 0x20].copy_from_slice(&offset.to_le_bytes());
        file[at + 0x20..at + 0x28].copy_from_slice(&size.to_le_bytes());
        file
    }

    #[test]
    fn a_file_with_no_elf_magic_is_refused() {
        for (label, image) in [
            ("empty", Vec::new()),
            ("short magic", b"\x7fEL".to_vec()),
            ("text", b"this is not an ELF object".to_vec()),
        ] {
            let err = Elf::parse(Cursor::new(image)).expect_err(label);
            assert!(matches!(err, ElfError::NoMagic), "{label}: {err}");
        }
    }

    #[test]
    fn a_truncated_identification_is_refused() {
        // The magic and the class are there; `e_ident` is not.
        let err = Elf::parse(Cursor::new(elf64_file(0, 64, 1, 12))).expect_err("12-byte e_ident");
        assert!(matches!(err, ElfError::IdentTooShort), "{err}");
    }

    #[test]
    fn a_class_or_byte_order_this_build_cannot_read_is_refused() {
        let mut unknown = elf64_file(0, 64, 1, 128);
        unknown[4] = 3;
        let err = Elf::parse(Cursor::new(unknown)).expect_err("class 3");
        assert!(matches!(err, ElfError::UnknownClass(3)), "{err}");
        // The shared sentence names no number, so both callers print the same
        // clause without either of them stripping the byte.
        assert_eq!(err.to_string(), "not an ELF file: unknown class");

        let mut big = elf64_file(0, 64, 1, 128);
        big[5] = 2;
        let err = Elf::parse(Cursor::new(big)).expect_err("a big-endian object");
        assert!(matches!(err, ElfError::BigEndian), "{err}");
    }

    #[test]
    fn a_truncated_header_is_refused() {
        let err = Elf::parse(Cursor::new(elf64_file(0, 64, 1, 40))).expect_err("40 of 64 bytes");
        assert!(matches!(err, ElfError::HeaderTruncated), "{err}");
    }

    #[test]
    fn a_section_table_past_the_end_of_the_file_is_refused() {
        let err = Elf::parse(Cursor::new(elf64_file(4096, 64, 2, 128))).expect_err("e_shoff 4096");
        assert!(matches!(err, ElfError::SectionTablePastEnd), "{err}");

        // 60 000 entries of 64 bytes is a 3.7 MiB table in a 128-byte file, and
        // the widest `u16` fields must not wrap the multiplication either.
        let err =
            Elf::parse(Cursor::new(elf64_file(64, 64, 60_000, 128))).expect_err("60 000 entries");
        assert!(matches!(err, ElfError::SectionTablePastEnd), "{err}");
        let err = Elf::parse(Cursor::new(elf64_file(64, u16::MAX, u16::MAX, 256)))
            .expect_err("0xffff entries of 0xffff bytes");
        assert!(matches!(err, ElfError::SectionTablePastEnd), "{err}");
    }

    #[test]
    fn an_object_with_no_section_table_is_accepted_and_its_sections_are_refused() {
        // A stripped object: `e_shnum == 0`. There is no table to check, so the
        // object parses, and a walk that asks for a section is told there are none.
        let mut elf = Elf::parse(Cursor::new(elf64_file(64, 64, 0, 128)))
            .expect("a stripped object is not refused at parse");
        assert_eq!(elf.section_count(), 0);
        let err = elf.section(0).expect_err("there are no sections");
        assert!(matches!(err, ElfError::NoSections), "{err}");
    }

    #[test]
    fn a_section_table_with_tiny_entries_is_refused() {
        let err = Elf::parse(Cursor::new(elf64_file(64, 32, 1, 128))).expect_err("32-byte entries");
        assert!(matches!(err, ElfError::SectionEntriesTooSmall), "{err}");
    }

    #[test]
    fn a_section_that_wraps_the_file_length_is_refused() {
        // `sh_offset = u64::MAX`, `sh_size = 16`: `offset + size` overflows.
        let mut elf = Elf::parse(Cursor::new(elf64_with_one_section(u64::MAX, 16)))
            .expect("the header is still well-formed");
        let section = elf.section(1).expect("the only section");
        let err = elf
            .section_bytes(&section, LIMIT)
            .expect_err("offset + size wraps");
        assert!(matches!(err, ElfError::SectionPastEnd), "{err}");
    }

    #[test]
    fn a_section_over_the_callers_limit_is_refused() {
        let mut elf =
            Elf::parse(Cursor::new(elf64_with_one_section(64, 16))).expect("a well-formed object");
        let section = elf.section(1).expect("the only section");
        let err = elf
            .section_bytes(&section, 4)
            .expect_err("a 16-byte section under a 4-byte limit");
        assert!(
            matches!(err, ElfError::SectionTooLarge { size } if size == 16),
            "{err}"
        );
    }

    #[test]
    fn a_section_index_past_the_table_is_refused() {
        let mut elf =
            Elf::parse(Cursor::new(elf64_with_one_section(64, 16))).expect("a well-formed object");
        let err = elf.section(2).expect_err("index 2 of 2");
        assert!(
            matches!(err, ElfError::SectionIndexOutOfRange { index: 2 }),
            "{err}"
        );
    }
}
