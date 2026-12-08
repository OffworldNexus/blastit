//! The answers a `blastit dev` boot gives while its app cannot start (#675, #679): the one
//! `500` page every request for a view gets (`dev_error.rs` in the scheduler), and the plain
//! `500` a dev server bound beyond loopback gives with no detail. Shared by the Python, Node
//! and PHP first-boot suites; each suite owns its own boot and its fix save.

#![allow(dead_code)] // each suite uses its own subset

use crate::views::Response;

/// The last line of every refusal page: what the developer does next (`dev_error.rs`).
pub const SAVE_A_FIX: &str = "save a fix to serve the app";

/// The body of the `500` a dev server bound beyond loopback answers (`dev_error.rs`).
pub const PLAIN_500: &str = "internal server error\n";

/// A plain-text refusal page: a `500`, `text/plain`, naming each of `names`, ending with the
/// line that says what to do next.
pub fn assert_page(reply: &Response, names: &[&str]) {
    assert_eq!(
        reply.status, 500,
        "the refusal page is a 500:\n{}",
        reply.head
    );
    assert_eq!(
        reply.header("content-type"),
        Some("text/plain; charset=utf-8"),
        "the plain page is text: {:?}",
        reply.head
    );
    for name in names {
        assert!(
            reply.body.contains(name),
            "the page names `{name}`:\n{}",
            reply.body
        );
    }
    assert!(
        reply.body.contains(SAVE_A_FIX),
        "the page says what to do:\n{}",
        reply.body
    );
}

/// The HTML form of the refusal page, for a client that asks for `text/html`: a `500` that is
/// HTML, with the sentence in a `<pre>`, and it names `name`.
pub fn assert_html_page(reply: &Response, name: &str) {
    assert_eq!(reply.status, 500, "the HTML page is a 500:\n{}", reply.head);
    assert!(
        reply
            .header("content-type")
            .is_some_and(|value| value.starts_with("text/html")),
        "an HTML request gets the HTML page: {:?}",
        reply.head
    );
    assert!(
        reply.body.contains("<pre>")
            && reply.body.contains(name)
            && reply.body.contains(SAVE_A_FIX),
        "the HTML page carries the sentence (`{name}`):\n{}",
        reply.body
    );
}

/// A dev server bound beyond loopback: a plain `500` that carries no detail at all, so no file
/// path and no error text leave the machine (#643).
pub fn assert_no_detail(reply: &Response) {
    assert_eq!(
        reply.status, 500,
        "the exposed page is a 500:\n{}",
        reply.head
    );
    assert_eq!(
        reply.header("content-type"),
        Some("text/plain; charset=utf-8"),
        "the exposed answer is text: {:?}",
        reply.head
    );
    assert_eq!(
        reply.body, PLAIN_500,
        "a dev server bound beyond loopback shows no detail"
    );
}
