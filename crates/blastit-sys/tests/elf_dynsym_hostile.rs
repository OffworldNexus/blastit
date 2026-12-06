//! A hostile dynamic symbol table is refused, never read as a short list of symbols.
//!
//! Each object is an honest one from [`common::dynamic_symbols`] with one field the
//! loader would read changed, so every refusal below comes from exactly one fact.
//! Every refusal is asserted by its variant; a case that starts reading as "no
//! symbol" fails.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#[allow(dead_code)]
mod common;

use common::{symbol, sysv_hash};

use std::io::Cursor;

use blastit_sys::elf::{Class, Elf, ElfError};
use common::{
    BODY, DT_GNU_HASH, DT_HASH, DT_STRSZ, DT_STRTAB, DT_SYMTAB, GLOBAL_FUNC, HASH_AT, Hash, Object,
    SYMTAB_AT, Segment, dynamic_array, dynamic_symbols, dynamic_symbols_with,
};

/// The bound the gates pass for a dynamic symbol table.
const LIMIT: u64 = 64 * 1024 * 1024;

/// The symbols every object here exports: `main` is defined, `helper` is imported.
const NAMES: [(&str, u16); 2] = [("main", 1), ("helper", 0)];

/// Where the `DT_STRTAB` of [`NAMES`] lies: after the three 24-byte symbols.
const STRTAB_AT: u64 = (SYMTAB_AT + 3 * 24) as u64;

/// The offsets of the values, in the ELF64 dynamic array at [`BODY`]: entries 0-3 are
/// `DT_SYMTAB`, `DT_STRTAB`, `DT_STRSZ` and the hash tag.
const SYMTAB_VALUE: usize = BODY + 8;
const STRSZ_VALUE: usize = BODY + 2 * 16 + 8;
const HASH_VALUE: usize = BODY + 3 * 16 + 8;

/// The `nchain` word of the SysV table at [`HASH_AT`].
const NCHAIN: usize = HASH_AT + 4;

/// The first bucket of a GNU table at [`HASH_AT`]: after its 16-byte header and the
/// one 8-byte bloom word.
const GNU_BUCKET: usize = HASH_AT + 16 + 8;

/// The name offset of symbol 1 in [`SYMTAB_AT`]: the first symbol after the null one.
const SYMBOL_ONE_NAME: usize = SYMTAB_AT + 24;

/// The refusal `object` gets from the loader's symbol walk.
fn refusal(object: Object) -> ElfError {
    let mut elf = Elf::parse(Cursor::new(object.build())).expect("a well-formed header");
    elf.dynsym_names(LIMIT)
        .expect_err("the walk must refuse, never read it as a short symbol list")
}

/// The names `object` yields, in order.
fn names(object: Object) -> Vec<String> {
    let mut elf = Elf::parse(Cursor::new(object.build())).expect("a well-formed header");
    elf.dynsym_names(LIMIT)
        .expect("the honest table is read")
        .into_iter()
        .map(|symbol| symbol.name)
        .collect()
}

#[test]
fn an_extra_dt_syment_does_not_change_which_bytes_are_symbols() {
    // `DT_SYMENT` is the entry size a linker writes; the loader strides by its own width.
    let object = dynamic_symbols_with(Class::Elf64, &NAMES, Hash::Sysv, &[(11, 8)]);
    assert_eq!(names(object), ["", "main", "helper"]);
}

#[test]
fn a_string_size_larger_than_the_limit_is_refused_before_it_is_read() {
    let mut object = dynamic_symbols(Class::Elf64, &NAMES, Hash::Sysv);
    object.put(STRSZ_VALUE, &(1_u64 << 40).to_le_bytes());
    let err = refusal(object);
    assert!(
        matches!(err, ElfError::SectionTooLarge { size } if size == 1 << 40),
        "{err}"
    );
}

#[test]
fn a_string_size_larger_than_its_segment_is_refused() {
    let mut object = dynamic_symbols(Class::Elf64, &NAMES, Hash::Sysv);
    object.put(STRSZ_VALUE, &0x1_0000_u64.to_le_bytes());
    let err = refusal(object);
    assert!(matches!(err, ElfError::OutsideLoadSegment), "{err}");
}

#[test]
fn a_symbol_table_that_overlaps_the_string_table_is_refused() {
    let mut object = dynamic_symbols(Class::Elf64, &NAMES, Hash::Sysv);
    object.put(SYMTAB_VALUE, &STRTAB_AT.to_le_bytes());
    let err = refusal(object);
    assert!(matches!(err, ElfError::OverlappingDynamicTables), "{err}");
}

#[test]
fn a_symbol_count_above_the_limit_is_refused_without_allocating_it() {
    // `nchain` = 3 000 000 symbols is a 72 MB table: over the 64 MiB limit.
    let mut object = dynamic_symbols(Class::Elf64, &NAMES, Hash::Sysv);
    object.put(NCHAIN, &3_000_000_u32.to_le_bytes());
    let err = refusal(object);
    assert!(
        matches!(err, ElfError::SectionTooLarge { size } if size == 72_000_000),
        "{err}"
    );
}

