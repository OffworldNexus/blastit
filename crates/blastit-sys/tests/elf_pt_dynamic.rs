//! The dynamic loader reads `PT_DYNAMIC` and `DT_STRTAB`, both virtual addresses
//! mapped through `PT_LOAD`. It never reads the section header table. A walk that
//! trusts `SHT_DYNAMIC` reads what a stripped or spoofed section table says, not
//! what the loader will search, so a hostile object can hide its real
//! `DT_RUNPATH` behind a clean section table (design `R7`, issue #406).
//!
//! Every object here is real little-endian ELF bytes built with
//! [`common::Object`] and read through the public reader. A refusal is asserted
//! by its variant, so a case that starts reading as "no search path" fails.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#[allow(dead_code)]
mod common;

use std::io::Cursor;

use blastit_sys::elf::{Class, Elf, ElfError, SHT_DYNAMIC, SHT_STRTAB};
use common::{DT_RUNPATH, DT_STRTAB, Object, Section, Segment, dynamic_array, dynamic_entries};

/// The bound the host's provenance scan passes for a dynamic array.
const LIMIT: u64 = 1024 * 1024;

/// Where the `PT_DYNAMIC` array sits in the stripped layouts.
const DYNAMIC_AT: usize = 0x200;

/// Where the string table sits in the stripped layouts.
const STRTAB_AT: usize = 0x300;

/// The search path the object's string table names, at offset 1.
const EVIL: &[u8] = b"\0/tmp/evil\0";

/// A stripped ELF64 object (no section table): `array` at [`DYNAMIC_AT`], `strtab`
/// at [`STRTAB_AT`], one `PT_LOAD` that maps the whole body at its own offset, and
/// a `PT_DYNAMIC` naming the array.
fn stripped(class: Class, array: &[u8], strtab: &[u8]) -> Vec<u8> {
    let mut object = Object::new(class);
    object.put(DYNAMIC_AT, array).put(STRTAB_AT, strtab);
    let len = object.body_len();
    object
        .segment(Segment::load(0, 0, len, len))
        .segment(Segment::dynamic(
            DYNAMIC_AT as u64,
            DYNAMIC_AT as u64,
            array.len() as u64,
        ));
    object.build()
}

/// The `DT_RUNPATH` array a stripped ELF64 object names through [`STRTAB_AT`].
fn runpath_array(name_at: u64) -> Vec<u8> {
    dynamic_array(
        Class::Elf64,
        &[(DT_RUNPATH, name_at), (DT_STRTAB, STRTAB_AT as u64)],
    )
}

/// The `DT_RUNPATH` strings `file` yields through the loader's walk.
fn runpaths(file: Vec<u8>) -> Result<Vec<String>, ElfError> {
    let mut elf = Elf::parse(Cursor::new(file)).expect("the header and tables are well-formed");
    elf.dynamic_strings_any(&[DT_RUNPATH], LIMIT)
}

/// The refusal `file` gets from the walk; panics when the walk reads it.
fn refusal(file: Vec<u8>) -> ElfError {
    let mut elf = Elf::parse(Cursor::new(file)).expect("the header and tables are well-formed");
    elf.dynamic_strings_any(&[DT_RUNPATH], LIMIT)
        .expect_err("the walk must refuse, never read it as 'no search path'")
}

