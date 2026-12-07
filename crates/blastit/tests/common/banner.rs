//! The boot banner's row for a view with no method list, shared by every runtime's
//! banner leg (`TESTING_PLAN.md` §4).
//!
//! A view with no method list answers every method the front end lets through (the
//! method rule in `docs/design/blastfile-dsl.md`), so its row says `any method` on
//! every runtime: the manifest decides the methods, not the view's language.

/// The banner's row for the no-method view `hello` at `/hello/*`.
pub const ANY_METHOD_ROW: &str = "  view  hello  any method  /hello/.*";

/// Asserts that a boot's banner `text` holds [`ANY_METHOD_ROW`]. `who` names the
/// runtime in the failure, and the whole banner is printed with it.
pub fn assert_any_method_row(text: &str, who: &str) {
    assert!(
        text.lines().any(|line| line == ANY_METHOD_ROW),
        "{who}: the banner names the methods in words:\n{text}"
    );
}
