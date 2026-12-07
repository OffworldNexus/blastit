//! A bounds-checked, panic-free reader for the parts of an ELF object blastit
//! inspects statically.
//!
//! Two places in blastit read an ELF object **without loading it**: the boot's
//! `DT_RPATH`/`DT_RUNPATH` provenance scan (`blastit::host`) and the symbol gates of
//! the `entrypoint php` discovery and the Python loader (`blastit_view_php::discovery`,
//! `blastit_py_sapi::loader`). Both are handed a file a deployment may not control,
//! so both need the same guarantee: every offset and length is checked against the
//! file's own length before a byte is read, and a truncated or hostile object is an
//! [`ElfError`], never a panic.
//!
//! The reader answers the question the dynamic loader answers: **what the loader
//! resolves**. A `PT_DYNAMIC` names the tables (`DT_SYMTAB`, `DT_STRTAB`, `DT_STRSZ`
//! and the hash table), each address is mapped through the `PT_LOAD` that holds it
//! (the `placement` module), and the symbols come from those tables (the `dynsym`
//! module). [`Elf::resolve`] answers the loader's own question, which definition a
//! name gives (the `lookup` module): it walks the hash chain of that name's bucket. The section header table is never read for a symbol or a search path:
//! `strip` removes it and a linker writes it for debuggers, so a spoofed table can
//! advertise a clean `.dynsym` while the loader resolves the one the dynamic segment
//! names. A stripped object is read in full. Its section table, when present, is
//! checked for bounds only. A cut one is refused as a conservative blastit choice,
//! not as a loader rule: the loader never reads the section table, so it would map
//! such an object (the refusal is tracked as a follow-up).
//!
//! This module knows an ELF class, its program headers and the little-endian widths;
//! it does **not** know what a segment *means*: `DT_RPATH` is the provenance scan's
//! vocabulary and a Zend symbol the PHP gate's, so each keeps its own thin walk on
//! top of [`Elf`].
//!
//! # Rules this module implements
//!
//! * **Little-endian, both classes.** Every object blastit embeds is little-endian,
//!   so a big-endian one is refused ([`ElfError::BigEndian`]) rather than misread;
//!   ELF32 and ELF64 differ only in field width.
//! * **No `unsafe`, no `mmap`, no `dlopen`.** [`Elf`] wraps a `Read + Seek` the caller
//!   already opened read-only and reads at most one table at a time.
//! * **No panics on file bytes.** Extractions go through [`slice::get`] with
//!   `checked_add`/`checked_mul`; a short read or an oversized length is an `Err`.
//! * **The caller owns the bound.** A table is read only under the limit the caller's
//!   own walk is willing to allocate: this layer never decides on its behalf.
//! * **The loader's view decides.** An address the loader would map twice, or not at
//!   all, is refused rather than guessed, and a table is strided by its class's own
//!   entry width, never by anything the file says about the entry.
//!
//! ```
//! use std::io::Cursor;
//!
//! use blastit_sys::elf::Elf;
//!
//! let text = Cursor::new(b"not an ELF object".to_vec());
//! assert!(Elf::parse(text).is_err(), "a text file is refused, not panicked on");
//! ```

use std::io::{Read, Seek, SeekFrom};

mod consts;
mod dynamic;
mod dynsym;
mod error;
mod lookup;
mod placement;

pub use consts::{
    MAX_DYNAMIC_STRING_BYTES, MAX_DYNAMIC_STRING_TOTAL_BYTES, MAX_TABLE_BYTES, SHN_ABS, SHN_UNDEF,
    STB_GLOBAL, STB_GNU_UNIQUE, STB_LOCAL, STB_WEAK, STT_COMMON, STT_FILE, STT_FUNC, STT_GNU_IFUNC,
    STT_NOTYPE, STT_OBJECT, STT_SECTION, STT_TLS, STV_HIDDEN, STV_INTERNAL,
};
pub use error::ElfError;

use consts::{ELFCLASS32, ELFCLASS64, ELFDATA2LSB, IDENT_LEN, MAGIC};

/// Which width of ELF header, program header and symbol a walk is reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// 32-bit (`e_ident[EI_CLASS] == 1`).
    Elf32,
    /// 64-bit (`e_ident[EI_CLASS] == 2`).
    Elf64,
}

impl Class {
    /// Whether this is the 64-bit class, which is the only thing most field tables
    /// turn on.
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

    /// The size of one `Elf*_Phdr`: the only `e_phentsize` a program header table may
    /// declare.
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

    /// The size of one `Elf*_Sym`: the stride a dynamic symbol table is read at.
    #[must_use]
    pub const fn symbol_entry_size(self) -> usize {
        match self {
            Self::Elf32 => 16,
            Self::Elf64 => 24,
        }
    }
}