#[test]
fn the_runpath_the_loader_searches_is_read_not_the_one_a_section_table_advertises() {
    // The section table advertises a clean `SHT_DYNAMIC` naming `/usr/lib`; the
    // `PT_DYNAMIC` the loader maps names `/tmp/evil` in the same string table.
    let strtab = b"\0/usr/lib\0/tmp/evil\0";
    let mut object = Object::new(Class::Elf64);
    object
        .put(
            0x200,
            &dynamic_array(Class::Elf64, &[(DT_RUNPATH, 1), (DT_STRTAB, 0x300)]),
        )
        .put(
            0x240,
            &dynamic_array(Class::Elf64, &[(DT_RUNPATH, 10), (DT_STRTAB, 0x300)]),
        )
        .put(0x300, strtab);
    let len = object.body_len();
    object
        .segment(Segment::load(0, 0, len, len))
        .segment(Segment::dynamic(0x240, 0x240, 48))
        .section(Section {
            kind: SHT_STRTAB,
            offset: 0x300,
            size: strtab.len() as u64,
            link: 0,
            entsize: 0,
        })
        .section(Section {
            kind: SHT_DYNAMIC,
            offset: 0x200,
            size: 48,
            link: 1,
            entsize: 16,
        });
    let found = runpaths(object.build()).expect("the PT_DYNAMIC array is readable");
    assert_eq!(
        found,
        ["/tmp/evil"],
        "the loader searches PT_DYNAMIC's DT_RUNPATH"
    );
}

#[test]
fn a_stripped_object_is_read_through_its_program_headers() {
    let file = stripped(Class::Elf64, &runpath_array(1), EVIL);
    let mut elf = Elf::parse(Cursor::new(file.clone()))
        .expect("a missing section table is not a refusal at parse");
    assert_eq!(elf.section_count(), 0);
    let err = elf.section(0).expect_err("there are no sections to read");
    assert!(matches!(err, ElfError::NoSections), "{err}");
    assert_eq!(
        runpaths(file).expect("the loader's search path"),
        ["/tmp/evil"]
    );
}

#[test]
fn a_static_object_with_no_dynamic_segment_has_no_search_path() {
    let mut object = Object::new(Class::Elf64);
    object.segment(Segment::load(0, 0, 0x200, 0x200));
    let err = refusal(object.build());
    assert!(matches!(err, ElfError::NoDynamic), "{err}");
}

#[test]
fn two_dynamic_segments_are_refused_rather_than_one_being_chosen() {
    let mut object = Object::new(Class::Elf64);
    object
        .put(DYNAMIC_AT, &runpath_array(1))
        .put(STRTAB_AT, EVIL);
    let len = object.body_len();
    object
        .segment(Segment::load(0, 0, len, len))
        .segment(Segment::dynamic(0x200, 0x200, 48))
        .segment(Segment::dynamic(0x200, 0x200, 48));
    let err = refusal(object.build());
    assert!(matches!(err, ElfError::MultipleDynamic), "{err}");
}

#[test]
fn a_dynamic_vaddr_is_mapped_through_pt_load_not_read_at_its_p_offset() {
    // The real array sits at file offset 0x200 and its `PT_LOAD` maps it at vaddr
    // 0x1200 (congruent within the page, so the loader maps it). The `PT_DYNAMIC`
    // says `p_offset` 0x240, where a decoy array names `/usr/lib`. The loader uses
    // the vaddr, so `/tmp/evil` is the answer.
    let strtab = b"\0/tmp/evil\0/usr/lib\0";
    let mut object = Object::new(Class::Elf64);
    object
        .put(
            0x200,
            &dynamic_array(Class::Elf64, &[(DT_RUNPATH, 1), (DT_STRTAB, 0x2300)]),
        )
        .put(
            0x240,
            &dynamic_array(Class::Elf64, &[(DT_RUNPATH, 11), (DT_STRTAB, 0x2300)]),
        )
        .put(0x300, strtab);
    object
        .segment(Segment::load(0x200, 0x1200, 48, 48))
        .segment(Segment::load(
            0x300,
            0x2300,
            strtab.len() as u64,
            strtab.len() as u64,
        ))
        .segment(Segment::dynamic(0x240, 0x1200, 48));
    let found = runpaths(object.build()).expect("the vaddr's array is readable");
    assert_eq!(found, ["/tmp/evil"]);
}

