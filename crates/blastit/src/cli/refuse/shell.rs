//! The refusal of a `completions` line with no shell, or with one that is not a shell
//! it writes a script for (`cli-ux.md` §4.4).
//!
//! A child of [`super`]: the words are clap's value list of [`ShellArg`], and the fix
//! is a command that works, `blastit completions bash`, or the same command with the
//! nearest shell when one is close.

use blastit_term::blocks::Refusal;
use clap::ValueEnum;

use super::{closest, plain};
use crate::cli::args::ShellArg;

/// The fix when no shell is named or the name is not close to one: a command that works.
const FIX: &str = "blastit completions bash";

/// The shells, as clap lists them.
fn words() -> Vec<String> {
    ShellArg::value_variants()
        .iter()
        .filter_map(ValueEnum::to_possible_value)
        .map(|possible| possible.get_name().to_string())
        .collect()
}

/// `blastit completions` with no shell.
pub(in crate::cli) fn missing() -> Refusal {
    let what = format!("`blastit completions` wants one of {}", words().join(", "));
    plain(&what, None, Some(FIX))
}

/// A shell word that is not one of the three. The fix names the nearest shell, when one
/// is near, and the fix of [`missing`] otherwise.
pub(super) fn value(value: &str) -> Refusal {
    let list = words().join(", ");
    let what = if value.is_empty() {
        format!("`blastit completions` wants one of {list}")
    } else {
        format!("`blastit completions` wants one of {list}, not `{value}`")
    };
    let fix = closest(value, words()).map_or_else(
        || FIX.to_string(),
        |shell| format!("blastit completions {shell}"),
    );
    plain(&what, None, Some(&fix))
}
