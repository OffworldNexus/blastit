//! The shell completion scripts of `blastit completions` (`cli-ux.md` §4.4, R11).
//!
//! A script is generated from [`Cli::command`], the public grammar, and from nothing
//! else. `Reexec` is a different type, so no internal flag (`--stage`, `--role`, the
//! descriptors) can reach a script. The text is built here. `main` writes it to stdout
//! as the route's `Print` value, so this module writes nothing itself.

use clap::CommandFactory;
use clap_complete::aot::generate;
use clap_complete::shells::{Bash, Fish, Zsh};

use super::args::{Cli, ShellArg};

/// The name the scripts complete: the program's own name.
const BIN_NAME: &str = "blastit";

/// The completion script of `shell`, as text, with a newline at the end.
pub(super) fn script(shell: ShellArg) -> String {
    let mut command = Cli::command();
    let mut buffer = Vec::new();
    match shell {
        ShellArg::Bash => generate(Bash, &mut command, BIN_NAME, &mut buffer),
        ShellArg::Zsh => generate(Zsh, &mut command, BIN_NAME, &mut buffer),
        ShellArg::Fish => generate(Fish, &mut command, BIN_NAME, &mut buffer),
    }
    String::from_utf8_lossy(&buffer).into_owned()
}
