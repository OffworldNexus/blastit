//! The dynamic walks read one name at a time, never a whole string table.
//!
//! The boot's `DT_RPATH`/`DT_RUNPATH` scan used to read the whole string table
//! under a 4 MiB cap, so a stock Node 22 (its `.dynstr` is 7.8 MB) was refused
//! before a single search path was looked at. These tests build real little-endian
//! ELF64 bytes with [`common::Object`]: a `PT_LOAD` mapping the body, a `PT_DYNAMIC`
//! naming the array the loader reads, the `DT_STRTAB` the array names, and a section
//! table a linker would write. They read the objects through the public reader.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#[allow(dead_code)]
mod common;

use std::io::Cursor;

use blastit_sys::elf::{
    Class, Elf, ElfError, MAX_DYNAMIC_STRING_BYTES, MAX_DYNAMIC_STRING_TOTAL_BYTES,
};
use common::{
    BODY, DT_RPATH, DT_RUNPATH, Object, SHT_DYNAMIC, SHT_STRTAB, Section, Segment, dynamic_array,
};

const DT_NEEDED: u64 = 1;

/// How many full `.dynstr` windows one walk may spend (16 with the shipped budget).
const WINDOWS: u64 = MAX_DYNAMIC_STRING_TOTAL_BYTES / MAX_DYNAMIC_STRING_BYTES;

/// Well past the old 4 MiB cap, so a whole-table read cannot be what passes.
const STRTAB_LEN: usize = 5 * 1024 * 1024;

/// The bound on the dynamic array the tests pass (a real one is a few hundred bytes).
const LIMIT: u64 = 64 * 1024;

/// Where the `PT_DYNAMIC` array starts: the body's first byte, after the headers.
const DYNAMIC_AT: usize = BODY;

/// An ELF64 object whose `PT_DYNAMIC` array is `entries`, then a `DT_STRTAB` at
/// the string table, then `DT_NULL`, with `strtab` as its string table.
fn object(entries: &[(u64, u64)], strtab: &[u8]) -> Vec<u8> {
    object_with_entsize(entries, strtab, 16)
}

/// [`object`] with the `SHT_DYNAMIC` section header's `sh_entsize` set to `entsize`.
fn object_with_entsize(entries: &[(u64, u64)], strtab: &[u8], entsize: u64) -> Vec<u8> {
    // The array holds the entries, the `DT_STRTAB` and the terminating `DT_NULL`.
    let array_len = (entries.len() + 2) * 16;
    let strtab_at = DYNAMIC_AT + array_len;
    let mut array = entries.to_vec();
    array.push((common::DT_STRTAB, strtab_at as u64));
    let mut object = Object::new(Class::Elf64);
    object
        .put(DYNAMIC_AT, &dynamic_array(Class::Elf64, &array))
        .put(strtab_at, strtab);
    let len = object.body_len();
    object
        .segment(Segment::load(0, 0, len, len))
        .segment(Segment::dynamic(
            DYNAMIC_AT as u64,
            DYNAMIC_AT as u64,
            array_len as u64,
        ))
        .section(Section {
            kind: SHT_STRTAB,
            offset: strtab_at as u64,
            size: strtab.len() as u64,
            link: 0,
            entsize: 0,
        })
        .section(Section {
            kind: SHT_DYNAMIC,
            offset: DYNAMIC_AT as u64,
            size: array_len as u64,
            link: 1,
            entsize,
        });
    object.build()
}

/// A `.dynstr` of `len` NUL bytes with each `(offset, name)` written into it.
fn strtab_with(len: usize, names: &[(usize, &[u8])]) -> Vec<u8> {
    let mut table = vec![0_u8; len];
    for (at, name) in names {
        table[*at..*at + name.len()].copy_from_slice(name);
    }
    table
}

/// The strings of `tags`, read from `file` the way the boot's scan reads them.
fn read(file: Vec<u8>, tags: &[u64]) -> Result<Vec<String>, ElfError> {
    let mut elf = Elf::parse(Cursor::new(file)).expect("a well-formed ELF64 header");
    elf.dynamic_strings_any(tags, LIMIT)
}

#[test]
fn a_runpath_past_4_mib_of_string_table_is_read_by_its_own_name() {
    let deep = 4 * 1024 * 1024 + 100;
    let table = strtab_with(
        STRTAB_LEN,
        &[(1, b"/opt/a/lib\0"), (deep, b"/opt/deep/lib\0")],
    );
    let file = object(
        &[(DT_RPATH, 1), (DT_RUNPATH, u64::try_from(deep).unwrap())],
        &table,
    );
    let found = read(file, &[DT_RPATH, DT_RUNPATH]).expect("a 5 MiB .dynstr is not refused");
    assert_eq!(found, ["/opt/a/lib", "/opt/deep/lib"]);
}