/// An ELF object that is open behind `reader`, with its headers checked.
///
/// [`Elf::parse`] is the only constructor, and it refuses everything a walk below it
/// could not trust: a short identification, an unknown class, the wrong byte order,
/// a truncated header, and a program or section header table that is present but
/// does not fit the file. An object with **no** section table is accepted (a
/// stripped object is still loadable). Everything after that — a program header, a
/// segment's bytes, a table the loader names — is one bounds-checked read, so the
/// callers keep their own domain walks instead of re-deriving offsets.
#[derive(Debug)]
pub struct Elf<F> {
    reader: F,
    class: Class,
    machine: u16,
    phoff: u64,
    phentsize: usize,
    phnum: usize,
    file_len: u64,
}

impl<F: Read + Seek> Elf<F> {
    /// Checks the header of the object `reader` is open on, and the tables it names.
    ///
    /// The program header table is checked whenever `e_phnum > 0`, because the dynamic
    /// loader reads it. The section header table is checked for bounds whenever
    /// `e_shnum > 0`, and never read: no walk in this crate takes a symbol or a search
    /// path from it. The bounds refusal of a cut section table is conservative: the
    /// loader ignores that table, so blastit refuses a file the loader would map.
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
        // `e_phoff`, `e_shoff` are the only fields that change width between the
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
            file_len,
        })
    }

    /// The width of this object's header, program headers and symbols.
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

    /// `len` bytes at `offset`, refused when the range is not inside the file.
    ///
    /// # Errors
    ///
    /// [`ElfError::SectionPastEnd`] when `offset + len` overflows or is past the file's
    /// end, [`ElfError::SectionTooLargeToAddress`] when `len` does not fit this build,
    /// and [`ElfError::Io`] when the read fails.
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
}

/// One dynamic symbol, with the identity fact a gate needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynSymbol {
    /// The symbol's name, from the dynamic string table.
    pub name: String,
    /// `st_shndx != SHN_UNDEF`: this object defines it rather than importing it.
    pub defined: bool,
}

/// One dynamic symbol, including the body fields a decoder reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElfSymbol {
    /// The symbol's name, from the dynamic string table.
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

/// The NUL-terminated name at `offset`, or `None` when `offset` is past the table.
///
/// Public because every caller that reads a string table (this crate's walkers, the
/// PHP gate's body decode, the boot's provenance scan) must spell the same bounds
/// check once.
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

    /// A little-endian ELF64 header for a file of `len` bytes whose section table
    /// starts at `shoff` and holds `shnum` entries of `shentsize` bytes. There is no
    /// program header table (`e_phnum == 0`).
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
        // The shared sentence names no number, so both callers print the same clause
        // without either of them stripping the byte.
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
    // A conservative refusal, not a loader rule: the loader ignores the section table
    // and would map this object, but blastit cannot check a table that runs past the
    // file, so it refuses it at parse (see the module doc).
    fn a_section_table_past_the_end_of_the_file_is_conservatively_refused_at_parse() {
        let err = Elf::parse(Cursor::new(elf64_file(4096, 64, 2, 128))).expect_err("e_shoff 4096");
        assert!(matches!(err, ElfError::SectionTablePastEnd), "{err}");

        // 60 000 entries of 64 bytes is a 3.7 MiB table in a 128-byte file, and the
        // widest `u16` fields must not wrap the multiplication either.
        let err =
            Elf::parse(Cursor::new(elf64_file(64, 64, 60_000, 128))).expect_err("60 000 entries");
        assert!(matches!(err, ElfError::SectionTablePastEnd), "{err}");
        let err = Elf::parse(Cursor::new(elf64_file(64, u16::MAX, u16::MAX, 256)))
            .expect_err("0xffff entries of 0xffff bytes");
        assert!(matches!(err, ElfError::SectionTablePastEnd), "{err}");
    }

    #[test]
    fn a_stripped_object_is_accepted_and_its_section_table_is_never_read() {
        // `e_shnum == 0`: there is no section table to check, and the object parses.
        // A garbage `e_shoff` with `e_shnum == 0` is not read either, so it is no
        // refusal: the loader does not read it.
        let elf = Elf::parse(Cursor::new(elf64_file(0xffff_ffff, 64, 0, 128)))
            .expect("a stripped object is not refused at parse");
        assert_eq!(elf.file_len(), 128);
    }

    #[test]
    fn a_section_table_with_tiny_entries_is_refused() {
        let err = Elf::parse(Cursor::new(elf64_file(64, 32, 1, 128))).expect_err("32-byte entries");
        assert!(matches!(err, ElfError::SectionEntriesTooSmall), "{err}");
    }

    #[test]
    fn a_read_that_wraps_the_file_length_is_refused() {
        let mut elf = Elf::parse(Cursor::new(elf64_file(64, 64, 0, 128))).expect("well-formed");
        let err = elf.read(u64::MAX, 16).expect_err("offset + len wraps");
        assert!(matches!(err, ElfError::SectionPastEnd), "{err}");
    }
}
