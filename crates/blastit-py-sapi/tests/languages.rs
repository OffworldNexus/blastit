//! The epic's freshness gate (`MB.67`): the generated CPython table equals a
//! fresh parse of `packaging/languages.tsv`.
//!
//! `build.rs` emits `SUPPORTED_MINORS`, `DEFAULT_MINOR`, `PY_MINOR_<digits>`,
//! `py_slug` and `SUPPORTED_MINORS_SENTENCE` from `packaging/languages.tsv`;
//! this file reads the same rows through `blastit_testkit::languages` (the one
//! test-side reader of that file) and asserts the emitted values equal them. This
//! is generator-output verification (the "one declaration" rule: no crate restates
//! a version), not a user-facing surface story, so it cites no `TESTING_PLAN.md`
//! section. A build script that emits a wrong minor turns this red (verified by
//! hand once, see `RESULT.md`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use blastit_py_sapi::{
    DEFAULT_MINOR, PREFERRED_MINORS, PY_MINOR_313, PY_MINOR_314, PY_MINOR_315, PY_MINOR_316,
    SUPPORTED_MINORS, default_minor, encode_py_minor, shim_file, supported_minors_sentence,
};
use blastit_testkit::languages::{declared_sentence, rows};

/// The minor of `"3.13"` (`13`).
fn minor_of(version: &str) -> u32 {
    version
        .split_once('.')
        .expect("a major.minor row")
        .1
        .parse()
        .expect("a numeric minor")
}

#[test]
fn the_supported_minors_are_the_tsv_newest_first() {
    let expected: Vec<u32> = rows("python")
        .iter()
        .map(|row| minor_of(&row.version))
        .collect();
    assert_eq!(SUPPORTED_MINORS.to_vec(), expected);
}

#[test]
fn the_default_minor_is_the_newest_row() {
    let python = rows("python");
    assert_eq!(DEFAULT_MINOR, python[0].version.as_str());
    assert_eq!(default_minor(), DEFAULT_MINOR);
}

/// The preference order is the stable rows; acceptance is every row (`MB.75`).
#[test]
fn discovery_prefers_the_stable_minors_and_accepts_every_declared_one() {
    let python = rows("python");
    let stable: Vec<u32> = python
        .iter()
        .filter(|row| row.in_channel("stable"))
        .map(|row| minor_of(&row.version))
        .collect();
    assert_eq!(PREFERRED_MINORS.to_vec(), stable);
    assert!(PREFERRED_MINORS.len() < SUPPORTED_MINORS.len());
    for minor in PREFERRED_MINORS {
        assert!(
            SUPPORTED_MINORS.contains(&minor),
            "{minor} is a stable row, so it is also declared"
        );
    }
    let nightly_only: Vec<u32> = python
        .iter()
        .filter(|row| !row.in_channel("stable"))
        .map(|row| minor_of(&row.version))
        .collect();
    for minor in nightly_only {
        assert!(
            !PREFERRED_MINORS.contains(&minor),
            "a nightly-only minor is never discovered ahead of a stable one"
        );
        assert!(
            SUPPORTED_MINORS.contains(&minor),
            "the runtime still accepts a nightly-only minor: {minor}"
        );
    }
}

#[test]
fn the_py_minor_constants_are_the_rows() {
    // One generated constant per declared row. A withdrawn row removes its line
    // here together with the constant (see `MB.67`); a wrong value on either
    // side turns this red. `3.16` is here even though only the nightly channel
    // packages it: the runtime table is every row (`MB.75`).
    let published = [
        ("3.13", PY_MINOR_313),
        ("3.14", PY_MINOR_314),
        ("3.15", PY_MINOR_315),
        ("3.16", PY_MINOR_316),
    ];
    let python = rows("python");
    assert_eq!(
        published.len(),
        python.len(),
        "one constant per declared row"
    );
    for (version, value) in published {
        assert!(
            python.iter().any(|row| row.version == version),
            "{version} is a declared row"
        );
        let (major, number) = version.split_once('.').expect("a major.minor row");
        let major: u32 = major.parse().expect("a numeric major");
        let number: u32 = number.parse().expect("a numeric minor");
        assert_eq!(
            value,
            encode_py_minor(major, number),
            "PY_MINOR_{major}{number} is the row's encoding"
        );
    }
}

#[test]
fn the_shim_name_uses_the_declared_slug() {
    for row in rows("python") {
        let name = shim_file(minor_of(&row.version));
        assert!(
            name.starts_with(&format!("libblastit_{}-", row.slug())),
            "the shim infix is the TSV slug: {name}"
        );
    }
}

#[test]
fn the_supported_sentence_names_the_declared_minors() {
    assert_eq!(
        supported_minors_sentence(),
        declared_sentence("CPython", "python")
    );
}
