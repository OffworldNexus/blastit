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

use blastit_sys::elf::Class;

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

/// One `Elf*_Sym` with the given name offset, section index, value and size.
#[must_use]
pub fn symbol(class: Class, name: u32, shndx: u16, value: u64, size: u64, info: u8) -> Vec<u8> {
    let mut bytes = vec![0_u8; if class.is_64() { 24 } else { 16 }];
    bytes[0..4].copy_from_slice(&name.to_le_bytes());
    if class.is_64() {
        bytes[4] = info;
        bytes[6..8].copy_from_slice(&shndx.to_le_bytes());
        bytes[8..16].copy_from_slice(&value.to_le_bytes());
        bytes[16..24].copy_from_slice(&size.to_le_bytes());
    } else {
        bytes[4..8].copy_from_slice(&as_u32(value).to_le_bytes());
        bytes[8..12].copy_from_slice(&as_u32(size).to_le_bytes());
        bytes[12] = info;
        bytes[14..16].copy_from_slice(&shndx.to_le_bytes());
    }
    bytes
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
