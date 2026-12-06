//! The loader's `dlsym`: which definition `Elf::resolve` gives a name. Each test writes one
//! crafted object to disk and asks the real reader, so every rule the loader applies is
//! pinned by an object the loader would treat the same way.
//!
//! The name-only list (`dynsym_names`) still lists the objects that are refused here: the
//! gates ask `resolve`, because a name the table lists is not a name the loader resolves.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#[allow(dead_code)]
mod common;

use std::fs::File;
use std::path::Path;

use blastit_sys::elf::{Class, Elf, ElfError, ElfSymbol};
use blastit_testkit::scratch::Scratch;
use common::{
    DT_GNU_HASH, DT_HASH, Sym, gnu_hash_table, gnu_name_hash, gnu_table, sysv_hash, sysv_table,
    table_image,
};

/// The bound the gates pass for a dynamic symbol table.
const LIMIT: u64 = 64 * 1024 * 1024;

/// `st_shndx` of a symbol the object defines in a section.
const DEFINED: u16 = 1;

/// `SHN_ABS`: an absolute symbol, whose value is the value and never a section address.
const ABS: u16 = 0xfff1;

/// `STB_GLOBAL << 4 | STT_*` for each type the rules name.
const GLOBAL_NOTYPE: u8 = 0x10;
const GLOBAL_OBJECT: u8 = 0x11;
const GLOBAL_FUNC: u8 = 0x12;
const GLOBAL_SECTION: u8 = 0x13;
const GLOBAL_FILE: u8 = 0x14;
const GLOBAL_TLS: u8 = 0x16;
const GLOBAL_IFUNC: u8 = 0x1a;

/// A defined global symbol in section 1.
fn defined(name: &'static str, value: u64, info: u8) -> Sym {
    Sym {
        name,
        shndx: DEFINED,
        value,
        info,
    }
}

/// `object` written to a scratch file, and the symbol `name` resolves to in it.
fn resolve_in(tag: &str, object: &[u8], name: &str) -> Result<Option<ElfSymbol>, ElfError> {
    let scratch = Scratch::private(Path::new(env!("CARGO_TARGET_TMPDIR")), "elf-resolve", tag);
    let path = scratch.write("object.so", object);
    let file = File::open(&path).expect("the fixture opens");
    let mut elf = Elf::parse(file).expect("a well-formed object");
    elf.resolve(name, LIMIT)
}

/// [`resolve_in`] for a name the test expects to resolve.
fn resolved(tag: &str, object: &[u8], name: &str) -> ElfSymbol {
    resolve_in(tag, object, name)
        .expect("the object is readable")
        .unwrap_or_else(|| panic!("the loader resolves `{name}`, and so must the reader"))
}

/// Whether the name-only list still names `name` as defined in `object`.
fn listed_defined(tag: &str, object: &[u8], name: &str) -> bool {
    let scratch = Scratch::private(Path::new(env!("CARGO_TARGET_TMPDIR")), "elf-resolve", tag);
    let path = scratch.write("listed.so", object);
    let mut elf = Elf::parse(File::open(&path).expect("opens")).expect("a well-formed object");
    elf.dynsym_names(LIMIT)
        .expect("the table is readable")
        .iter()
        .any(|symbol| symbol.name == name && symbol.defined)
}

#[test]
fn a_gnu_hash_resolves_each_defined_name_to_its_own_symbol() {
    let syms = [
        defined("main", 0x1000, GLOBAL_FUNC),
        defined("data", 0x1010, GLOBAL_OBJECT),
    ];
    let object = table_image(
        Class::Elf64,
        &syms,
        DT_GNU_HASH,
        &gnu_hash_table(Class::Elf64, &["main", "data"]),
    )
    .build();
    let main = resolved("gnu-honest-main", &object, "main");
    assert_eq!((main.value, main.kind, main.defined), (0x1000, 2, true));
    let data = resolved("gnu-honest-data", &object, "data");
    assert_eq!((data.value, data.kind), (0x1010, 1));
    assert_eq!(
        resolve_in("gnu-honest-absent", &object, "absent").expect("readable"),
        None
    );
}