#[test]
fn a_name_is_read_up_to_the_window_and_no_further() {
    // 4095 bytes then a NUL: the terminator is the last byte the window holds.
    let mut fits = vec![b'a'; usize::try_from(MAX_DYNAMIC_STRING_BYTES).unwrap() - 1];
    fits.push(0);
    let file = object(&[(DT_RUNPATH, 0)], &fits);
    let found = read(file, &[DT_RUNPATH]).expect("a name whose NUL is inside the window");
    assert_eq!(found, ["a".repeat(4095)]);

    // 4096 bytes and no NUL before the window ends: refused, not truncated.
    let mut too_long = vec![b'a'; usize::try_from(MAX_DYNAMIC_STRING_BYTES).unwrap()];
    too_long.push(0);
    let file = object(&[(DT_RUNPATH, 0)], &too_long);
    let err = read(file, &[DT_RUNPATH]).expect_err("no NUL inside 4 KiB");
    assert!(matches!(err, ElfError::DynamicString), "{err}");
}

#[test]
fn an_unterminated_name_at_the_end_of_the_table_is_refused() {
    let table = vec![b'a'; STRTAB_LEN];
    let offset = u64::try_from(STRTAB_LEN - 16).unwrap();
    let err = read(object(&[(DT_RUNPATH, offset)], &table), &[DT_RUNPATH])
        .expect_err("16 bytes to the table's end, none of them NUL");
    assert!(matches!(err, ElfError::DynamicString), "{err}");
}

#[test]
fn an_offset_at_or_past_the_end_of_the_table_is_refused() {
    let table = strtab_with(STRTAB_LEN, &[]);
    for offset in [u64::try_from(STRTAB_LEN).unwrap(), u64::MAX] {
        let err = read(object(&[(DT_RUNPATH, offset)], &table), &[DT_RUNPATH])
            .expect_err("an offset past .dynstr");
        assert!(matches!(err, ElfError::DynamicString), "{offset}: {err}");
    }
}

#[test]
fn a_name_that_is_not_utf8_is_refused() {
    let file = object(&[(DT_RUNPATH, 0)], b"\xff\xfe\0");
    let err = read(file, &[DT_RUNPATH]).expect_err("a non-UTF-8 search path");
    assert!(matches!(err, ElfError::DynamicString), "{err}");
}

#[test]
fn a_string_table_that_runs_past_the_end_of_the_file_is_refused() {
    // One entry, then `DT_STRTAB` and `DT_NULL`: the array is three 16-byte entries
    // and `.dynstr` starts after it. The table claims 5 MiB of which only 100 bytes
    // are in the file.
    let mut file = object(&[(DT_RUNPATH, 1)], &vec![0_u8; STRTAB_LEN]);
    file.truncate(DYNAMIC_AT + 3 * 16 + 100);
    // The section table went with the cut, so `e_shnum` is zeroed: a stripped
    // object, whose walk is the loader's and reaches the string table.
    file[0x3c..0x3e].copy_from_slice(&0_u16.to_le_bytes());
    let err = read(file, &[DT_RUNPATH]).expect_err("a .dynstr cut short");
    assert!(matches!(err, ElfError::SectionPastEnd), "{err}");
}

#[test]
fn a_dynamic_array_over_the_callers_limit_is_still_refused() {
    // A `DT_RUNPATH`, the `DT_STRTAB` the builder adds and the `DT_NULL`: 48 bytes.
    let file = object(&[(DT_RUNPATH, 1)], b"\0/x\0");
    let mut elf = Elf::parse(Cursor::new(file)).expect("a well-formed ELF64 header");
    let err = elf
        .dynamic_strings_any(&[DT_RUNPATH], 16)
        .expect_err("a 48-byte array under a 16-byte limit");
    assert!(
        matches!(err, ElfError::SectionTooLarge { size: 48 }),
        "{err}"
    );
}

#[test]
fn the_loader_strides_by_its_own_entry_size_not_by_sh_entsize() {
    // A hostile `sh_entsize` of 32 would read entry 0 as one 32-byte record and
    // never see the RUNPATH at index 1, which the loader (16-byte `Elf64_Dyn`)
    // honours. The walk must still find it.
    let file = object_with_entsize(&[(DT_NEEDED, 0), (DT_RUNPATH, 1)], b"\0/opt/lib\0", 32);
    let found = read(file, &[DT_RUNPATH]).expect("a RUNPATH the loader honours");
    assert_eq!(found, ["/opt/lib"]);
}

#[test]
fn the_name_budget_admits_its_windows_and_refuses_the_next() {
    // Every entry points at a name inside a 5 MiB table, so each one reads a full
    // window: the budget covers exactly `WINDOWS` of them.
    let table = strtab_with(STRTAB_LEN, &[(1, b"/opt/lib\0")]);
    let fits = vec![(DT_RUNPATH, 1_u64); usize::try_from(WINDOWS).unwrap()];
    let found = read(object(&fits, &table), &[DT_RUNPATH]).expect("the budget's own windows");
    assert_eq!(found, ["/opt/lib"; 16]);

    // A 1 MiB array would hold about 65 000 of these; the seventeenth is refused
    // before its read, so the walk never pays for the rest.
    let too_many = vec![(DT_RUNPATH, 1_u64); usize::try_from(WINDOWS).unwrap() + 1];
    let err = read(object(&too_many, &table), &[DT_RUNPATH])
        .expect_err("one window past the total budget");
    assert!(matches!(err, ElfError::DynamicString), "{err}");
}
