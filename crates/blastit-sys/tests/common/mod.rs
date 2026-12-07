//! A builder for the little-endian ELF objects the `blastit-sys` tests read.
//!
//! The bytes are laid out the way a linker writes them: a header, a program
//! header table (the `PT_LOAD` and `PT_DYNAMIC` segments the dynamic loader
//! maps), a body the segments point into, and an optional section header table
//! at the end. The section table is the part a stripped or spoofed object lies
//! about, so a test sets it independently of the program headers: a section
//! table is written only when [`Object::section`] was called, and an object
//! without one has `e_shnum == 0`.
//!
//! Nothing here fakes a reader. Every object is a plain byte vector that the real
//! [`blastit_sys::elf::Elf::parse`] and its walks read through `Read + Seek`.

use std::path::{Path, PathBuf};

use blastit_sys::elf::Class;

/// The CPython minors [`find_libpython`] tries, newest first.
const LIBPYTHON_MINORS: [u32; 4] = [15, 14, 13, 12];

/// The PHP minors [`find_libphp`] tries, newest first: `(dotted, packed)`.
const LIBPHP_MINORS: [(&str, &str); 4] =
    [("8.6", "86"), ("8.5", "85"), ("8.4", "84"), ("8.3", "83")];

/// `PT_LOAD`: a segment the dynamic loader maps into memory.
pub const PT_LOAD: u32 = 1;

/// `PT_DYNAMIC`: the segment whose `p_vaddr` the loader reads the dynamic array from.
pub const PT_DYNAMIC: u32 = 2;

/// `DT_NULL`: the entry that ends a dynamic array.
pub const DT_NULL: u64 = 0;

/// `DT_STRTAB`: the virtual address of the string table the dynamic array names.
pub const DT_STRTAB: u64 = 5;

/// `DT_RPATH`: a legacy search path.
pub const DT_RPATH: u64 = 15;

/// `DT_RUNPATH`: a search path the loader honours for `DT_NEEDED`.
pub const DT_RUNPATH: u64 = 29;

/// The offset the body starts at: after an ELF64 header and room for the
/// program header table (up to eight entries of either class).
pub const BODY: usize = 0x200;

/// `e_machine` written for an ELF64 object (`EM_X86_64`).
const EM_X86_64: u16 = 62;

/// `e_machine` written for an ELF32 object (`EM_386`).
const EM_386: u16 = 3;

/// The width of one `Elf*_Phdr` in this class.
fn program_header_size(class: Class) -> usize {
    match class {
        Class::Elf32 => 32,
        Class::Elf64 => 56,
    }
}

/// The width of one `Elf*_Shdr` in this class.
fn section_header_size(class: Class) -> usize {
    match class {
        Class::Elf32 => 40,
        Class::Elf64 => 64,
    }
}

/// One program header the builder writes.
#[derive(Clone, Copy, Debug)]
pub struct Segment {
    /// `p_type`: [`PT_LOAD`] or [`PT_DYNAMIC`], or any other type.
    pub kind: u32,
    /// `p_offset`: where the segment's file bytes start.
    pub offset: u64,
    /// `p_vaddr`: the address the loader maps the segment at.
    pub vaddr: u64,
    /// `p_filesz`: how many of the file's bytes the segment holds.
    pub filesz: u64,
    /// `p_memsz`: how many bytes the loader maps, the file bytes then zeros.
    pub memsz: u64,
}

impl Segment {
    /// A `PT_LOAD` whose `filesz` bytes at `offset` are mapped at `vaddr`.
    #[must_use]
    pub const fn load(offset: u64, vaddr: u64, filesz: u64, memsz: u64) -> Self {
        Self {
            kind: PT_LOAD,
            offset,
            vaddr,
            filesz,
            memsz,
        }
    }

    /// A `PT_DYNAMIC` for the `filesz`-byte array at `vaddr`.
    #[must_use]
    pub const fn dynamic(offset: u64, vaddr: u64, filesz: u64) -> Self {
        Self {
            kind: PT_DYNAMIC,
            offset,
            vaddr,
            filesz,
            memsz: filesz,
        }
    }
}

