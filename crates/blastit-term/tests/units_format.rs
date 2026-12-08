//! Count, Elapsed and ShownPath (`cli-ux.md` §5.3).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use blastit_term::units::{Count, Elapsed, ShownPath};

#[test]
fn a_count_uses_one_plural_rule() {
    assert_eq!(Count::noun(0, "request").to_string(), "0 requests");
    assert_eq!(Count::noun(1, "request").to_string(), "1 request");
    assert_eq!(Count::noun(2, "request").to_string(), "2 requests");
    assert_eq!(
        Count::irregular(1, "child", "children").to_string(),
        "1 child"
    );
    assert_eq!(
        Count::irregular(3, "child", "children").to_string(),
        "3 children"
    );
}

#[test]
fn an_elapsed_time_takes_its_unit_from_its_size() {
    assert_eq!(Elapsed(Duration::from_micros(12_300)).to_string(), "12.3ms");
    assert_eq!(Elapsed(Duration::from_micros(900)).to_string(), "0.9ms");
    assert_eq!(Elapsed(Duration::from_millis(1200)).to_string(), "1.2s");
    assert_eq!(Elapsed(Duration::from_secs(192)).to_string(), "3m12s");
    assert_eq!(Elapsed(Duration::from_secs(60)).to_string(), "1m00s");
}

#[test]
fn a_path_inside_the_working_directory_is_relative_and_one_outside_is_not() {
    let cwd = "/home/dev/app";
    assert_eq!(
        ShownPath::new("/home/dev/app/handler.mjs", cwd)
            .shown()
            .as_str(),
        "./handler.mjs"
    );
    assert_eq!(ShownPath::new("/home/dev/app", cwd).shown().as_str(), ".");
    assert_eq!(
        ShownPath::new("/etc/hosts", cwd).shown().as_str(),
        "/etc/hosts"
    );
    assert_eq!(
        ShownPath::new("handler.mjs", cwd).shown().as_str(),
        "handler.mjs"
    );
}

#[test]
fn a_path_with_a_control_character_is_escaped() {
    let shown = ShownPath::new("/home/dev/app/a\u{1b}[2J", "/home/dev/app").shown();
    assert_eq!(shown.as_str(), "./a\\u{1b}[2J");
}
