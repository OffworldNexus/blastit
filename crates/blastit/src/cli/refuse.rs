//! Turns a rejected command line into the one refusal a person reads (`cli-ux.md`
//! §4.4, R2).
//!
//! clap's own text and exit codes are never printed. A refusal names the token
//! that was wrong. Its `fix:` is the command the person typed with that one token
//! replaced, or the help of the command when nothing close is safe to offer. A
//! suggestion is never a flag the line already has, and never a flag that takes a
//! value when the line gives it none. The hint table keeps the sentences that cross
//! commands. The internal grammar gets no suggestion at all.

use std::ffi::OsString;

use blastit_term::blocks::Refusal;
use clap::Command;
use clap::error::{ContextKind, ContextValue, Error, ErrorKind};

use super::preset;
use crate::config::MANIFEST_ENV;

mod colour;
pub(super) mod shell;

/// The one refusal constructor of the command line, from `blastit_term`.
pub(super) use blastit_term::blocks::plain;

/// The least Jaro-Winkler similarity a suggestion needs, `0.0..=1.0`.
const SIMILAR: f64 = 0.8;

/// The grammar that refused the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grammar {
    /// The public grammar: a suggestion and a fix are offered.
    Public,
    /// The internal grammar: a refusal only, never a suggestion.
    Internal,
}

/// The refusal for one clap error on `argv` (the arguments, without the program name).
pub fn refusal(error: &Error, argv: &[OsString], root: &Command, grammar: Grammar) -> Refusal {
    match error.kind() {
        ErrorKind::UnknownArgument => unknown_argument(error, argv, root, grammar),
        ErrorKind::InvalidSubcommand => unknown_command(error, argv, root, grammar),
        ErrorKind::InvalidValue | ErrorKind::ValueValidation => {
            bad_value(error, argv, root, grammar)
        }
        ErrorKind::InvalidUtf8 => {
            let fix = help_fix(None, grammar);
            plain("an argument is not valid UTF-8", None, fix.as_deref())
        }
        // A flag given twice is named as such; anything else clap cannot map is the
        // fallback, which still names the command.
        _ => match repeated_flag(argv).filter(|_| grammar == Grammar::Public) {
            Some(flag) => repeated(&flag, argv, root),
            None => {
                let command = command_on(argv, root);
                let fix = help_fix(command.as_deref(), grammar);
                let what = format!(
                    "{} does not accept this command line",
                    scope(command.as_deref())
                );
                plain(&what, None, fix.as_deref())
            }
        },
    }
}

/// The refusal for a flag the line gives twice, when it does: `None` otherwise.
pub(super) fn repeated_refusal(argv: &[OsString], root: &Command) -> Option<Refusal> {
    repeated_flag(argv).map(|flag| repeated(&flag, argv, root))
}

/// An unknown flag, or a word where the command takes none.
fn unknown_argument(error: &Error, argv: &[OsString], root: &Command, grammar: Grammar) -> Refusal {
    let token = text_of(error, ContextKind::InvalidArg).unwrap_or_default();
    let key = key_of(&token).to_string();
    let command = command_on(argv, root);
    if grammar == Grammar::Public
        && let Some(hint) = hint(&key, &token, argv, command.as_deref())
    {
        return hint;
    }
    let shown = scope(command.as_deref());
    if !token.starts_with('-') {
        let what = format!("{shown} takes nothing after `{token}`");
        let fix = help_fix(command.as_deref(), grammar);
        return plain(&what, None, fix.as_deref());
    }
    let what = format!("{shown} has no flag `{token}`");
    let context = context(argv, root);
    let suggestion = match grammar {
        Grammar::Public => text_of(error, ContextKind::SuggestedArg)
            .filter(|candidate| suggestible(candidate, &token, argv, context))
            .or_else(|| {
                let candidates = flags(context)
                    .into_iter()
                    .filter(|candidate| suggestible(candidate, &token, argv, context))
                    .collect();
                closest(&key, candidates)
            }),
        Grammar::Internal => None,
    };
    let fix = suggestion
        .and_then(|suggested| {
            fixed_line(
                argv,
                |word| word.starts_with('-') && key_of(word) == key,
                |word| format!("{suggested}{}", word.get(key.len()..).unwrap_or("")),
            )
        })
        .or_else(|| help_fix(command.as_deref(), grammar));
    plain(&what, None, fix.as_deref())
}