#[test]
fn a_sysv_hash_resolves_each_defined_name_to_its_own_symbol() {
    let syms = [
        defined("main", 0x1000, GLOBAL_FUNC),
        defined("data", 0x1010, GLOBAL_OBJECT),
    ];
    let object = table_image(Class::Elf64, &syms, DT_HASH, &sysv_hash(3)).build();
    assert_eq!(resolved("sysv-honest-data", &object, "data").value, 0x1010);
    assert_eq!(resolved("sysv-honest-main", &object, "main").value, 0x1000);
}

#[test]
fn an_elf32_object_resolves_through_its_own_symbol_width() {
    let syms = [defined("data", 0x1010, GLOBAL_OBJECT)];
    let object = table_image(Class::Elf32, &syms, DT_HASH, &sysv_hash(2)).build();
    let data = resolved("elf32-data", &object, "data");
    assert_eq!((data.value, data.kind), (0x1010, 1));
}

#[test]
fn a_gnu_bloom_filter_that_excludes_a_name_refuses_it_though_the_table_lists_it() {
    // The chains name `main` and `data` with their real hashes; the bloom word is zero,
    // so the loader's filter rejects both before it reads a chain.
    let chains = [gnu_name_hash("main") & !1, (gnu_name_hash("data") & !1) | 1];
    let hash = gnu_table(Class::Elf64, 1, 0, &[1], &chains);
    let syms = [
        defined("main", 0x1000, GLOBAL_FUNC),
        defined("data", 0x1010, GLOBAL_OBJECT),
    ];
    let object = table_image(Class::Elf64, &syms, DT_GNU_HASH, &hash).build();
    assert!(
        listed_defined("bloom-listed", &object, "main"),
        "the name-only list still names it"
    );
    assert_eq!(
        resolve_in("bloom-refused", &object, "main").expect("readable"),
        None,
        "the loader's bloom filter does not admit `main`"
    );
}

#[test]
fn a_sysv_bucket_that_reaches_no_symbol_refuses_the_name_the_table_lists() {
    let syms = [
        defined("main", 0x1000, GLOBAL_FUNC),
        defined("data", 0x1010, GLOBAL_OBJECT),
    ];
    let object = table_image(Class::Elf64, &syms, DT_HASH, &sysv_table(&[0], &[0, 0, 0])).build();
    assert!(listed_defined("empty-bucket-listed", &object, "main"));
    assert_eq!(
        resolve_in("empty-bucket", &object, "main").expect("readable"),
        None,
        "no bucket chain reaches `main`"
    );
}

#[test]
fn a_gnu_chain_whose_hash_never_matches_the_name_refuses_it() {
    // One bucket reaches symbol 1, but neither chain word carries a name's hash bits.
    let syms = [
        defined("main", 0x1000, GLOBAL_FUNC),
        defined("data", 0x1010, GLOBAL_OBJECT),
    ];
    let hash = gnu_table(Class::Elf64, 1, u64::MAX, &[1], &[0, 1]);
    let object = table_image(Class::Elf64, &syms, DT_GNU_HASH, &hash).build();
    assert!(listed_defined("chain-listed", &object, "main"));
    assert_eq!(
        resolve_in("chain-mismatch", &object, "main").expect("readable"),
        None
    );
}

#[test]
fn a_defined_symbol_at_value_zero_resolves_only_when_it_is_abs_or_tls() {
    let syms = [
        defined("plain", 0, GLOBAL_FUNC),
        Sym {
            name: "absolute",
            shndx: ABS,
            value: 0,
            info: GLOBAL_FUNC,
        },
        defined("thread", 0, GLOBAL_TLS),
    ];
    let object = table_image(Class::Elf64, &syms, DT_HASH, &sysv_hash(4)).build();
    assert_eq!(
        resolve_in("zero-plain", &object, "plain").expect("readable"),
        None,
        "a defined non-ABS, non-TLS symbol at address 0 is never mapped where the loader would look"
    );
    assert_eq!(resolved("zero-abs", &object, "absolute").value, 0);
    assert_eq!(resolved("zero-tls", &object, "thread").kind, 6);
}