#[test]
fn two_adjacent_page_disjoint_load_segments_are_read() {
    // Text in one page, the dynamic data in the next: neither shares a page with the
    // other, so the loader maps both and the walk reads the array through them.
    let mut object = Object::new(Class::Elf64);
    object
        .put(
            0x2000,
            &dynamic_array(Class::Elf64, &[(DT_RUNPATH, 1), (DT_STRTAB, 0x2100)]),
        )
        .put(0x2100, b"\0/opt/lib\0")
        // The second segment's file bytes end at 0x2200: pad the file to them.
        .put(0x21ff, &[0]);
    object
        .segment(Segment::load(0, 0, 0x1000, 0x1000))
        .segment(Segment::load(0x2000, 0x2000, 0x200, 0x200))
        .segment(Segment::dynamic(0x2000, 0x2000, 48));
    let found = runpaths(object.build()).expect("page-disjoint loads are read");
    assert_eq!(found, ["/opt/lib"]);
}

#[test]
fn a_dynamic_vaddr_mapped_by_no_load_segment_is_refused() {
    let mut object = Object::new(Class::Elf64);
    object
        .put(DYNAMIC_AT, &runpath_array(1))
        .put(STRTAB_AT, EVIL);
    let len = object.body_len();
    object
        .segment(Segment::load(0, 0, len, len))
        .segment(Segment::dynamic(0x200, 0x9000, 48));
    let err = refusal(object.build());
    assert!(matches!(err, ElfError::UnmappedAddress), "{err}");
}

#[test]
fn two_load_segments_on_the_same_addresses_are_refused_as_overlapping() {
    // Two identical `PT_LOAD`s map the same page twice: the page check refuses the
    // pair before the address lookup could call the mapping ambiguous.
    let mut object = Object::new(Class::Elf64);
    object
        .put(DYNAMIC_AT, &runpath_array(1))
        .put(STRTAB_AT, EVIL);
    let len = object.body_len();
    object
        .segment(Segment::load(0, 0, len, len))
        .segment(Segment::load(0, 0, len, len))
        .segment(Segment::dynamic(0x200, 0x200, 48));
    let err = refusal(object.build());
    assert!(matches!(err, ElfError::OverlappingLoad), "{err}");
}

#[test]
fn a_later_load_that_shares_a_page_with_an_earlier_one_is_refused_as_overlapping() {
    // The shape a hostile object uses to hide an evil array behind a benign one:
    // file 0x3200, the benign `PT_LOAD` B maps page 0x2000 from file 0x2000, and
    // `PT_LOAD` C maps 0x2800 from file 0x3800. Both fall in page 0x2000 once
    // rounded. glibc maps C over B's page, so the loader would read the evil
    // array, and the walk must not read the benign one.
    let mut object = Object::new(Class::Elf64);
    object
        .put(
            0x2000,
            &dynamic_array(Class::Elf64, &[(DT_RUNPATH, 1), (DT_STRTAB, 0x2100)]),
        )
        .put(0x2100, b"\0/usr/lib\0")
        .put(
            0x3800,
            &dynamic_array(Class::Elf64, &[(DT_RUNPATH, 1), (DT_STRTAB, 0x3900)]),
        )
        .put(0x3900, b"\0/tmp/evil\0");
    object
        .segment(Segment::load(0, 0, 0x1000, 0x1000))
        .segment(Segment::load(0x2000, 0x2000, 0x1000, 0x1000))
        .segment(Segment::load(0x3800, 0x2800, 0x100, 0x100))
        .segment(Segment::dynamic(0x2000, 0x2000, 32));
    let err = refusal(object.build());
    assert!(matches!(err, ElfError::OverlappingLoad), "{err}");
}

#[test]
fn a_load_whose_address_and_offset_disagree_within_a_page_is_refused() {
    // `p_vaddr ^ p_offset` is 0x1010 for offset 0x210 at vaddr 0x1200: the loader
    // refuses the object, so the walk must not map the bytes another way.
    let mut object = Object::new(Class::Elf64);
    object
        .put(DYNAMIC_AT, &runpath_array(1))
        .put(STRTAB_AT, EVIL);
    let len = object.body_len();
    object
        .segment(Segment::load(0x210, 0x1200, len, len))
        .segment(Segment::dynamic(0x200, 0x1200, 48));
    let err = refusal(object.build());
    assert!(matches!(err, ElfError::UnalignedLoad), "{err}");
}