/// A word that is not a command of this grammar.
fn unknown_command(error: &Error, argv: &[OsString], root: &Command, grammar: Grammar) -> Refusal {
    let word = text_of(error, ContextKind::InvalidSubcommand).unwrap_or_default();
    let suggestion = text_of(error, ContextKind::SuggestedSubcommand)
        .or_else(|| closest(&word, command_names(root)));
    let fix = suggestion
        .and_then(|suggested| fixed_line(argv, |typed| typed == word, |_| suggested.clone()))
        .or_else(|| help_fix(None, grammar));
    plain(
        &format!("blastit has no command `{word}`"),
        None,
        fix.as_deref(),
    )
}

/// A flag whose value is missing or not what the flag takes.
fn bad_value(error: &Error, argv: &[OsString], root: &Command, grammar: Grammar) -> Refusal {
    // clap names the argument with its placeholder, as in `--port <N>`.
    let argument = text_of(error, ContextKind::InvalidArg).unwrap_or_default();
    let flag = argument.split_whitespace().next().unwrap_or_default();
    let value = text_of(error, ContextKind::InvalidValue).unwrap_or_default();
    let command = command_on(argv, root);
    if grammar == Grammar::Public && flag == "--preset" {
        return preset::flag_refusal(&value);
    }
    if grammar == Grammar::Public && flag == "--color" {
        return colour::value(&value, argv, command.as_deref());
    }
    // The shell is a positional word, so clap names the placeholder, not a flag.
    if grammar == Grammar::Public && command.as_deref() == Some("completions") {
        return shell::value(&value);
    }
    let what = if value.is_empty() {
        format!("`{flag}` wants a value")
    } else {
        source_message(error).unwrap_or_else(|| format!("`{flag}` does not take `{value}`"))
    };
    let fix = help_fix(command.as_deref(), grammar);
    plain(&what, None, fix.as_deref())
}

/// A refusal for a flag the line gives a second time, with the command's help.
fn repeated(flag: &str, argv: &[OsString], root: &Command) -> Refusal {
    let command = command_on(argv, root);
    let fix = help_fix(command.as_deref(), Grammar::Public);
    plain(&format!("`{flag}` is given twice"), None, fix.as_deref())
}

/// The flag the line gives a second time, spelled as its second occurrence is.
/// `-h` and `--help` are one flag, as are `-V` and `--version`, `-q` and `--quiet`,
/// and `-v` and `--verbose`.
fn repeated_flag(argv: &[OsString]) -> Option<String> {
    let mut seen: Vec<&str> = Vec::new();
    for word in argv.iter().take_while(|word| word.to_str() != Some("--")) {
        let Some(text) = word.to_str() else { continue };
        if !text.starts_with('-') || text.len() < 2 {
            continue;
        }
        if let Some(flag) = repeated_in_cluster(text) {
            return Some(flag);
        }
        let key = key_of(text);
        let canonical = match key {
            "-h" => "--help",
            "-V" => "--version",
            "-q" => "--quiet",
            "-v" => "--verbose",
            other => other,
        };
        if seen.contains(&canonical) {
            return Some(key.to_string());
        }
        seen.push(canonical);
    }
    None
}

/// The flag a short cluster repeats, when it does: `-vv` repeats `-v`. A cluster of
/// different letters (`-qv`) repeats nothing, and a long flag is never a cluster.
fn repeated_in_cluster(word: &str) -> Option<String> {
    let letters = cluster_letters(word)?;
    let first = letters.chars().next()?;
    let repeats = letters.chars().count() > 1 && letters.chars().all(|letter| letter == first);
    repeats.then(|| format!("-{first}"))
}

/// The sentences that cross commands: the production `--port`, the dev-only
/// `--port` on another command, `--manifest` and `--preset` on a subcommand, and
/// a second word for `fmt`.
fn hint(key: &str, token: &str, argv: &[OsString], command: Option<&str>) -> Option<Refusal> {
    match (key, command) {
        ("--port" | "-p", None) => {
            let fix = port_line(key, argv);
            Some(plain(
                &format!("production blastit has no flag `{key}`; it reads the PORT setting"),
                None,
                Some(&fix),
            ))
        }
        ("--port" | "-p", Some(name)) if name != "dev" => {
            let what = format!("`--port` is a `blastit dev` flag, not a `blastit {name}` flag");
            let fix = dev_line(name, key, argv);
            Some(plain(&what, None, Some(&fix)))
        }
        ("--manifest", _) => {
            let what = format!(
                "`--manifest` is not accepted: put `Blastfile` in the working directory, or set {MANIFEST_ENV}"
            );
            let fix = help_fix(command, Grammar::Public);
            Some(plain(&what, None, fix.as_deref()))
        }
        ("--preset", Some(name)) => {
            let what = format!(
                "`--preset` is only for `blastit` (production); `blastit {name}` ignores BLASTIT_PRESET"
            );
            Some(plain(&what, None, Some("blastit --help")))
        }
        // `blastit fmt` formats one file, so a second word is named as the mistake.
        (_, Some("fmt")) if !token.starts_with('-') => {
            let what = format!("`{token}` is a second path: `blastit fmt` formats one file");
            Some(plain(&what, None, Some("blastit fmt --help")))
        }
        _ => None,
    }
}

