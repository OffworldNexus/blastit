//! The loader's symbols are read from `DT_SYMTAB`, named through `DT_STRTAB` bounded
//! by `DT_STRSZ`, and counted by the hash table the loader searches. The table is
//! strided by the class's `Elf*_Sym` width, never by a section's `sh_entsize`, and
//! every read is bounded by the caller's limit.
//!
//! These objects are honest: each symbol is the one the loader resolves. The hostile
//! variants live in `elf_dynsym_hostile.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#[allow(dead_code)]
mod common;

use std::io::Cursor;

use blastit_sys::elf::{Class, Elf, ElfError, STT_FUNC};
use common::{DT_HASH, HASH_AT, Hash, SHT_DYNSYM, Section, dynamic_symbols, dynamic_symbols_with};

/// The bound the gates pass for a dynamic symbol table.
const LIMIT: u64 = 64 * 1024 * 1024;

/// The symbols every test object exports: `main` is defined, `helper` is imported.
const NAMES: [(&str, u16); 2] = [("main", 1), ("helper", 0)];

/// The names and `defined` flags `file`'s dynamic table yields, null symbol first.
fn names(file: Vec<u8>) -> Vec<(String, bool)> {
    let mut elf = Elf::parse(Cursor::new(file)).expect("a well-formed object");
    elf.dynsym_names(LIMIT)
        .expect("the dynamic table is readable")
        .into_iter()
        .map(|symbol| (symbol.name, symbol.defined))
        .collect()
}

/// The three symbols [`NAMES`] yields: the null symbol, `main`, `helper`.
fn expected() -> Vec<(String, bool)> {
    vec![
        (String::new(), false),
        ("main".to_owned(), true),
        ("helper".to_owned(), false),
    ]
}

#[test]
fn a_sysv_hash_counts_the_symbols_the_loader_resolves() {
    assert_eq!(
        names(dynamic_symbols(Class::Elf64, &NAMES, Hash::Sysv).build()),
        expected()
    );
}

#[test]
fn a_gnu_hash_counts_the_symbols_the_loader_chains_to_its_end_bit() {
    assert_eq!(
        names(dynamic_symbols(Class::Elf64, &NAMES, Hash::Gnu).build()),
        expected()
    );
}

#[test]
fn an_object_with_no_named_symbols_holds_only_the_null_symbol() {
    let sysv = names(dynamic_symbols(Class::Elf64, &[], Hash::Sysv).build());
    let gnu = names(dynamic_symbols(Class::Elf64, &[], Hash::Gnu).build());
    assert_eq!(sysv, [(String::new(), false)]);
    assert_eq!(gnu, sysv);
}

#[test]
fn an_elf32_table_is_strided_by_16_bytes_and_its_info_byte_is_at_12() {
    let file = dynamic_symbols(Class::Elf32, &NAMES, Hash::Sysv).build();
    assert_eq!(names(file.clone()), expected());
    let mut elf = Elf::parse(Cursor::new(file)).expect("a well-formed ELF32 object");
    let main = elf
        .dynsym_symbols(LIMIT)
        .expect("the ELF32 table is readable")
        .into_iter()
        .find(|symbol| symbol.name == "main")
        .expect("main is exported");
    assert_eq!(main.kind, STT_FUNC, "st_info is byte 12 of an Elf32_Sym");
    assert_eq!(main.size, 0x10);
}

#[test]
fn a_hostile_sh_entsize_does_not_change_which_bytes_are_symbols() {
    // A section header that says each symbol is 48 bytes: the loader still strides
    // 24, so the symbols are the honest ones.
    let mut object = dynamic_symbols(Class::Elf64, &NAMES, Hash::Sysv);
    object.section(Section {
        kind: SHT_DYNSYM,
        offset: 0x200,
        size: 3 * 48,
        link: 0,
        entsize: 48,
    });
    assert_eq!(names(object.build()), expected());
}

#[test]
fn a_gnu_table_and_a_sysv_table_named_together_are_counted_once_by_the_gnu_one() {
    // The loader prefers `DT_GNU_HASH`: naming `DT_HASH` as well changes nothing.
    let object = dynamic_symbols_with(
        Class::Elf64,
        &NAMES,
        Hash::Gnu,
        &[(DT_HASH, HASH_AT as u64)],
    );
    assert_eq!(names(object.build()), expected());
}

#[test]
fn a_symbol_table_over_the_callers_limit_is_refused_before_it_is_read() {
    // Seven 24-byte symbols are 168 bytes. The dynamic array is 80 bytes, so a 100-byte
    // limit admits the array and refuses the symbol table whole.
    let many = [("a", 1), ("b", 1), ("c", 1), ("d", 1), ("e", 1), ("f", 1)];
    let mut elf = Elf::parse(Cursor::new(
        dynamic_symbols(Class::Elf64, &many, Hash::Sysv).build(),
    ))
    .expect("a well-formed object");
    let err = elf
        .dynsym_symbols(100)
        .expect_err("168 bytes under a 100-byte limit");
    assert!(
        matches!(err, ElfError::SectionTooLarge { size: 168 }),
        "{err}"
    );
}