#[test]
fn a_gnu_hash_bucket_past_the_table_is_refused_as_truncated() {
    // The highest bucket names a symbol whose chain word is far past the hash table.
    let mut object = dynamic_symbols(Class::Elf64, &NAMES, Hash::Gnu);
    object.put(GNU_BUCKET, &0x7fff_fffe_u32.to_le_bytes());
    let err = refusal(object);
    assert!(matches!(err, ElfError::HashTableTruncated), "{err}");
}

#[test]
fn a_gnu_chain_with_no_end_bit_inside_its_table_is_refused_as_truncated() {
    // One bucket, one symbol, and a chain word with no end bit at the very end of the
    // mapped table: the walk runs out of bytes and refuses.
    let mut object = Object::new(Class::Elf64);
    let mut hash = Vec::new();
    for word in [1_u32, 1, 1, 6] {
        hash.extend(word.to_le_bytes());
    }
    hash.extend(u64::MAX.to_le_bytes());
    hash.extend(1_u32.to_le_bytes());
    hash.extend(0_u32.to_le_bytes());
    let array = dynamic_array(
        Class::Elf64,
        &[
            (DT_SYMTAB, 0x300),
            (DT_STRTAB, 0x320),
            (DT_STRSZ, 8),
            (DT_GNU_HASH, HASH_AT as u64),
        ],
    );
    object.put(BODY, &array).put(HASH_AT, &hash);
    let len = object.body_len();
    object
        .segment(Segment::load(0, 0, len, len))
        .segment(Segment::dynamic(
            BODY as u64,
            BODY as u64,
            array.len() as u64,
        ));
    let err = refusal(object);
    assert!(matches!(err, ElfError::HashTableTruncated), "{err}");
}

#[test]
fn a_symbol_table_the_loader_cannot_map_is_refused() {
    let mut object = dynamic_symbols(Class::Elf64, &NAMES, Hash::Sysv);
    object.put(SYMTAB_VALUE, &0x9000_u64.to_le_bytes());
    let err = refusal(object);
    assert!(matches!(err, ElfError::UnmappedAddress), "{err}");
}

#[test]
fn a_hash_table_the_loader_cannot_map_is_refused() {
    let mut object = dynamic_symbols(Class::Elf64, &NAMES, Hash::Sysv);
    object.put(HASH_VALUE, &0x9000_u64.to_le_bytes());
    let err = refusal(object);
    assert!(matches!(err, ElfError::UnmappedAddress), "{err}");
}

#[test]
fn two_symbol_tables_are_refused_rather_than_one_being_chosen() {
    let object = dynamic_symbols_with(
        Class::Elf64,
        &NAMES,
        Hash::Sysv,
        &[(DT_SYMTAB, SYMTAB_AT as u64)],
    );
    let err = refusal(object);
    assert!(matches!(err, ElfError::DuplicateSymbolTable), "{err}");
}

#[test]
fn two_string_sizes_are_refused_rather_than_one_being_chosen() {
    let object = dynamic_symbols_with(Class::Elf64, &NAMES, Hash::Sysv, &[(DT_STRSZ, 1)]);
    let err = refusal(object);
    assert!(matches!(err, ElfError::DuplicateStringTableSize), "{err}");
}

#[test]
fn two_sysv_hash_tables_are_refused_rather_than_one_being_chosen() {
    let object = dynamic_symbols_with(
        Class::Elf64,
        &NAMES,
        Hash::Sysv,
        &[(DT_HASH, HASH_AT as u64)],
    );
    let err = refusal(object);
    assert!(matches!(err, ElfError::DuplicateSymbolHash), "{err}");
}

#[test]
fn a_symbol_name_offset_outside_the_string_table_is_refused() {
    let mut object = dynamic_symbols(Class::Elf64, &NAMES, Hash::Sysv);
    object.put(SYMBOL_ONE_NAME, &0x1000_u32.to_le_bytes());
    let err = refusal(object);
    assert!(matches!(err, ElfError::SymbolNameOutOfRange), "{err}");
}

#[test]
fn a_name_with_no_nul_inside_dt_strsz_is_refused_not_truncated() {
    // `DT_STRSZ` = 5 cuts "main" off before its terminator, which the loader would find.
    let mut object = dynamic_symbols(Class::Elf64, &NAMES, Hash::Sysv);
    object.put(STRSZ_VALUE, &5_u64.to_le_bytes());
    let err = refusal(object);
    assert!(matches!(err, ElfError::SymbolNameOutOfRange), "{err}");
}