/// The `PORT=` fix for a production `--port`: the port the line gives (or `8080`
/// when it gives none), and every other word of the line kept as typed.
fn port_line(key: &str, argv: &[OsString]) -> String {
    let Some(index) = argv.iter().position(|word| {
        word.to_str()
            .is_some_and(|text| text.starts_with('-') && key_of(text) == key)
    }) else {
        return "PORT=8080 blastit".to_string();
    };
    let inline = argv[index].to_str().and_then(|text| text.split_once('='));
    let (port, consumed) = match inline {
        Some((_, value)) => (value.to_string(), 1),
        None => match argv.get(index + 1).and_then(|word| word.to_str()) {
            Some(next) if !next.starts_with('-') => (next.to_string(), 2),
            _ => (String::new(), 1),
        },
    };
    let port = if port.is_empty() {
        "8080".to_string()
    } else {
        port
    };
    let mut words = vec![format!("PORT={}", quote(&port)), "blastit".to_string()];
    for (position, word) in argv.iter().enumerate() {
        if (index..index + consumed).contains(&position) {
            continue;
        }
        words.push(quote(&word.to_string_lossy()));
    }
    words.join(" ")
}

/// The fix for a dev-only `--port` on another command: the typed line with the
/// command word replaced by `dev`, and `-p` spelt `--port`.
fn dev_line(name: &str, key: &str, argv: &[OsString]) -> String {
    let mut words = vec!["blastit".to_string()];
    let mut command_done = false;
    for word in argv {
        let text = word.to_string_lossy().into_owned();
        if !command_done && text == name {
            words.push("dev".to_string());
            command_done = true;
        } else if text.starts_with('-') && key_of(&text) == key {
            words.push(format!("--port{}", text.get(key.len()..).unwrap_or("")));
        } else {
            words.push(text);
        }
    }
    words
        .iter()
        .map(|word| quote(word))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether `candidate` may be suggested for `token`: the line does not already give
/// it, and it takes a value only when `token` gives one.
fn suggestible(candidate: &str, token: &str, argv: &[OsString], context: &Command) -> bool {
    if on_line(argv).iter().any(|key| key == candidate) {
        return false;
    }
    let long = candidate.trim_start_matches('-');
    let takes_value = context
        .get_arguments()
        .any(|argument| argument.get_long() == Some(long) && argument.get_action().takes_values());
    !takes_value || given_value(token, argv)
}

/// The flag keys the line gives, before any `--`.
fn on_line(argv: &[OsString]) -> Vec<String> {
    argv.iter()
        .take_while(|word| word.to_str() != Some("--"))
        .filter_map(|word| word.to_str())
        .filter(|text| text.starts_with('-') && text.len() > 1)
        .map(|text| key_of(text).to_string())
        .collect()
}

/// Whether the word `token` is given a value on the line: `=value`, or a word after
/// it that is not a flag.
fn given_value(token: &str, argv: &[OsString]) -> bool {
    if token.contains('=') {
        return true;
    }
    argv.iter()
        .position(|word| word.to_str() == Some(token))
        .and_then(|index| argv.get(index + 1))
        .and_then(|word| word.to_str())
        .is_some_and(|next| !next.starts_with('-'))
}

/// The command a line names: the first word that is a subcommand of `root`, as typed.
fn command_on(argv: &[OsString], root: &Command) -> Option<String> {
    argv.iter()
        .filter_map(|word| word.to_str())
        .filter(|word| !word.starts_with('-'))
        .find(|word| root.find_subcommand(word).is_some())
        .map(str::to_string)
}

/// The subcommand a line names, or the root when it names none.
fn context<'a>(argv: &[OsString], root: &'a Command) -> &'a Command {
    command_on(argv, root)
        .and_then(|name| root.find_subcommand(name))
        .unwrap_or(root)
}

/// The words a refusal calls the command: `blastit` or `blastit dev`.
fn scope(command: Option<&str>) -> String {
    command.map_or_else(|| "blastit".to_string(), |name| format!("blastit {name}"))
}

/// The refusal for a `help` word that names no command: the help of the nearest command
/// when one is similar enough, and the top-level help otherwise.
pub(super) fn unknown_topic(word: &str, root: &Command) -> Refusal {
    let fix = closest(word, command_names(root)).map_or_else(
        || "blastit --help".to_string(),
        |name| format!("blastit help {name}"),
    );
    plain(
        &format!("blastit has no command `{word}`"),
        None,
        Some(&fix),
    )
}

