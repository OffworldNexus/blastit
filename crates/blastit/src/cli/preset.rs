//! Preset names on the command line (E1, `A-11`): what `--preset` and
//! `BLASTIT_PRESET` answer when the name is not one this build knows.
//!
//! The registry is [`crate::config`]'s. This module owns only the refusal's words,
//! so the flag, the variable and the boot agree on the list of presets.

use blastit_term::blocks::Refusal;

use super::refuse::plain;
use crate::config::{Preset, preset_names};

/// The `fix:` of every preset refusal: the help names the presets.
const HELP: &str = "blastit --help";

/// The clap value parser of `--preset`: the trimmed name, if this build knows it.
///
/// # Errors
///
/// A sentence; the refusal itself is built by [`flag_refusal`] from the value.
pub(super) fn value(input: &str) -> Result<String, String> {
    let name = input.trim();
    if name.is_empty() {
        return Err("`--preset` wants a preset name".to_string());
    }
    if Preset::find(name).is_none() {
        return Err(format!("there is no preset `{name}`"));
    }
    Ok(name.to_string())
}

/// The refusal for a `--preset` value that clap rejected.
pub(super) fn flag_refusal(input: &str) -> Refusal {
    let name = input.trim();
    if name.is_empty() {
        return plain("`--preset` wants a preset name", None, Some(HELP));
    }
    unknown(name, None)
}

/// The refusal for a preset name that is not known: the flag's form when `source`
/// is `None`, and the variable's form (`BLASTIT_PRESET: …`) otherwise.
pub(super) fn unknown(name: &str, source: Option<&str>) -> Refusal {
    let what = match source {
        Some(variable) => format!("{variable}: there is no preset `{name}`"),
        None => format!("there is no preset `{name}`"),
    };
    let why = format!("the presets are {}", names_list());
    plain(&what, Some(&why), Some(HELP))
}

/// The presets, as a sentence: `a and b`, or `a, b and c`.
fn names_list() -> String {
    let names = preset_names();
    match names.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_string(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}