#[test]
fn a_file_cut_inside_its_symbol_table_is_refused() {
    let mut file = dynamic_symbols(Class::Elf64, &NAMES, Hash::Sysv).build();
    file.truncate(SYMTAB_AT + 0x10);
    let mut elf = Elf::parse(Cursor::new(file)).expect("the header and program headers are whole");
    let err = elf
        .dynsym_names(LIMIT)
        .expect_err("the table runs past the end of the file");
    assert!(matches!(err, ElfError::SectionPastEnd), "{err}");
}

#[test]
fn two_loads_that_share_a_page_are_refused_before_any_table_is_read() {
    let mut object = dynamic_symbols(Class::Elf64, &NAMES, Hash::Sysv);
    let len = object.body_len();
    object.segment(Segment::load(0, 0, len, len));
    let err = refusal(object);
    assert!(matches!(err, ElfError::OverlappingLoad), "{err}");
}

/// The first SysV chain word of the table at [`HASH_AT`]: after `nbucket`, `nchain`
/// and one bucket.
const SYSV_CHAIN: usize = HASH_AT + 8 + 4;

#[test]
fn a_sysv_chain_that_cycles_is_refused() {
    // Bucket 0 -> symbol 1 -> symbol 2 -> symbol 1: the chain never reaches STN_UNDEF.
    let mut object = dynamic_symbols(Class::Elf64, &NAMES, Hash::Sysv);
    object.put(SYSV_CHAIN + 8, &1_u32.to_le_bytes());
    let err = refusal(object);
    assert!(matches!(err, ElfError::CyclicHashChain), "{err}");
}

#[test]
fn a_sysv_chain_index_past_the_hash_table_is_refused() {
    let mut object = dynamic_symbols(Class::Elf64, &NAMES, Hash::Sysv);
    object.put(SYSV_CHAIN + 4, &0x1000_u32.to_le_bytes());
    let err = refusal(object);
    assert!(matches!(err, ElfError::HashTableTruncated), "{err}");
}

#[test]
fn a_nul_free_string_table_is_refused_at_the_first_name() {
    // A 4 MiB string table with no NUL, and a thousand symbols that all name offset 1.
    let table_at = SYMTAB_AT;
    let mut table = symbol(Class::Elf64, 0, 0, 0, 0, 0);
    for _ in 0..1000 {
        table.extend(symbol(Class::Elf64, 1, 1, 0x1000, 0x10, GLOBAL_FUNC));
    }
    let strtab_at = table_at + table.len();
    let strtab = vec![b'a'; 4 * 1024 * 1024];
    let array = dynamic_array(
        Class::Elf64,
        &[
            (DT_SYMTAB, table_at as u64),
            (DT_STRTAB, strtab_at as u64),
            (DT_STRSZ, strtab.len() as u64),
            (DT_HASH, HASH_AT as u64),
        ],
    );
    let mut object = Object::new(Class::Elf64);
    object
        .put(BODY, &array)
        .put(HASH_AT, &sysv_hash(1001))
        .put(table_at, &table)
        .put(strtab_at, &strtab);
    let len = object.body_len();
    object
        .segment(Segment::load(0, 0, len, len))
        .segment(Segment::dynamic(
            BODY as u64,
            BODY as u64,
            array.len() as u64,
        ));
    let err = refusal(object);
    assert!(matches!(err, ElfError::SymbolNameOutOfRange), "{err}");
}

#[test]
fn many_symbols_naming_one_long_string_exhaust_the_name_budget() {
    // One 4000-byte name, then 600 symbols that all point at it: 600 x 4001 bytes is
    // far more than the 1 MiB the walk may spend on names.
    let long = "a".repeat(4000);
    let mut names: Vec<(&str, u16)> = vec![(long.as_str(), 1)];
    names.extend(std::iter::repeat_n(("", 1), 600));
    let mut object = dynamic_symbols(Class::Elf64, &names, Hash::Sysv);
    for index in 2..=601 {
        object.put(SYMTAB_AT + 24 * index, &1_u32.to_le_bytes());
    }
    let mut elf = Elf::parse(Cursor::new(object.build())).expect("a well-formed header");
    let err = elf
        .dynsym_names(1 << 20)
        .expect_err("the names must spend the budget and refuse");
    assert!(matches!(err, ElfError::SymbolNamesTooLarge), "{err}");
}

#[test]
fn an_import_is_read_as_undefined_and_never_as_an_export() {
    // Every symbol the builder writes is `GLOBAL_FUNC`; `helper` has shndx 0, so it is
    // the import and must read as undefined.
    let object = dynamic_symbols(Class::Elf64, &NAMES, Hash::Sysv);
    let mut elf = Elf::parse(Cursor::new(object.build())).expect("a well-formed header");
    let helper = elf
        .dynsym_symbols(LIMIT)
        .expect("the table is read")
        .into_iter()
        .find(|symbol| symbol.name == "helper")
        .expect("helper is in the table");
    assert!(!helper.defined);
    assert_eq!(helper.kind, GLOBAL_FUNC & 0x0f);
}