#[test]
fn a_gigantic_dynamic_segment_is_refused_by_the_callers_limit() {
    let mut object = Object::new(Class::Elf64);
    object
        .put(DYNAMIC_AT, &runpath_array(1))
        .put(STRTAB_AT, EVIL);
    let len = object.body_len();
    object
        .segment(Segment::load(0, 0, len, len))
        .segment(Segment::dynamic(0x200, 0x200, 1 << 60));
    let mut elf = Elf::parse(Cursor::new(object.build())).expect("a well-formed header");
    let err = elf
        .dynamic_strings_any(&[DT_RUNPATH], LIMIT)
        .expect_err("a 2^60-byte array is over any limit");
    assert!(
        matches!(err, ElfError::SectionTooLarge { size } if size == 1 << 60),
        "{err}"
    );
}

#[test]
fn a_dynamic_array_past_the_file_bytes_of_its_load_segment_is_refused() {
    // The `PT_LOAD` holds 0x10 file bytes of the array; the rest of its 48 bytes
    // would be the loader's zeros, never data.
    let mut object = Object::new(Class::Elf64);
    object
        .put(DYNAMIC_AT, &runpath_array(1))
        .put(STRTAB_AT, EVIL);
    let len = object.body_len();
    object
        .segment(Segment::load(0, 0, 0x210, len))
        .segment(Segment::dynamic(0x200, 0x200, 48));
    let err = refusal(object.build());
    assert!(matches!(err, ElfError::OutsideLoadSegment), "{err}");
}

#[test]
fn a_dynamic_segment_past_the_end_of_the_file_is_refused() {
    // Within the limit and inside the `PT_LOAD`'s claimed bytes, but the file ends
    // long before them.
    let mut object = Object::new(Class::Elf64);
    object
        .put(DYNAMIC_AT, &runpath_array(1))
        .put(STRTAB_AT, EVIL);
    object
        .segment(Segment::load(0, 0, 2 << 20, 2 << 20))
        .segment(Segment::dynamic(0x200, 0x200, LIMIT));
    let err = refusal(object.build());
    assert!(matches!(err, ElfError::SectionPastEnd), "{err}");
}

#[test]
fn a_file_cut_inside_its_dynamic_array_is_refused() {
    let mut file = stripped(Class::Elf64, &runpath_array(1), EVIL);
    file.truncate(DYNAMIC_AT + 8);
    let err = refusal(file);
    assert!(matches!(err, ElfError::SectionPastEnd), "{err}");
}

#[test]
fn a_file_cut_inside_a_name_is_refused() {
    let mut file = stripped(Class::Elf64, &runpath_array(1), EVIL);
    file.truncate(STRTAB_AT + 3);
    let err = refusal(file);
    assert!(matches!(err, ElfError::SectionPastEnd), "{err}");
}

#[test]
fn a_file_cut_inside_its_program_header_table_is_refused_at_parse() {
    let file = stripped(Class::Elf64, &runpath_array(1), EVIL);
    let err = Elf::parse(Cursor::new(file[..0x60].to_vec()))
        .expect_err("two program headers, cut after the first");
    assert!(matches!(err, ElfError::ProgramTablePastEnd), "{err}");
}

#[test]
fn a_program_header_entry_that_is_not_exactly_its_class_width_is_refused_at_parse() {
    // `e_phentsize` at 0x36. glibc requires exactly `Elf64_Phdr` (56 bytes): a
    // smaller stride reads a torn header, a larger one a stride the loader never uses.
    for size in [40_u16, 64] {
        let mut file = stripped(Class::Elf64, &runpath_array(1), EVIL);
        file[0x36..0x38].copy_from_slice(&size.to_le_bytes());
        let err =
            Elf::parse(Cursor::new(file)).expect_err("a program header entry that is not 56 bytes");
        assert!(
            matches!(err, ElfError::ProgramEntriesWrongSize),
            "{size}: {err}"
        );
    }
}

