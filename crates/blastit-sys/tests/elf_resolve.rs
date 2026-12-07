//! The loader's `dlsym`: which definition `Elf::resolve` gives a name. Each test writes one
//! crafted object to disk and asks the real reader, so every rule the loader applies is
//! pinned by an object the loader would treat the same way.
//!
//! The name-only list (`dynsym_names`) still lists the objects that are refused here: the
//! gates ask `resolve`, because a name the table lists is not a name the loader resolves.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#[allow(dead_code)]
mod common;

use std::collections::BTreeSet;
use std::fs::File;
use std::path::Path;
use std::time::{Duration, Instant};

use blastit_sys::elf::{Class, Elf, ElfError, ElfSymbol, STV_HIDDEN, STV_INTERNAL};
use blastit_testkit::scratch::Scratch;
use common::{
    BODY, DT_GNU_HASH, DT_HASH, DT_STRSZ, DT_STRTAB, DT_SYMTAB, Object, SYMTAB_AT, Segment, Sym,
    dynamic_array, gnu_hash_honest, gnu_hash_table, gnu_name_hash, gnu_table, gnu_table_at,
    gnu_table_with_shift, symbol, sysv_hash, sysv_table, table_image, table_image_full,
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

/// `STB_LOCAL << 4 | STT_FUNC` and `STB_WEAK << 4 | STT_FUNC`.
const LOCAL_FUNC: u8 = 0x02;
const WEAK_FUNC: u8 = 0x22;

/// `STB_GNU_UNIQUE << 4 | STT_FUNC`.
const UNIQUE_FUNC: u8 = 0xa2;

/// `STV_DEFAULT` and `STV_PROTECTED`: visibilities the loader binds to.
const DEFAULT_VISIBILITY: u8 = 0;
const PROTECTED: u8 = 3;

/// A defined global symbol in section 1, with the default visibility.
fn defined(name: &'static str, value: u64, info: u8) -> Sym {
    Sym {
        name,
        shndx: DEFINED,
        value,
        info,
        other: DEFAULT_VISIBILITY,
    }
}

/// `sym` with its `st_other` visibility set to `other`.
fn with_visibility(sym: Sym, other: u8) -> Sym {
    Sym { other, ..sym }
}

/// `object` written to a scratch file, and the symbol `name` resolves to in it.
fn resolve_in(tag: &str, object: &[u8], name: &str) -> Result<Option<ElfSymbol>, ElfError> {
    resolve_under(tag, object, name, LIMIT)
}

/// [`resolve_in`] under the caller's `limit` rather than the gates' bound.
fn resolve_under(
    tag: &str,
    object: &[u8],
    name: &str,
    limit: u64,
) -> Result<Option<ElfSymbol>, ElfError> {
    let scratch = Scratch::private(Path::new(env!("CARGO_TARGET_TMPDIR")), "elf-resolve", tag);
    let path = scratch.write("object.so", object);
    let file = File::open(&path).expect("the fixture opens");
    let mut elf = Elf::parse(file).expect("a well-formed object");
    elf.resolve(name, limit)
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
fn a_gnu_table_with_an_undefined_prefix_and_a_multi_word_bloom_resolves_each_name() {
    // The linker puts the undefined imports first, outside the hash table: the hashed
    // symbols start at `symoffset` 3, and the four names spread over the four bloom words.
    for class in [Class::Elf64, Class::Elf32] {
        let names = ["alpha", "beta", "gamma", "delta"];
        let bits: u32 = if class.is_64() { 64 } else { 32 };
        let words: BTreeSet<u32> = names
            .iter()
            .map(|name| (gnu_name_hash(name) / bits) % 4)
            .collect();
        assert!(
            words.len() > 1,
            "the fixture spreads its names over more than one bloom word"
        );
        let syms = [
            Sym {
                name: "printf",
                shndx: 0,
                value: 0,
                info: GLOBAL_FUNC,
                other: DEFAULT_VISIBILITY,
            },
            Sym {
                name: "malloc",
                shndx: 0,
                value: 0,
                info: GLOBAL_FUNC,
                other: DEFAULT_VISIBILITY,
            },
            defined("alpha", 0x1000, GLOBAL_FUNC),
            defined("beta", 0x1010, GLOBAL_OBJECT),
            defined("gamma", 0x1020, GLOBAL_FUNC),
            defined("delta", 0x1030, GLOBAL_FUNC),
        ];
        let hash = gnu_hash_honest(class, 3, 4, &names);
        let object = table_image(class, &syms, DT_GNU_HASH, &hash).build();
        let tag = format!("gnu-prefix-{class:?}");
        for (name, value) in [
            ("alpha", 0x1000),
            ("beta", 0x1010),
            ("gamma", 0x1020),
            ("delta", 0x1030),
        ] {
            assert_eq!(
                resolved(&format!("{tag}-{name}"), &object, name).value,
                value,
                "{class:?}: `{name}` is the symbol the chain names"
            );
        }
        for name in ["printf", "malloc", "omega"] {
            assert_eq!(
                resolve_in(&format!("{tag}-{name}"), &object, name).expect("readable"),
                None,
                "{class:?}: `{name}` is not a definition the table holds"
            );
        }
    }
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
            other: DEFAULT_VISIBILITY,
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
        other: DEFAULT_VISIBILITY,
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
            other: DEFAULT_VISIBILITY,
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
fn a_local_symbol_is_passed_over_for_a_global_one_later_on_the_chain() {
    // Bucket 0 reaches symbol 1, a local `main`, whose chain word leads to the global
    // `main` at 0x2000: the loader never binds to the local one.
    let syms = [
        defined("main", 0x1000, LOCAL_FUNC),
        defined("main", 0x2000, GLOBAL_FUNC),
    ];
    let object = table_image(Class::Elf64, &syms, DT_HASH, &sysv_table(&[1], &[0, 2, 0])).build();
    assert_eq!(resolved("local-then-global", &object, "main").value, 0x2000);

    let alone = [defined("main", 0x1000, LOCAL_FUNC)];
    let object = table_image(Class::Elf64, &alone, DT_HASH, &sysv_hash(2)).build();
    assert_eq!(
        resolve_in("local-alone", &object, "main").expect("readable"),
        None,
        "a local symbol alone is not something the loader resolves"
    );
}

#[test]
fn weak_and_unique_bindings_resolve_like_a_global_one() {
    for (tag, info) in [("weak", WEAK_FUNC), ("unique", UNIQUE_FUNC)] {
        let syms = [defined("main", 0x1000, info)];
        let object = table_image(Class::Elf64, &syms, DT_HASH, &sysv_hash(2)).build();
        assert_eq!(resolved(tag, &object, "main").value, 0x1000, "{tag}");
    }
}

#[test]
fn a_hidden_or_internal_symbol_is_passed_over_and_a_default_one_behind_it_wins() {
    for (tag, other) in [("hidden", STV_HIDDEN), ("internal", STV_INTERNAL)] {
        let syms = [with_visibility(defined("main", 0x1000, GLOBAL_FUNC), other)];
        let object = table_image(Class::Elf64, &syms, DT_HASH, &sysv_hash(2)).build();
        assert_eq!(
            resolve_in(tag, &object, "main").expect("readable"),
            None,
            "a {tag} symbol is refused"
        );
    }

    // The chain reaches the hidden `main` first; the default one behind it is the answer.
    let syms = [
        with_visibility(defined("main", 0x1000, GLOBAL_FUNC), STV_HIDDEN),
        defined("main", 0x2000, GLOBAL_FUNC),
    ];
    let object = table_image(Class::Elf64, &syms, DT_HASH, &sysv_table(&[1], &[0, 2, 0])).build();
    assert_eq!(
        resolved("hidden-then-default", &object, "main").value,
        0x2000
    );

    // A protected symbol is exported, so the loader binds to it.
    let syms = [with_visibility(
        defined("main", 0x1000, GLOBAL_FUNC),
        PROTECTED,
    )];
    let object = table_image(Class::Elf64, &syms, DT_HASH, &sysv_hash(2)).build();
    assert_eq!(resolved("protected", &object, "main").value, 0x1000);
}

#[test]
fn a_hidden_version_entry_is_passed_over_and_a_visible_definition_behind_it_wins() {
    // The chain reaches `main` at 0x1000 first, whose `DT_VERSYM` entry carries the hidden
    // bit; glibc's unversioned lookup skips it, so the visible `main` at 0x2000 wins.
    let syms = [
        defined("main", 0x1000, GLOBAL_FUNC),
        defined("main", 0x2000, GLOBAL_FUNC),
    ];
    let object = table_image_full(
        Class::Elf64,
        &syms,
        DT_HASH,
        &sysv_table(&[1], &[0, 2, 0]),
        Some(&[0x8002, 0x0002]),
    )
    .build();
    assert_eq!(
        resolved("versym-hidden-then-visible", &object, "main").value,
        0x2000
    );
}

#[test]
fn a_version_entry_decides_for_a_name_with_no_other_definition() {
    let syms = [defined("main", 0x1000, GLOBAL_FUNC)];
    let hidden =
        table_image_full(Class::Elf64, &syms, DT_HASH, &sysv_hash(2), Some(&[0x8002])).build();
    assert_eq!(
        resolve_in("versym-hidden-alone", &hidden, "main").expect("readable"),
        None,
        "a hidden version is not something an unversioned lookup returns"
    );
    let visible =
        table_image_full(Class::Elf64, &syms, DT_HASH, &sysv_hash(2), Some(&[0x0002])).build();
    assert_eq!(resolved("versym-visible", &visible, "main").value, 0x1000);
}

#[test]
fn a_version_table_too_short_for_a_reached_symbol_is_an_error_not_an_admission() {
    // The table holds the null symbol's entry only: symbol 1 has no entry to read.
    let syms = [defined("main", 0x1000, GLOBAL_FUNC)];
    let object = table_image_full(Class::Elf64, &syms, DT_HASH, &sysv_hash(2), Some(&[])).build();
    let err = resolve_in("versym-short", &object, "main").expect_err("no entry for symbol 1");
    assert!(matches!(err, ElfError::VersionTableTruncated), "{err}");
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
    assert_eq!(
        err.to_string(),
        "its symbol hash table has a malformed Bloom filter size: its word count is zero or not a power of two"
    );
}

#[test]
fn a_gnu_table_whose_symbol_offset_is_past_its_bucket_is_truncated_not_walked() {
    // A bucket that names a symbol below `symoffset` is outside the hashed symbols.
    let syms = [
        defined("main", 0x1000, GLOBAL_FUNC),
        defined("data", 0x1010, GLOBAL_OBJECT),
    ];
    let hash = gnu_table_at(Class::Elf64, 2, 1, u64::MAX, &[1], &[0, 0]);
    let object = table_image(Class::Elf64, &syms, DT_GNU_HASH, &hash).build();
    let err = resolve_in("symoffset-past", &object, "main").expect_err("bucket below symoffset");
    assert!(matches!(err, ElfError::HashTableTruncated), "{err}");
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

#[test]
fn a_gnu_bloom_shift_of_32_or_more_is_refused_where_the_bloom_word_would_pass() {
    // The loader's second Bloom bit is `(hash >> shift) & 63`. The word here holds `hash & 63`
    // and bit 0, so a walk that reads bit 0 in place of the shifted bit would admit the name
    // and its chain. A shift of 32 or more is refused: the bit it names is not one this walk
    // reproduces, so the object is never admitted.
    let name = "Py_InitializeEx";
    let hash = gnu_name_hash(name);
    let k = (0..32_u32)
        .find(|k| {
            let bit = (hash >> k) & 63;
            bit != 0 && bit != hash & 63
        })
        .expect("some shift below 32 names a third bit");
    let word = (1_u64 << (hash & 63)) | 1;
    assert_eq!(
        word & (1_u64 << ((hash >> k) & 63)),
        0,
        "the shifted bit is not in the filter, so a masked loader would refuse the name too"
    );
    let syms = [defined(name, 0x1000, GLOBAL_FUNC)];
    let chain = (hash & !1) | 1;
    let refused = gnu_table_with_shift(Class::Elf64, 1, 32 + k, 1, word, &[1], &[chain]);
    let object = table_image(Class::Elf64, &syms, DT_GNU_HASH, &refused).build();
    let err = resolve_in("bloom-shift-32", &object, name).expect_err("the shift is 32 or more");
    assert!(matches!(err, ElfError::BadBloomShift), "{err}");
    assert_eq!(
        err.to_string(),
        "its symbol hash table has a Bloom filter shift of 32 or more"
    );

    // The same table at the loader's usual shift of 6, with both Bloom bits set: resolved.
    let both = (1_u64 << (hash & 63)) | (1_u64 << ((hash >> 6) & 63));
    let admitted = gnu_table_with_shift(Class::Elf64, 1, 6, 1, both, &[1], &[chain]);
    let object = table_image(Class::Elf64, &syms, DT_GNU_HASH, &admitted).build();
    assert_eq!(resolved("bloom-shift-6", &object, name).value, 0x1000);
}

/// An ELF64 object whose one `DT_GNU_HASH` bucket chains `count` symbols, every one named
/// `x` and defined. Each chain word carries `chain`, the end bit on the last. A name whose
/// hash is `chain`'s reads each symbol's entry and its name; a name whose hash is not is
/// only a chain word read.
fn long_gnu_chain(count: u32, chain: u32) -> Vec<u8> {
    let mut table = symbol(Class::Elf64, 0, 0, 0, 0, 0);
    let x = symbol(Class::Elf64, 1, 1, 0x1000, 0x10, GLOBAL_FUNC);
    for _ in 0..count {
        table.extend_from_slice(&x);
    }
    let strtab = b"\0x\0".to_vec();
    let strtab_at = SYMTAB_AT + table.len();
    let hash_at = (strtab_at + strtab.len()).next_multiple_of(8);
    let chains: Vec<u32> = (0..count)
        .map(|index| if index + 1 == count { chain | 1 } else { chain })
        .collect();
    let hash = gnu_table_at(Class::Elf64, 1, 1, u64::MAX, &[1], &chains);
    let array = dynamic_array(
        Class::Elf64,
        &[
            (DT_SYMTAB, SYMTAB_AT as u64),
            (DT_STRTAB, strtab_at as u64),
            (DT_STRSZ, strtab.len() as u64),
            (DT_GNU_HASH, hash_at as u64),
        ],
    );
    let mut object = Object::new(Class::Elf64);
    object
        .put(BODY, &array)
        .put(SYMTAB_AT, &table)
        .put(strtab_at, &strtab)
        .put(hash_at, &hash);
    let len = object.body_len();
    object
        .segment(Segment::load(0, 0, len, len))
        .segment(Segment::dynamic(
            BODY as u64,
            BODY as u64,
            array.len() as u64,
        ));
    object.build()
}

#[test]
fn a_long_gnu_chain_of_non_matching_hashes_is_walked_and_resolves_to_nothing() {
    // 200 000 chain words, none carrying the name's hash: each is one word read, and the end
    // bit on the last ends the walk with no match.
    let object = long_gnu_chain(200_000, 0);
    let started = Instant::now();
    assert_eq!(
        resolve_in("long-chain-misses", &object, "main").expect("readable"),
        None
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "a 200 000-word chain is walked in well under a few seconds"
    );
}

#[test]
fn a_long_gnu_chain_of_matching_hashes_naming_another_symbol_is_read_within_the_budget() {
    // Every chain word carries the name's hash, so each symbol is read and its name compared.
    // The names are all `x`, which the walk decides on the first byte, so the walk costs a
    // few bytes per symbol and resolves to nothing.
    let chain = gnu_name_hash("main") & !1;
    let object = long_gnu_chain(200_000, chain);
    let started = Instant::now();
    assert_eq!(
        resolve_in("long-chain-names", &object, "main").expect("readable"),
        None
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "200 000 symbol entries and names are compared in well under a few seconds"
    );
}

#[test]
fn a_gnu_chain_that_spends_the_lookups_budget_is_a_bounded_error() {
    // Each step charges its chain word, its symbol entry and the name's bytes against the
    // limit: 64 KiB runs out long before the 200 000 steps the chain holds.
    let chain = gnu_name_hash("main") & !1;
    let object = long_gnu_chain(200_000, chain);
    let err = resolve_under("long-chain-budget", &object, "main", 64 * 1024)
        .expect_err("the walk spends its budget");
    assert!(matches!(err, ElfError::SymbolNamesTooLarge), "{err}");
}
