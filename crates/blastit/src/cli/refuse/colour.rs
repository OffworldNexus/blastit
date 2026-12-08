//! The refusal of a `--color` value that is not one of its words (`cli-ux.md` §4.4).
//!
//! A child of [`super`]: the words are clap's value list of [`ColorArg`], and the fix
//! is the typed line with the value replaced, so the helpers of `refuse` serve it as
//! they serve every other refusal.

use std::ffi::OsString;

use blastit_term::blocks::Refusal;
use clap::ValueEnum;

use super::{Grammar, closest, fixed_line, help_fix, plain};
use crate::cli::args::ColorArg;

/// A `--color` value that is not one of the words. The words are listed, and the fix is
/// the typed line with the value replaced by the nearest word (the help when none is
/// near). A `--color=VALUE` line keeps its spelling.
pub(super) fn value(value: &str, argv: &[OsString], command: Option<&str>) -> Refusal {
    let words: Vec<String> = ColorArg::value_variants()
        .iter()
        .filter_map(ValueEnum::to_possible_value)
        .map(|possible| possible.get_name().to_string())
        .collect();
    let list = words.join(", ");
    let what = if value.is_empty() {
        format!("`--color` wants one of {list}")
    } else {
        format!("`--color` wants one of {list}, not `{value}`")
    };
    let fix = closest(value, words)
        .and_then(|suggested| {
            fixed_line(
                argv,
                |word| word == value || word.strip_prefix("--color=") == Some(value),
                |word| {
                    if word.starts_with("--color=") {
                        format!("--color={suggested}")
                    } else {
                        suggested.clone()
                    }
                },
            )
        })
        .or_else(|| help_fix(command, Grammar::Public));
    plain(&what, None, fix.as_deref())
}