/// One section header the builder writes after the body (index 1 onwards; the
/// mandatory null section is written as index 0).
#[derive(Clone, Copy, Debug)]
pub struct Section {
    /// `sh_type`: one of the `SHT_*` values.
    pub kind: u32,
    /// `sh_offset`: where the section's bytes start in the file.
    pub offset: u64,
    /// `sh_size`: how long the section claims to be.
    pub size: u64,
    /// `sh_link`: the section index this one refers to.
    pub link: u32,
    /// `sh_entsize`: what the section header says one entry is.
    pub entsize: u64,
}

/// An object under construction: a body the caller fills, then its segments
/// and, optionally, its section headers.
#[derive(Debug)]
pub struct Object {
    class: Class,
    bytes: Vec<u8>,
    segments: Vec<Segment>,
    sections: Vec<Section>,
}

impl Object {
    /// An empty object of `class`, with a zeroed body starting at [`BODY`].
    #[must_use]
    pub fn new(class: Class) -> Self {
        Self {
            class,
            bytes: vec![0; BODY],
            segments: Vec::new(),
            sections: Vec::new(),
        }
    }

    /// Writes `data` at file offset `at`, growing the body when it runs past
    /// its end.
    pub fn put(&mut self, at: usize, data: &[u8]) -> &mut Self {
        let end = at + data.len();
        if self.bytes.len() < end {
            self.bytes.resize(end, 0);
        }
        self.bytes[at..end].copy_from_slice(data);
        self
    }

    /// The body's length so far: the offset a segment covering all of it ends at.
    #[must_use]
    pub fn body_len(&self) -> u64 {
        u64::try_from(self.bytes.len()).expect("a test body fits u64")
    }

    /// Adds one program header, in order.
    pub fn segment(&mut self, segment: Segment) -> &mut Self {
        self.segments.push(segment);
        self
    }

    /// Adds one section header, in order, after the mandatory null section.
    pub fn section(&mut self, section: Section) -> &mut Self {
        self.sections.push(section);
        self
    }

    /// The object's bytes: header, program headers, body, then the section
    /// header table (none when no section was added, so `e_shnum` is zero).
    #[must_use]
    pub fn build(&self) -> Vec<u8> {
        let header = self.class.header_size();
        let phentsize = program_header_size(self.class);
        assert!(
            header + self.segments.len() * phentsize <= BODY,
            "the program header table fits before the body"
        );
        let mut file = self.bytes.clone();
        for (index, segment) in self.segments.iter().enumerate() {
            let at = header + index * phentsize;
            write_segment(self.class, &mut file[at..at + phentsize], segment);
        }
        let shentsize = section_header_size(self.class);
        let (shoff, shnum) = if self.sections.is_empty() {
            (0, 0)
        } else {
            file.resize(file.len().next_multiple_of(8), 0);
            let shoff = file.len();
            let shnum = self.sections.len() + 1;
            file.resize(shoff + shnum * shentsize, 0);
            for (index, section) in self.sections.iter().enumerate() {
                let at = shoff + (index + 1) * shentsize;
                write_section(self.class, &mut file[at..at + shentsize], section);
            }
            (shoff, shnum)
        };
        write_header(
            self.class,
            &mut file[..header],
            Layout {
                phoff: header,
                phnum: self.segments.len(),
                shoff,
                shnum,
                shentsize,
                phentsize,
            },
        );
        file
    }
}

/// The table offsets and counts [`write_header`] records.
#[derive(Clone, Copy)]
struct Layout {
    phoff: usize,
    phnum: usize,
    shoff: usize,
    shnum: usize,
    shentsize: usize,
    phentsize: usize,
}