/// The `fix:` that names the help of the command. `help` has no help of its own,
/// so a line that is about `help` gets the top-level help. The internal grammar has
/// none.
fn help_fix(command: Option<&str>, grammar: Grammar) -> Option<String> {
    match grammar {
        Grammar::Public => Some(match command {
            Some(name) if name != "help" => format!("blastit {name} --help"),
            _ => "blastit --help".to_string(),
        }),
        Grammar::Internal => None,
    }
}

/// The part of a flag's word before any `=`.
fn key_of(word: &str) -> &str {
    word.split_once('=').map_or(word, |(key, _)| key)
}

/// The text of one context value, whichever shape clap stored it in.
fn text_of(error: &Error, kind: ContextKind) -> Option<String> {
    match error.get(kind)? {
        ContextValue::String(value) => Some(value.clone()),
        ContextValue::Strings(values) => values.first().cloned(),
        ContextValue::StyledStr(value) => Some(value.to_string()),
        ContextValue::StyledStrs(values) => values.first().map(ToString::to_string),
        _ => None,
    }
}

/// The message of the value parser that rejected a value, when there is one.
fn source_message(error: &Error) -> Option<String> {
    std::error::Error::source(error).map(ToString::to_string)
}

/// The long flags of a command, as `--name`, visible ones only.
fn flags(command: &Command) -> Vec<String> {
    command
        .get_arguments()
        .filter(|argument| !argument.is_hide_set())
        .filter_map(|argument| argument.get_long())
        .map(|long| format!("--{long}"))
        .collect()
}

/// The names and visible aliases of the subcommands of `root`.
fn command_names(root: &Command) -> Vec<String> {
    root.get_subcommands()
        .filter(|command| !command.is_hide_set())
        .flat_map(|command| {
            let mut names = vec![command.get_name().to_string()];
            names.extend(command.get_visible_aliases().map(str::to_string));
            names
        })
        .collect()
}

/// The candidate closest to `wanted`, when it is similar enough. Dashes are ignored.
fn closest(wanted: &str, candidates: Vec<String>) -> Option<String> {
    let wanted = wanted.trim_start_matches('-');
    candidates
        .into_iter()
        .map(|candidate| {
            let score = strsim::jaro_winkler(wanted, candidate.trim_start_matches('-'));
            (score, candidate)
        })
        .filter(|(score, _)| *score >= SIMILAR)
        .max_by(|left, right| left.0.total_cmp(&right.0))
        .map(|(_, candidate)| candidate)
}

/// `argv` as a command line with one boolean flag taken out: the long spelling `long`,
/// and the letter `short` wherever it stands in a short cluster. A cluster keeps its other
/// letters (`-qv` without `q` is `-v`), and a word left with none is dropped. `None` when
/// the line has none of the flag, so the fix can say so.
pub(super) fn without_flag(argv: &[OsString], long: &str, short: char) -> Option<String> {
    let mut found = false;
    let mut words = vec!["blastit".to_string()];
    for word in argv {
        let text = word.to_string_lossy();
        let kept = match cluster_letters(&text) {
            Some(letters) if letters.contains(short) => {
                found = true;
                let rest: String = letters.chars().filter(|letter| *letter != short).collect();
                (!rest.is_empty()).then(|| format!("-{rest}"))
            }
            _ if *text == *long => {
                found = true;
                None
            }
            _ => Some(text.to_string()),
        };
        if let Some(kept) = kept {
            words.push(quote(&kept));
        }
    }
    found.then(|| words.join(" "))
}

/// The letters of a short-flag cluster such as `-qv` (without the dash). `None` for
/// anything else: a long flag, a negative number such as `-11`, or a value with a
/// character that is not an ASCII letter.
fn cluster_letters(word: &str) -> Option<&str> {
    let letters = word.strip_prefix('-')?;
    (!letters.is_empty() && letters.chars().all(|letter| letter.is_ascii_alphabetic()))
        .then_some(letters)
}

/// `argv` as a command line, with the first word that `matches` rewritten. `None`
/// when no word matches.
fn fixed_line(
    argv: &[OsString],
    matches: impl Fn(&str) -> bool,
    rewrite: impl Fn(&str) -> String,
) -> Option<String> {
    let mut done = false;
    let mut words = vec!["blastit".to_string()];
    for word in argv {
        let text = word.to_string_lossy();
        let text: &str = &text;
        if !done && matches(text) {
            words.push(quote(&rewrite(text)));
            done = true;
        } else {
            words.push(quote(text));
        }
    }
    done.then(|| words.join(" "))
}

/// One word, quoted for a shell when it has anything but plain characters.
fn quote(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.,/:=@%+".contains(c));
    if plain {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}
