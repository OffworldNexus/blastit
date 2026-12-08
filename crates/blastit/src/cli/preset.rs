//! Preset names on the command line (E1, `A-11`): what `--preset` and
//! `BLASTIT_PRESET` answer when the name is not one this build knows.
//!
//! The registry is [`crate::config`]'s. This module owns only the refusal's words,
//! so the flag, the variable and the boot agree on the list of presets.

use std::ffi::OsStr;

use blastit_term::blocks::Refusal;
use clap::builder::{PossibleValue, TypedValueParser};
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{Arg, Command, Error};

use super::refuse::plain;
use crate::config::{Preset, preset_names};

/// The `fix:` of every preset refusal: the help names the presets.
const HELP: &str = "blastit --help";

/// The clap value parser of `--preset`. The presets of this build are its possible
/// values, so clap suggests and completes them. A value is checked by [`value`], and a
/// refused one is a clap error that carries its value, for [`flag_refusal`].
#[derive(Debug, Clone, Copy)]
pub(super) struct PresetParser;

impl TypedValueParser for PresetParser {
    type Value = String;

    fn parse_ref(
        &self,
        command: &Command,
        _arg: Option<&Arg>,
        raw: &OsStr,
    ) -> Result<String, Error> {
        // A value that is not UTF-8 is clap's own invalid-UTF-8 error, as for any other
        // argument: the refusal is `refuse::refusal`'s, not a preset refusal.
        let Some(text) = raw.to_str() else {
            return Err(Error::new(ErrorKind::InvalidUtf8).with_cmd(command));
        };
        value(text).map_err(|_| invalid(text))
    }

    fn possible_values(&self) -> Option<Box<dyn Iterator<Item = PossibleValue> + '_>> {
        Some(Box::new(preset_names().into_iter().map(PossibleValue::new)))
    }
}

/// The clap error of a `--preset` value that is not accepted: the flag and the value,
/// as clap's own value errors name them.
fn invalid(input: &str) -> Error {
    let mut error = Error::new(ErrorKind::InvalidValue);
    error.insert(
        ContextKind::InvalidArg,
        ContextValue::String("--preset <NAME>".to_string()),
    );
    error.insert(
        ContextKind::InvalidValue,
        ContextValue::String(input.to_string()),
    );
    error
}

/// The trimmed name, if this build knows it: the check behind [`PresetParser`].
///
/// # Errors
///
/// A sentence; the refusal itself is built by [`flag_refusal`] from the value.
fn value(input: &str) -> Result<String, String> {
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