/// Writes the ELF identification and the header fields for `class`.
fn write_header(class: Class, head: &mut [u8], layout: Layout) {
    head[..4].copy_from_slice(b"\x7fELF");
    head[4] = if class.is_64() { 2 } else { 1 };
    head[5] = 1; // ELFDATA2LSB
    head[6] = 1; // EV_CURRENT
    let machine = if class.is_64() { EM_X86_64 } else { EM_386 };
    head[0x10..0x12].copy_from_slice(&3_u16.to_le_bytes()); // ET_DYN
    head[0x12..0x14].copy_from_slice(&machine.to_le_bytes());
    head[0x14..0x18].copy_from_slice(&1_u32.to_le_bytes());
    let header = class.header_size();
    let (phoff_at, shoff_at, ph_fields, sh_fields) = if class.is_64() {
        (0x20, 0x28, 0x36, 0x3a)
    } else {
        (0x1c, 0x20, 0x2a, 0x2e)
    };
    if class.is_64() {
        head[phoff_at..phoff_at + 8].copy_from_slice(&as_u64(layout.phoff).to_le_bytes());
        head[shoff_at..shoff_at + 8].copy_from_slice(&as_u64(layout.shoff).to_le_bytes());
    } else {
        head[phoff_at..phoff_at + 4]
            .copy_from_slice(&u32::try_from(layout.phoff).expect("fits").to_le_bytes());
        head[shoff_at..shoff_at + 4]
            .copy_from_slice(&u32::try_from(layout.shoff).expect("fits").to_le_bytes());
    }
    let ehsize_at = if class.is_64() { 0x34 } else { 0x28 };
    head[ehsize_at..ehsize_at + 2].copy_from_slice(&as_u16(header).to_le_bytes());
    head[ph_fields..ph_fields + 2].copy_from_slice(&as_u16(layout.phentsize).to_le_bytes());
    head[ph_fields + 2..ph_fields + 4].copy_from_slice(&as_u16(layout.phnum).to_le_bytes());
    head[sh_fields..sh_fields + 2].copy_from_slice(&as_u16(layout.shentsize).to_le_bytes());
    head[sh_fields + 2..sh_fields + 4].copy_from_slice(&as_u16(layout.shnum).to_le_bytes());
}

/// One program header, written in the field order of `class`.
fn write_segment(class: Class, at: &mut [u8], segment: &Segment) {
    match class {
        Class::Elf64 => {
            at[0..4].copy_from_slice(&segment.kind.to_le_bytes());
            at[4..8].copy_from_slice(&4_u32.to_le_bytes()); // PF_R
            at[8..16].copy_from_slice(&segment.offset.to_le_bytes());
            at[16..24].copy_from_slice(&segment.vaddr.to_le_bytes());
            at[24..32].copy_from_slice(&segment.vaddr.to_le_bytes());
            at[32..40].copy_from_slice(&segment.filesz.to_le_bytes());
            at[40..48].copy_from_slice(&segment.memsz.to_le_bytes());
            at[48..56].copy_from_slice(&8_u64.to_le_bytes());
        }
        Class::Elf32 => {
            at[0..4].copy_from_slice(&segment.kind.to_le_bytes());
            at[4..8].copy_from_slice(&as_u32(segment.offset).to_le_bytes());
            at[8..12].copy_from_slice(&as_u32(segment.vaddr).to_le_bytes());
            at[12..16].copy_from_slice(&as_u32(segment.vaddr).to_le_bytes());
            at[16..20].copy_from_slice(&as_u32(segment.filesz).to_le_bytes());
            at[20..24].copy_from_slice(&as_u32(segment.memsz).to_le_bytes());
            at[24..28].copy_from_slice(&4_u32.to_le_bytes());
            at[28..32].copy_from_slice(&4_u32.to_le_bytes());
        }
    }
}

/// One section header, written in the field order of `class`.
fn write_section(class: Class, at: &mut [u8], section: &Section) {
    match class {
        Class::Elf64 => {
            at[0x04..0x08].copy_from_slice(&section.kind.to_le_bytes());
            at[0x18..0x20].copy_from_slice(&section.offset.to_le_bytes());
            at[0x20..0x28].copy_from_slice(&section.size.to_le_bytes());
            at[0x28..0x2c].copy_from_slice(&section.link.to_le_bytes());
            at[0x38..0x40].copy_from_slice(&section.entsize.to_le_bytes());
        }
        Class::Elf32 => {
            at[0x04..0x08].copy_from_slice(&section.kind.to_le_bytes());
            at[0x10..0x14].copy_from_slice(&as_u32(section.offset).to_le_bytes());
            at[0x14..0x18].copy_from_slice(&as_u32(section.size).to_le_bytes());
            at[0x18..0x1c].copy_from_slice(&section.link.to_le_bytes());
            at[0x24..0x28].copy_from_slice(&as_u32(section.entsize).to_le_bytes());
        }
    }
}

