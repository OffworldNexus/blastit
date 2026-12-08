//! The help pages of the public commands (`cli-ux.md` §5.2).
//!
//! These are the texts `--help`, `-h` and `help` have always printed. They are
//! plain text, written through `Out` as a `Code` block, so they carry no colour and
//! no padding of their own. S2 replaces them with generated pages, and deletes these
//! constants then.

use crate::config::{MANIFEST_ENV, preset_help};

/// The command a help page is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Topic {
    /// Production: the bare `blastit`, with the presets.
    Production,
    /// `blastit dev`.
    Dev,
    /// `blastit check`, and its alias `test`.
    Check,
    /// `blastit fmt`.
    Fmt,
    /// `blastit lsp`.
    Lsp,
    /// `blastit completions`.
    Completions,
}

impl Topic {
    /// The topic a command word names, as typed. `serve` is no command this build has.
    pub(super) fn named(word: &str) -> Option<Self> {
        match word {
            "blastit" => Some(Self::Production),
            "dev" => Some(Self::Dev),
            "check" | "test" => Some(Self::Check),
            "fmt" => Some(Self::Fmt),
            "lsp" => Some(Self::Lsp),
            "completions" => Some(Self::Completions),
            _ => None,
        }
    }

    /// The help page, without a trailing newline.
    pub(super) fn text(self) -> String {
        match self {
            Self::Production => format!(
                "usage:\n{USAGE}\n\npresets (`--preset NAME`, or `BLASTIT_PRESET=NAME`; \
                 every BLASTIT_* variable that is set wins over one):\n{}",
                preset_help()
            ),
            Self::Dev => DEV_USAGE.to_string(),
            Self::Check => CHECK_USAGE.to_string(),
            Self::Fmt => FMT_USAGE.replace("{env}", MANIFEST_ENV),
            Self::Lsp => LSP_USAGE.to_string(),
            Self::Completions => COMPLETIONS_USAGE.to_string(),
        }
    }
}

/// The commands and their arguments, under the production header.
///
/// The re-exec grammar stage 0 uses for stage 1 and `--role=dbproxy` is deliberately
/// absent: it is plumbing between two images of this program (`A-8`).
const USAGE: &str = "  blastit [--preset NAME]                    production: stage 0, the real environment\n  blastit dev     [--port N] [--host ADDR] [--learn] [--no-reload]\n                                             unprivileged single-UID simulation (no sudo)\n  blastit check   [--json] [--learn [--dry-run]] [-- ARGS...]\n                                             audit a pytest suite (alias: test)\n  blastit fmt     [--check] [PATH]           rewrite a Blastfile in the canonical layout\n  blastit lsp                                speak LSP on stdin/stdout (editors)\n  blastit completions bash|zsh|fish          print a shell completion script\n  blastit help [dev|check|fmt|lsp|completions] print one command's help\n\n  -q, --quiet     only problems and results: no banner, no `info` rows, app output included; warnings and errors still print (default: `info`)\n  -v, --verbose   add `debug` events (default level: `info`)\n  -h, --help      print this help\n  -V, --version   print the version\n\n-q and -v may stand before or after the command. They have no effect on fmt, lsp, help or completions.";

/// `blastit dev --help`.
const DEV_USAGE: &str = "\
usage: blastit dev [--port N] [--host ADDR] [--learn] [--no-reload]

  --port N      port to bind, 1..=65535 (default 8080, or PORT when set)
  --host ADDR   IP address to bind (default 127.0.0.1); a non-loopback
                address needs BLASTIT_DEV_EXPOSE=1
  --learn       observe requests and SQL and propose manifest additions
  --no-reload   turn live reload off: nothing is watched, and no
                `dev.reload.unavailable` warning is printed
  -h, --help    print this help

`blastit dev` runs the real five-role tree as the current uid: no sudo, no
capabilities, not a sandbox. Use `blastit` for production.";

/// `blastit check --help`.
const CHECK_USAGE: &str = "\
usage: blastit check [--json] [--learn [--dry-run]] [-- ARGS...]
       blastit test  ...                    exact alias of `check`

  --json        write at most one JSON document to stdout; everything else,
                including pytest output, goes to stderr
  --learn       observe requests and SQL and propose manifest additions
  --dry-run     with --learn, report the proposal without writing it
  -- ARGS...    passed to `pytest -q` verbatim
  -h, --help    print this help

Exit codes: 0 clean, 1 completeness findings, 2 CLI/config error, 3 pytest
failed (including exit 5, no tests collected).";

/// `blastit fmt --help`. `{env}` is filled in from [`MANIFEST_ENV`].
const FMT_USAGE: &str = "\
usage: blastit fmt [--check] [PATH]

  --check       change nothing; name every file that is not in canonical
                layout and exit 1
  PATH          the file to format (default ./Blastfile, or {env})
  -h, --help    print this help

`blastit fmt` rewrites the file in the canonical layout: one directive per line,
four spaces per level, one blank line between sections. Comments are kept, and
without --check the rewrite is atomic and keeps the file's mode.

Exit codes: 0 clean or rewritten, 1 --check found a file that is not canonical,
2 the file could not be read, parsed or written.";

/// `blastit lsp --help`.
const LSP_USAGE: &str = "\
usage: blastit lsp

Reads LSP messages on stdin and answers on stdout, for an editor to spawn:
`blastit lsp` takes no argument and no file, reads no `BLASTIT_*` variable,
opens no path and holds no privilege. Diagnostics, formatting and hover go to
the editor, not to a terminal, so there is nothing else to print.

  -h, --help    print this help

Exit codes: 0 after the client said `shutdown`, 1 if it disappeared without
one, 2 a command-line error.";

/// `blastit completions --help`. The script is written to stdout, with no colour.
const COMPLETIONS_USAGE: &str = "\
usage: blastit completions bash|zsh|fish

  bash|zsh|fish   the shell the script is for, written to stdout
  -h, --help      print this help

Load the script in the shell you use:
  source <(blastit completions bash)     bash: put it in ~/.bashrc
  blastit completions fish | source      fish: put it in config.fish
  mkdir -p ~/.zfunc && blastit completions zsh > ~/.zfunc/_blastit
                                         zsh: add `fpath=(~/.zfunc $fpath)`
                                         before `compinit` in ~/.zshrc

Exit codes: 0 printed, 2 a missing or unknown shell.";
