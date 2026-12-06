//! `.dynsym` is strided by the class's `Elf*_Sym` width, never by the section's
//! `sh_entsize`, and every read is bounded by the caller's limit.
//!
//! A hostile `sh_entsize` used to decide where each symbol began, so a table the
//! loader reads one way could be parsed another. Symbols here are read the way the
//! loader reads them, and the bytes past the limit are never read.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#[allow(dead_code)]
mod common;

use std::io::Cursor;

use blastit_sys::elf::{Class, Elf, ElfError, SHT_DYNSYM, SHT_STRTAB};
use common::{Object, Section, Segment, symbol};

/// The bound the gates pass for a `.dynsym`.
const LIMIT: u64 = 64 * 1024 * 1024;

/// `STB_GLOBAL << 4 | STT_FUNC`.
const GLOBAL_FUNC: u8 = 0x12;

/// The names a `.dynstr` holds: `main` at offset 1, `helper` at 6.
const STRTAB: &[u8] = b"\0main\0helper\0";

/// An object whose `.dynsym` is three symbols of `class` (the null symbol,
/// `main` defined, `helper` imported), with the section header `sh_entsize` set to
/// `entsize`.
fn object_with_dynsym(class: Class, entsize: u64) -> Vec<u8> {
    let width = class.symbol_entry_size();
    let table_at = 0x200;
    let strtab_at = table_at + 3 * width;
    let mut table = Vec::new();
    table.extend(symbol(class, 0, 0, 0, 0, 0));
    table.extend(symbol(class, 1, 1, 0x1000, 0x20, GLOBAL_FUNC));
    table.extend(symbol(class, 6, 0, 0, 0, GLOBAL_FUNC));
    let mut object = Object::new(class);
    object.put(table_at, &table).put(strtab_at, STRTAB);
    let len = object.body_len();
    object.segment(Segment::load(0, 0, len, len));
    object
        .section(Section {
            kind: SHT_STRTAB,
            offset: strtab_at as u64,
            size: STRTAB.len() as u64,
            link: 0,
            entsize: 0,
        })
        .section(Section {
            kind: SHT_DYNSYM,
            offset: table_at as u64,
            size: (3 * width) as u64,
            link: 1,
            entsize,
        });
    object.build()
}

/// The names and `defined` flags `file`'s `.dynsym` yields.
fn names(file: Vec<u8>) -> Vec<(String, bool)> {
    let mut elf = Elf::parse(Cursor::new(file)).expect("a well-formed object");
    elf.dynsym_names(LIMIT)
        .expect("the .dynsym is readable")
        .into_iter()
        .map(|symbol| (symbol.name, symbol.defined))
        .collect()
}

#[test]
fn a_hostile_sh_entsize_larger_than_the_symbol_does_not_change_the_symbols() {
    // 48 is double the ELF64 `Elf64_Sym`: the loader still reads 24-byte symbols.
    let found = names(object_with_dynsym(Class::Elf64, 48));
    assert_eq!(
        found,
        [
            (String::new(), false),
            ("main".to_owned(), true),
            ("helper".to_owned(), false),
        ],
        "the loader's stride, not sh_entsize"
    );
}

#[test]
fn a_zero_or_tiny_sh_entsize_is_ignored_and_the_symbols_are_the_same() {
    let honest = names(object_with_dynsym(Class::Elf64, 24));
    assert_eq!(names(object_with_dynsym(Class::Elf64, 0)), honest);
    assert_eq!(names(object_with_dynsym(Class::Elf64, 8)), honest);
    assert_eq!(honest.len(), 3);
}

#[test]
fn a_hostile_sh_entsize_on_an_elf32_dynsym_is_ignored_too() {
    // 40 is more than the 16-byte `Elf32_Sym`: still read at 16.
    let found = names(object_with_dynsym(Class::Elf32, 40));
    assert_eq!(
        found,
        [
            (String::new(), false),
            ("main".to_owned(), true),
            ("helper".to_owned(), false),
        ]
    );
}

#[test]
fn a_dynsym_over_the_callers_limit_is_refused_before_its_symbols_are_read() {
    // Three 24-byte symbols are 72 bytes: a 71-byte limit refuses the table whole.
    let mut elf = Elf::parse(Cursor::new(object_with_dynsym(Class::Elf64, 24)))
        .expect("a well-formed object");
    let err = elf
        .dynsym_symbols(71)
        .expect_err("72 bytes under a 71-byte limit");
    assert!(
        matches!(err, ElfError::SectionTooLarge { size: 72 }),
        "{err}"
    );
}

#[test]
fn a_stripped_object_has_no_dynsym_to_read() {
    // No section table at all: the walk that needs one says so, it does not guess.
    let mut object = Object::new(Class::Elf64);
    object.segment(Segment::load(0, 0, 0x200, 0x200));
    let mut elf = Elf::parse(Cursor::new(object.build())).expect("a stripped object parses");
    let err = elf
        .dynsym_symbols(LIMIT)
        .expect_err("no section table, no .dynsym");
    assert!(matches!(err, ElfError::NoSections), "{err}");
}
