#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::io::IsTerminal;
use std::process;

use blastit_term::caps::{ColorChoice, Facts, caps};

/// The portable binary: reads its own argv and what its two streams are, and hands
/// them to [`blastit_lsp::run_binary`] — with no argument that is the session
/// `blastit lsp` runs too.
///
/// `std::env` and `std::process` are named in this file and nowhere in the
/// library, which is the text tool an editor's input reaches: the library's
/// critical suite refuses an environment or process module in it (R3).
fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let stdout = caps(&facts(std::io::stdout().is_terminal()));
    let stderr = caps(&facts(std::io::stderr().is_terminal()));
    process::exit(i32::from(blastit_lsp::run_binary(&args, stdout, stderr)));
}

/// What one stream's presentation is, from the environment and whether the stream is
/// a terminal: the same rules `blastit`'s root reads, for the one flag this binary has
/// none of (`--color`, so `Auto`). Its width is the `COLUMNS` value alone, and a page
/// is never wider than 80 columns either way.
fn facts(tty: bool) -> Facts {
    let variable = |name: &str| std::env::var(name).ok();
    let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .find_map(|name| variable(name).filter(|value| !value.is_empty()));
    Facts {
        tty,
        no_color: variable("NO_COLOR").is_some_and(|value| !value.is_empty()),
        clicolor_force: variable("CLICOLOR_FORCE")
            .is_some_and(|value| !value.is_empty() && value != "0"),
        term: variable("TERM"),
        utf8_locale: locale.is_some_and(|value| {
            let upper = value.to_ascii_uppercase();
            upper.contains("UTF-8") || upper.contains("UTF8")
        }),
        columns: variable("COLUMNS").and_then(|value| value.trim().parse().ok()),
        winsize: None,
        choice: ColorChoice::Auto,
    }
}
