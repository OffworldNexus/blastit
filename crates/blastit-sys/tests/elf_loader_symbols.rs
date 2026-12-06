//! The dynamic symbols a gate judges are the ones the **loader** resolves: the
//! `PT_DYNAMIC` tables (`DT_SYMTAB`, `DT_STRTAB`/`DT_STRSZ`, the hash table), mapped
//! through `PT_LOAD`. The section header table is never the source of a symbol, so a
//! stripped object still answers and a spoofed one answers as the loader does (design
//! `R7`, issue #432).
//!
//! Every object is real little-endian ELF bytes built with [`common`] and read
//! through the public reader; a refusal is asserted by its variant.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#[allow(dead_code)]
mod common;

use std::io::Cursor;

use blastit_sys::elf::{Class, Elf, ElfError};
use common::{HASH_AT, Hash, Object, dynamic_symbols, spoofed_sections};

/// The bound the gates pass for a dynamic symbol table.
const LIMIT: u64 = 64 * 1024 * 1024;

/// The names `file`'s dynamic symbol table resolves, as the gates read them.
fn loader_names(file: Vec<u8>) -> Result<Vec<String>, ElfError> {
    let mut elf = Elf::parse(Cursor::new(file)).expect("a well-formed object");
    Ok(elf
        .dynsym_names(LIMIT)?
        .into_iter()
        .map(|symbol| symbol.name)
        .collect())
}

#[test]
fn a_section_table_that_hides_tsrm_startup_does_not_hide_it_from_the_loader() {
    // The dynamic table the loader maps exports `tsrm_startup`. The section table
    // advertises a clean `.dynsym` holding only the null symbol.
    let mut object = dynamic_symbols(Class::Elf64, &[("tsrm_startup", 1)], Hash::Sysv);
    spoofed_sections(&mut object, Class::Elf64, &[], 0x900);
    let found = loader_names(object.build()).expect("the dynamic table is readable");
    assert!(
        found.iter().any(|name| name == "tsrm_startup"),
        "the loader resolves tsrm_startup; the section table must not hide it: {found:?}"
    );
}

#[test]
fn a_section_table_cannot_add_an_export_the_loader_does_not_have() {
    // The sections claim `tsrm_startup` is defined; the dynamic table the loader
    // maps has only `helper`.
    let mut object = dynamic_symbols(Class::Elf64, &[("helper", 1)], Hash::Sysv);
    spoofed_sections(&mut object, Class::Elf64, &[("tsrm_startup", 1)], 0x900);
    let found = loader_names(object.build()).expect("the dynamic table is readable");
    assert!(
        found.iter().any(|name| name == "helper"),
        "the loader's own export is read: {found:?}"
    );
    assert!(
        !found.iter().any(|name| name == "tsrm_startup"),
        "a section table cannot fake a symbol the loader does not resolve: {found:?}"
    );
}

#[test]
fn a_sysv_nchain_that_stops_short_still_shows_the_symbol_its_chain_reaches() {
    // `nchain` says two symbols, but bucket 0 chains symbol 1 to symbol 2, which is
    // `tsrm_startup`. ld.so follows the chain and resolves it; so must the gate.
    let mut object = dynamic_symbols(
        Class::Elf64,
        &[("helper", 0), ("tsrm_startup", 1)],
        Hash::Sysv,
    );
    object.put(HASH_AT + 4, &2_u32.to_le_bytes());
    let found = loader_names(object.build()).expect("the hash table is readable");
    assert!(
        found.iter().any(|name| name == "tsrm_startup"),
        "the loader's chain reaches tsrm_startup past nchain: {found:?}"
    );
}

#[test]
fn a_stripped_object_is_read_through_its_dynamic_table() {
    // No section table at all (`e_shnum == 0`): a stripped object still resolves.
    let object = dynamic_symbols(Class::Elf64, &[("Py_InitializeEx", 1)], Hash::Gnu);
    let found = loader_names(object.build()).expect("a stripped object's dynamic table");
    assert_eq!(found, ["", "Py_InitializeEx"]);
}

#[test]
fn a_section_table_without_a_dynamic_segment_exports_nothing_to_the_loader() {
    // Every required libpython name is defined in the sections, but no `PT_DYNAMIC`
    // names a table: the loader would resolve none of them, so the walk refuses.
    let mut object = Object::new(Class::Elf64);
    spoofed_sections(
        &mut object,
        Class::Elf64,
        &[
            ("Py_InitializeEx", 1),
            ("PyGILState_Ensure", 1),
            ("PyOS_BeforeFork", 1),
        ],
        0x200,
    );
    let err = loader_names(object.build()).expect_err("no PT_DYNAMIC, so no loader table");
    assert!(matches!(err, ElfError::NoDynamic), "{err}");
}