/// The bytes of a dynamic array holding `entries`, with **no** `DT_NULL`
/// terminator: the shape a loader refuses when nothing ends it.
#[must_use]
pub fn dynamic_entries(class: Class, entries: &[(u64, u64)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (tag, value) in entries {
        if class.is_64() {
            bytes.extend_from_slice(&tag.to_le_bytes());
            bytes.extend_from_slice(&value.to_le_bytes());
        } else {
            bytes.extend_from_slice(&as_u32(*tag).to_le_bytes());
            bytes.extend_from_slice(&as_u32(*value).to_le_bytes());
        }
    }
    bytes
}

/// [`dynamic_entries`] followed by the `DT_NULL` that ends the array.
#[must_use]
pub fn dynamic_array(class: Class, entries: &[(u64, u64)]) -> Vec<u8> {
    let mut bytes = dynamic_entries(class, entries);
    bytes.extend(dynamic_entries(class, &[(DT_NULL, 0)]));
    bytes
}

/// One `Elf*_Sym` with the given name offset, section index, value, size, `st_info` and
/// `st_other` (the visibility in its low two bits).
#[must_use]
pub fn symbol_with_other(
    class: Class,
    name: u32,
    shndx: u16,
    value: u64,
    size: u64,
    (info, other): (u8, u8),
) -> Vec<u8> {
    let mut bytes = vec![0_u8; if class.is_64() { 24 } else { 16 }];
    bytes[0..4].copy_from_slice(&name.to_le_bytes());
    if class.is_64() {
        bytes[4] = info;
        bytes[5] = other;
        bytes[6..8].copy_from_slice(&shndx.to_le_bytes());
        bytes[8..16].copy_from_slice(&value.to_le_bytes());
        bytes[16..24].copy_from_slice(&size.to_le_bytes());
    } else {
        bytes[4..8].copy_from_slice(&as_u32(value).to_le_bytes());
        bytes[8..12].copy_from_slice(&as_u32(size).to_le_bytes());
        bytes[12] = info;
        bytes[13] = other;
        bytes[14..16].copy_from_slice(&shndx.to_le_bytes());
    }
    bytes
}

/// One `Elf*_Sym` with the given name offset, section index, value and size, and the
/// default visibility.
#[must_use]
pub fn symbol(class: Class, name: u32, shndx: u16, value: u64, size: u64, info: u8) -> Vec<u8> {
    symbol_with_other(class, name, shndx, value, size, (info, 0))
}

/// `SHT_STRTAB`, `SHT_DYNAMIC` and `SHT_DYNSYM`: the section types a spoofed table names.
pub const SHT_STRTAB: u32 = 3;
pub const SHT_DYNAMIC: u32 = 6;
pub const SHT_DYNSYM: u32 = 11;

/// `DT_HASH`, `DT_SYMTAB`, `DT_STRSZ` and `DT_GNU_HASH`: the loader's symbol tags.
pub const DT_HASH: u64 = 4;
pub const DT_SYMTAB: u64 = 6;
pub const DT_STRSZ: u64 = 10;
pub const DT_GNU_HASH: u64 = 0x6fff_fef5;

/// `DT_VERSYM`: the table of one 16-bit version index per dynamic symbol.
pub const DT_VERSYM: u64 = 0x6fff_fff0;

/// `STB_GLOBAL << 4 | STT_FUNC`.
pub const GLOBAL_FUNC: u8 = 0x12;

/// Where [`dynamic_symbols`] puts its hash table and its symbol table.
pub const HASH_AT: usize = 0x280;
pub const SYMTAB_AT: usize = 0x400;

/// Which hash table [`dynamic_symbols`] names.
#[derive(Clone, Copy, Debug)]
pub enum Hash {
    /// `DT_HASH`: the SysV table, whose `nchain` is the symbol count.
    Sysv,
    /// `DT_GNU_HASH`: the table whose chains the loader walks to the end bit.
    Gnu,
}

/// A loadable image whose `PT_DYNAMIC` names its symbols through `hash`, with **no**
/// section table (a stripped object).
///
/// Symbol 0 is the null symbol; symbol `i` (1-based) is `names[i - 1]` with
/// `st_shndx` `.1` (`0` imports it). The body is one `PT_LOAD` mapped at its own
/// offset, and the dynamic array sits at [`BODY`].
#[must_use]
pub fn dynamic_symbols(class: Class, names: &[(&str, u16)], hash: Hash) -> Object {
    dynamic_symbols_with(class, names, hash, &[])
}

/// [`dynamic_symbols`] with `extra` `(d_tag, d_val)` entries after the four the loader
/// needs and before `DT_NULL`: a hostile or duplicated tag the test wants the walk to
/// see. The array must still fit in front of [`HASH_AT`] (at most three extra entries).
#[must_use]
pub fn dynamic_symbols_with(
    class: Class,
    names: &[(&str, u16)],
    hash: Hash,
    extra: &[(u64, u64)],
) -> Object {
    let (table, strtab) = symbol_table(class, names);
    let count = names.len() + 1;
    let plain: Vec<&str> = names.iter().map(|(name, _)| *name).collect();
    let (tag, hash_bytes) = match hash {
        Hash::Sysv => (DT_HASH, sysv_hash(count)),
        Hash::Gnu => (DT_GNU_HASH, gnu_hash_table(class, &plain)),
    };
    let strtab_at = SYMTAB_AT + table.len();
    let mut entries = vec![
        (DT_SYMTAB, SYMTAB_AT as u64),
        (DT_STRTAB, strtab_at as u64),
        (DT_STRSZ, strtab.len() as u64),
        (tag, HASH_AT as u64),
    ];
    entries.extend_from_slice(extra);
    let array = dynamic_array(class, &entries);
    let mut object = Object::new(class);
    object
        .put(BODY, &array)
        .put(HASH_AT, &hash_bytes)
        .put(SYMTAB_AT, &table)
        .put(strtab_at, &strtab);
    let len = object.body_len();
    object
        .segment(Segment::load(0, 0, len, len))
        .segment(Segment::dynamic(
            BODY as u64,
            BODY as u64,
            array.len() as u64,
        ));
    object
}

/// Writes a section table that names `names` as a `.dynsym` and its `.dynstr`, both
/// laid at `at` in the body: what a spoofed or stale section table says the symbols
/// are. The sections are not mapped by any `PT_LOAD`, so the loader never reads them.
pub fn spoofed_sections(object: &mut Object, class: Class, names: &[(&str, u16)], at: usize) {
    let (table, strtab) = symbol_table(class, names);
    let table_at = at + strtab.len().next_multiple_of(8);
    object.put(at, &strtab).put(table_at, &table);
    object
        .section(Section {
            kind: SHT_STRTAB,
            offset: at as u64,
            size: strtab.len() as u64,
            link: 0,
            entsize: 0,
        })
        .section(Section {
            kind: SHT_DYNSYM,
            offset: table_at as u64,
            size: table.len() as u64,
            link: 1,
            entsize: 24,
        });
}

/// The null symbol and `names` as an `Elf*_Sym` table, plus the `.dynstr` its name
/// offsets index (`"\0"` then each name NUL-terminated).
fn symbol_table(class: Class, names: &[(&str, u16)]) -> (Vec<u8>, Vec<u8>) {
    let mut strtab = vec![0_u8];
    let mut table = symbol(class, 0, 0, 0, 0, 0);
    for (index, (name, shndx)) in names.iter().enumerate() {
        let at = as_u32(strtab.len() as u64);
        strtab.extend_from_slice(name.as_bytes());
        strtab.push(0);
        let value = 0x1000 + 0x10 * index as u64;
        table.extend(symbol(class, at, *shndx, value, 0x10, GLOBAL_FUNC));
    }
    (table, strtab)
}

/// A SysV `.hash`: one bucket that chains symbols `1..count` to the last.
pub fn sysv_hash(count: usize) -> Vec<u8> {
    let mut words = vec![1_u32, as_u32(count as u64)];
    words.push(u32::from(count > 1));
    for index in 0..count {
        let next = if index >= 1 && index + 1 < count {
            index + 1
        } else {
            0
        };
        words.push(as_u32(next as u64));
    }
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

/// One dynamic symbol a test lays out: its name, `st_shndx`, `st_value` and `st_info`.
/// `st_size` is always `0x10`.
#[derive(Clone, Copy, Debug)]
pub struct Sym {
    /// The name the string table holds.
    pub name: &'static str,
    /// `st_shndx`: [`SHN_UNDEF`] imports the name.
    pub shndx: u16,
    /// `st_value`.
    pub value: u64,
    /// `st_info`: binding in the high nibble, type in the low.
    pub info: u8,
    /// `st_other`: the visibility in the low two bits (`0` is default).
    pub other: u8,
}

/// `SHN_UNDEF`: the symbol is an import.
pub const SHN_UNDEF: u16 = 0;

/// A `.gnu.hash` the way a linker writes one for `names`: one bucket, `symoffset` 1, a
/// one-word all-ones bloom (every name passes it), and each chain word carrying its
/// name's GNU hash with the end bit on the last symbol. The loader resolves each name.
#[must_use]
pub fn gnu_hash_table(class: Class, names: &[&str]) -> Vec<u8> {
    let count = names.len() + 1;
    let chains: Vec<u32> = names
        .iter()
        .enumerate()
        .map(|(index, name)| (gnu_name_hash(name) & !1) | u32::from(index + 2 == count))
        .collect();
    gnu_table(class, 1, u64::MAX, &[u32::from(count > 1)], &chains)
}

/// A `.gnu.hash` the way a linker writes one for `names`, which are the symbols from
/// `symoffset` on (the symbols before it are an unhashed prefix, such as the undefined
/// imports a linker puts first): one bucket, a `bloom_words`-word bloom with each name's
/// two bits set in its own word, and chain words carrying each name's hash with the end
/// bit on the last one. `bloom_words` is a power of two.
#[must_use]
pub fn gnu_hash_honest(class: Class, symoffset: u32, bloom_words: u32, names: &[&str]) -> Vec<u8> {
    let bits: u32 = if class.is_64() { 64 } else { 32 };
    let mut bloom = vec![0_u64; bloom_words as usize];
    let mut chains = Vec::new();
    for (index, name) in names.iter().enumerate() {
        let hash = gnu_name_hash(name);
        let word = ((hash / bits) as usize) % bloom.len();
        bloom[word] |= (1_u64 << (hash % bits)) | (1_u64 << ((hash >> 6) % bits));
        chains.push((hash & !1) | u32::from(index + 1 == names.len()));
    }
    let bucket = if names.is_empty() { 0 } else { symoffset };
    let mut bytes = Vec::new();
    for word in [1, symoffset, bloom_words, 6] {
        bytes.extend(word.to_le_bytes());
    }
    for word in &bloom {
        if class.is_64() {
            bytes.extend(word.to_le_bytes());
        } else {
            bytes.extend(as_u32(*word).to_le_bytes());
        }
    }
    bytes.extend(bucket.to_le_bytes());
    for word in &chains {
        bytes.extend(word.to_le_bytes());
    }
    bytes
}

/// A `.gnu.hash` with `bloom_size` words of `bloom`, the given `buckets` and `chains`, and
/// `symoffset` 1: a test writes the exact table it wants the loader to refuse.
#[must_use]
pub fn gnu_table(
    class: Class,
    bloom_size: u32,
    bloom: u64,
    buckets: &[u32],
    chains: &[u32],
) -> Vec<u8> {
    gnu_table_at(class, 1, bloom_size, bloom, buckets, chains)
}

/// [`gnu_table`] with the given `symoffset`: the first hashed symbol's index, so the
/// symbols before it are an unhashed prefix.
#[must_use]
pub fn gnu_table_at(
    class: Class,
    symoffset: u32,
    bloom_size: u32,
    bloom: u64,
    buckets: &[u32],
    chains: &[u32],
) -> Vec<u8> {
    gnu_table_with_shift(class, symoffset, 6, bloom_size, bloom, buckets, chains)
}

/// [`gnu_table_at`] with the header's Bloom `shift` given: the bit a name's second Bloom
/// test reads is `(hash >> shift) & (bits - 1)`, so a test states the shift it means.
#[must_use]
pub fn gnu_table_with_shift(
    class: Class,
    symoffset: u32,
    shift: u32,
    bloom_size: u32,
    bloom: u64,
    buckets: &[u32],
    chains: &[u32],
) -> Vec<u8> {
    let mut bytes = Vec::new();
    for word in [as_u32(buckets.len() as u64), symoffset, bloom_size, shift] {
        bytes.extend(word.to_le_bytes());
    }
    for _ in 0..bloom_size {
        if class.is_64() {
            bytes.extend(bloom.to_le_bytes());
        } else {
            bytes.extend(as_u32(bloom.min(u64::from(u32::MAX))).to_le_bytes());
        }
    }
    for word in buckets.iter().chain(chains) {
        bytes.extend(word.to_le_bytes());
    }
    bytes
}

/// A SysV `.hash` with the given `buckets` and `chains` (`nbucket`, `nchain` = the
/// chain array's length, then both arrays).
#[must_use]
pub fn sysv_table(buckets: &[u32], chains: &[u32]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for word in [as_u32(buckets.len() as u64), as_u32(chains.len() as u64)] {
        bytes.extend(word.to_le_bytes());
    }
    for word in buckets.iter().chain(chains) {
        bytes.extend(word.to_le_bytes());
    }
    bytes
}

/// The DJB hash `DT_GNU_HASH` chain words carry (`h * 33 + c`, from 5381).
#[must_use]
pub fn gnu_name_hash(name: &str) -> u32 {
    name.bytes().fold(5381_u32, |hash, byte| {
        hash.wrapping_mul(33).wrapping_add(u32::from(byte))
    })
}

/// The ELF hash `DT_HASH` buckets are indexed by.
#[must_use]
pub fn sysv_name_hash(name: &str) -> u32 {
    let mut hash: u32 = 0;
    for byte in name.bytes() {
        hash = (hash << 4).wrapping_add(u32::from(byte));
        let high = hash & 0xf000_0000;
        if high != 0 {
            hash ^= high >> 24;
        }
        hash &= !high;
    }
    hash
}

/// A loadable image whose `PT_DYNAMIC` names `syms` through `hash_tag`, whose table is
/// `hash` (placed at [`HASH_AT`]), with **no** section table: exactly the symbols and
/// the hash table the test lays out.
#[must_use]
pub fn table_image(class: Class, syms: &[Sym], hash_tag: u64, hash: &[u8]) -> Object {
    table_image_full(class, syms, hash_tag, hash, None)
}

/// [`table_image`] with an optional `DT_VERSYM`: one `versym` entry per symbol of `syms`
/// (the null symbol's entry is written as zero), placed after the string table. A table
/// shorter than the symbols leaves the last symbol without an entry.
#[must_use]
pub fn table_image_full(
    class: Class,
    syms: &[Sym],
    hash_tag: u64,
    hash: &[u8],
    versym: Option<&[u16]>,
) -> Object {
    let mut strtab = vec![0_u8];
    let mut table = symbol(class, 0, 0, 0, 0, 0);
    for sym in syms {
        let at = as_u32(strtab.len() as u64);
        strtab.extend_from_slice(sym.name.as_bytes());
        strtab.push(0);
        table.extend(symbol_with_other(
            class,
            at,
            sym.shndx,
            sym.value,
            0x10,
            (sym.info, sym.other),
        ));
    }
    let strtab_at = SYMTAB_AT + table.len();
    let versym_at = (strtab_at + strtab.len()).next_multiple_of(8);
    let mut entries = vec![
        (DT_SYMTAB, SYMTAB_AT as u64),
        (DT_STRTAB, strtab_at as u64),
        (DT_STRSZ, strtab.len() as u64),
        (hash_tag, HASH_AT as u64),
    ];
    if versym.is_some() {
        entries.push((DT_VERSYM, versym_at as u64));
    }
    let array = dynamic_array(class, &entries);
    let mut object = Object::new(class);
    object
        .put(BODY, &array)
        .put(HASH_AT, hash)
        .put(SYMTAB_AT, &table)
        .put(strtab_at, &strtab);
    if let Some(versym) = versym {
        let mut bytes = vec![0_u8; 2];
        for entry in versym {
            bytes.extend(entry.to_le_bytes());
        }
        object.put(versym_at, &bytes);
    }
    let len = object.body_len();
    object
        .segment(Segment::load(0, 0, len, len))
        .segment(Segment::dynamic(
            BODY as u64,
            BODY as u64,
            array.len() as u64,
        ));
    object
}

/// `x86_64-linux-gnu` or `aarch64-linux-gnu`: the multi-arch directory a distro uses.
fn multiarch() -> String {
    format!("{}-linux-gnu", std::env::consts::ARCH)
}

/// The `libpython3.<minor>.so.1.0` in the prefix `link` resolves into, when `link`
/// resolves at all. `uv python install` puts CPython under its own prefix, and a CI
/// runner links `/usr/local/bin/python3.<minor>` to that interpreter.
#[must_use]
pub fn libpython_beside(link: &Path, minor: u32) -> Option<PathBuf> {
    let resolved = std::fs::canonicalize(link).ok()?;
    Some(
        resolved
            .parent()?
            .parent()?
            .join("lib")
            .join(format!("libpython3.{minor}.so.1.0")),
    )
}

/// Every `libpython` [`find_libpython`] tries, in order: per minor, the Debian
/// multi-arch copy, then the prefix of `/usr/local/bin/python3.<minor>`.
#[must_use]
pub fn libpython_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    for minor in LIBPYTHON_MINORS {
        candidates.push(PathBuf::from(format!(
            "/usr/lib/{}/libpython3.{minor}.so.1.0",
            multiarch()
        )));
        let link = PathBuf::from(format!("/usr/local/bin/python3.{minor}"));
        candidates.extend(libpython_beside(&link, minor));
    }
    candidates
}

/// The first existing [`libpython_candidates`] entry: a real `libpython` this host
/// ships. A host with none fails, naming every candidate and the packages to install,
/// never a skip.
#[must_use]
pub fn find_libpython() -> PathBuf {
    let candidates = libpython_candidates();
    candidates
        .iter()
        .find(|path| path.is_file())
        .cloned()
        .unwrap_or_else(|| {
            panic!(
                "no libpython3.{{15,14,13,12}} is installed: searched {candidates:?}; \
                 install one with `apt install libpython3.13`, or `uv python install 3.13` and \
                 link /usr/local/bin/python3.13 to the interpreter `uv python find 3.13` prints"
            )
        })
}

/// Every `libphp` [`find_libphp`] tries, in order: per PHP minor (newest first),
/// `/usr/lib/libphp<M>.so`, the multi-arch copy, then the per-minor embed directory.
#[must_use]
pub fn libphp_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    for (dotted, packed) in LIBPHP_MINORS {
        candidates.push(PathBuf::from(format!("/usr/lib/libphp{dotted}.so")));
        candidates.push(PathBuf::from(format!(
            "/usr/lib/{}/libphp{dotted}.so",
            multiarch()
        )));
        candidates.push(PathBuf::from(format!("/usr/lib/php{packed}/libphp.so")));
    }
    candidates
}

/// The first existing [`libphp_candidates`] entry: a real distro `libphp` this host
/// ships. A host with none fails, naming every candidate and the package to install,
/// never a skip.
#[must_use]
pub fn find_libphp() -> PathBuf {
    let candidates = libphp_candidates();
    candidates
        .iter()
        .find(|path| path.is_file())
        .cloned()
        .unwrap_or_else(|| {
            panic!(
                "no libphp is installed: searched {candidates:?}; install one with \
                 `apt install libphp8.4-embed` (or libphp8.3-embed, libphp8.5-embed, libphp8.6-embed)"
            )
        })
}

fn as_u64(value: usize) -> u64 {
    u64::try_from(value).expect("a test offset fits u64")
}

fn as_u32(value: u64) -> u32 {
    u32::try_from(value).expect("a test value fits ELF32")
}

fn as_u16(value: usize) -> u16 {
    u16::try_from(value).expect("a test count fits u16")
}