#[test]
fn a_duplicated_dt_strtab_is_refused() {
    let array = dynamic_array(
        Class::Elf64,
        &[
            (DT_RUNPATH, 1),
            (DT_STRTAB, STRTAB_AT as u64),
            (DT_STRTAB, STRTAB_AT as u64),
        ],
    );
    let err = refusal(stripped(Class::Elf64, &array, EVIL));
    assert!(matches!(err, ElfError::DuplicateStringTable), "{err}");
}

#[test]
fn a_missing_dt_strtab_is_refused() {
    let array = dynamic_array(Class::Elf64, &[(DT_RUNPATH, 1)]);
    let err = refusal(stripped(Class::Elf64, &array, EVIL));
    assert!(matches!(err, ElfError::NoDynamicStringTable), "{err}");
}

#[test]
fn a_dt_strtab_the_loader_cannot_map_is_refused() {
    let array = dynamic_array(Class::Elf64, &[(DT_RUNPATH, 1), (DT_STRTAB, 0x9000)]);
    let err = refusal(stripped(Class::Elf64, &array, EVIL));
    assert!(matches!(err, ElfError::UnmappedAddress), "{err}");
}

#[test]
fn a_dynamic_array_with_no_dt_null_is_refused() {
    // The array fills its `PT_DYNAMIC` exactly, with no `DT_NULL` inside it.
    let array = dynamic_entries(
        Class::Elf64,
        &[(DT_RUNPATH, 1), (DT_STRTAB, STRTAB_AT as u64)],
    );
    let err = refusal(stripped(Class::Elf64, &array, EVIL));
    assert!(matches!(err, ElfError::UnterminatedDynamic), "{err}");
}

#[test]
fn an_elf32_object_is_read_through_pt_dynamic_not_its_section_table() {
    let strtab = b"\0/usr/lib\0/tmp/evil\0";
    let mut object = Object::new(Class::Elf32);
    object
        .put(
            0x200,
            &dynamic_array(Class::Elf32, &[(DT_RUNPATH, 1), (DT_STRTAB, 0x300)]),
        )
        .put(
            0x240,
            &dynamic_array(Class::Elf32, &[(DT_RUNPATH, 10), (DT_STRTAB, 0x300)]),
        )
        .put(0x300, strtab);
    let len = object.body_len();
    object
        .segment(Segment::load(0, 0, len, len))
        .segment(Segment::dynamic(0x240, 0x240, 24))
        .section(Section {
            kind: SHT_STRTAB,
            offset: 0x300,
            size: strtab.len() as u64,
            link: 0,
            entsize: 0,
        })
        .section(Section {
            kind: SHT_DYNAMIC,
            offset: 0x200,
            size: 24,
            link: 1,
            entsize: 8,
        });
    let found = runpaths(object.build()).expect("the 32-bit PT_DYNAMIC array");
    assert_eq!(found, ["/tmp/evil"]);
}

#[test]
fn a_synthetic_eight_mib_string_table_with_a_runpath_deep_inside_is_read() {
    // A string table far past any whole-table read: the name sits at 8 MiB and is
    // read on its own, inside its `PT_LOAD`.
    let deep = 8 * 1024 * 1024;
    let mut strtab = vec![0_u8; deep + 64];
    strtab[deep..deep + 14].copy_from_slice(b"/opt/deep/lib\0");
    let file = stripped(Class::Elf64, &runpath_array(deep as u64), &strtab);
    let found = runpaths(file).expect("a deep RUNPATH in an 8 MiB .dynstr is not refused");
    assert_eq!(found, ["/opt/deep/lib"]);
}
