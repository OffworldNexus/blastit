//! The only SGR escape codes in the workspace (ADR-0020, `cli-ux.md` §5.4). This module
//! is private: nothing outside `blastit-term` can write a colour.

use crate::text::Role;

/// Resets every attribute set by [`paint`].
const RESET: &str = "\x1b[0m";

/// The sequence that starts a role, or `None` for the default colour. The palette is
/// 16-colour only: bold red, bold yellow, green, faint, cyan, cyan underlined, bold.
fn open(role: Role) -> Option<&'static str> {
    match role {
        Role::Error => Some("\x1b[1;31m"),
        Role::Warning => Some("\x1b[1;33m"),
        Role::Success => Some("\x1b[32m"),
        Role::Dim => Some("\x1b[2m"),
        Role::Link => Some("\x1b[36;4m"),
        Role::Command => Some("\x1b[36m"),
        Role::Path | Role::Value | Role::Heading => Some("\x1b[1m"),
        Role::Info => None,
    }
}

/// Appends `text` in `role`, wrapped in its sequences when `colour` is on and plain
/// otherwise.
pub(crate) fn paint(out: &mut String, role: Role, colour: bool, text: &str) {
    match (colour, open(role)) {
        (true, Some(code)) => {
            out.push_str(code);
            out.push_str(text);
            out.push_str(RESET);
        }
        _ => out.push_str(text),
    }
}