#[test]
fn a_section_or_file_symbol_with_the_name_is_not_a_definition() {
    let syms = [
        defined("section_name", 0x1000, GLOBAL_SECTION),
        defined("file_name", 0x2000, GLOBAL_FILE),
    ];
    let object = table_image(Class::Elf64, &syms, DT_HASH, &sysv_hash(3)).build();
    for name in ["section_name", "file_name"] {
        assert_eq!(
            resolve_in(&format!("type-{name}"), &object, name).expect("readable"),
            None,
            "`{name}` is a STT_SECTION/STT_FILE symbol, which the loader never returns"
        );
    }
}

#[test]
fn an_import_is_never_a_definition_even_with_a_nonzero_value() {
    // The loader may accept a nonzero-valued undefined symbol; refusing it is the safe
    // direction, so the reader never reports it as a definition.
    let syms = [Sym {
        name: "imported",
        shndx: 0,
        value: 0x1000,
        info: GLOBAL_FUNC,
    }];
    let object = table_image(Class::Elf64, &syms, DT_HASH, &sysv_hash(2)).build();
    assert_eq!(
        resolve_in("import", &object, "imported").expect("readable"),
        None
    );
}

#[test]
fn an_undefined_zero_valued_entry_is_skipped_and_the_definition_behind_it_wins() {
    // Both entries are `main`; the first in the chain is an import at value 0, which the
    // loader's check skips, so the definition behind it is the one it resolves.
    let syms = [
        Sym {
            name: "main",
            shndx: 0,
            value: 0,
            info: GLOBAL_FUNC,
        },
        defined("main", 0x1000, GLOBAL_FUNC),
    ];
    let hash = gnu_hash_table(Class::Elf64, &["main", "main"]);
    let object = table_image(Class::Elf64, &syms, DT_GNU_HASH, &hash).build();
    assert_eq!(resolved("skip-undef", &object, "main").value, 0x1000);
}

#[test]
fn the_first_definition_on_the_chain_wins_not_the_first_in_the_table() {
    // The table lists `main` at 0x1000 first, but the bucket chain runs 2 -> 1, so the
    // loader's first match is the symbol at 0x2000.
    let syms = [
        defined("main", 0x1000, GLOBAL_FUNC),
        defined("main", 0x2000, GLOBAL_FUNC),
    ];
    let object = table_image(Class::Elf64, &syms, DT_HASH, &sysv_table(&[2], &[0, 0, 1])).build();
    assert_eq!(resolved("chain-order", &object, "main").value, 0x2000);
}

#[test]
fn a_sysv_chain_that_loops_is_refused_rather_than_walked_forever() {
    let syms = [
        defined("main", 0x1000, GLOBAL_FUNC),
        defined("data", 0x1010, GLOBAL_OBJECT),
    ];
    let object = table_image(Class::Elf64, &syms, DT_HASH, &sysv_table(&[1], &[0, 2, 1])).build();
    let err = resolve_in("cycle", &object, "absent").expect_err("the chain loops");
    assert!(matches!(err, ElfError::CyclicHashChain), "{err}");
}

#[test]
fn a_gnu_bloom_size_that_is_not_a_power_of_two_is_refused() {
    let syms = [defined("main", 0x1000, GLOBAL_FUNC)];
    let hash = gnu_table(Class::Elf64, 3, u64::MAX, &[1], &[0]);
    let object = table_image(Class::Elf64, &syms, DT_GNU_HASH, &hash).build();
    let err = resolve_in("bloom-size", &object, "main").expect_err("3 bloom words");
    assert!(matches!(err, ElfError::BloomFilterNotPowerOfTwo), "{err}");
}

#[test]
fn a_defined_ifunc_resolves_like_any_function() {
    let syms = [defined("pick", 0x1000, GLOBAL_IFUNC)];
    let object = table_image(Class::Elf64, &syms, DT_HASH, &sysv_hash(2)).build();
    assert_eq!(resolved("ifunc", &object, "pick").kind, 10);
    let plain = [defined("plain", 0x1000, GLOBAL_NOTYPE)];
    let object = table_image(Class::Elf64, &plain, DT_HASH, &sysv_hash(2)).build();
    assert_eq!(resolved("notype", &object, "plain").kind, 0);
}
