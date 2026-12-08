//! The compile-only check of a saved PHP entry (#643, `docs/frameworks/php`).
//!
//! A save of a PHP entry is checked before its views reload: a contained child loads
//! the pinned pair (the descriptors the workers load), compiles the entry the way a
//! request would and never runs it, then exits. Only the entry is compiled, not what
//! it includes, and nothing in the file runs: a top-level write, a `require` or a
//! `throw` cannot happen, which is what lets a save be checked without the app.
//!
//! The answer is advisory. A file that does not compile is one `manifest.warning`,
//! and the reload goes on: PHP answers a request with the compile error (`500`) until
//! a save that compiles, so the supervisor never refuses a PHP save. Any other end of
//! the child (a crash, a failed load, the limit the supervisor ends it at) is
//! inconclusive and says nothing.
//!
//! The child is contained as the boot probe is ([`crate::probe`]): its own process
//! group (the supervisor ends it with `end_probe`), `PDEATHSIG`, the route's limits,
//! its identity, and the `EmbeddedView` filter. The compile is the boot probe's own
//! (`blastit_php_compile_check`, `crate::contained`), on the saved file's path. Its exit says
//! what it found: `0` compiles; [`REFUSED`] with one `blastit-lint` line on stderr, refused.

use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;

use blastit_php_sapi::EntryCheck;
use blastit_sys::child::{ChildIo, ChildPlan, child_exit};
use blastit_sys::{ExitStatus, Fork, Pid, Rlimits, SignalMask};
use blastit_view::spawn::{ForkProtocol, Forker};
use rustix::io::Errno;

use crate::contained::{LoadFailure, compile_entry, run_contained};
use crate::pinning::PhpBinding;
use crate::probe::join_group;

/// The child's exit status when the entry does not compile: its one line is on stderr.
pub const REFUSED: i32 = 3;

/// What the refused child prefixes its one line with: `blastit-lint <line> <message>`.
const LINT_PREFIX: &str = "blastit-lint ";

/// The most of the child's stderr kept: its line is the last one it writes.
const STDERR_CAP: usize = 4096;

/// The most of PHP's message a refusal quotes, in characters.
const MESSAGE_MAX: usize = 400;

/// What a check that ended said about the entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LintVerdict {
    /// The entry compiles.
    Compiles,
    /// The entry does not compile: the sentence the supervisor warns with.
    Refused(String),
    /// The check did not answer: the child crashed, could not load the pair, or ended
    /// some other way. It says nothing about the entry.
    Inconclusive,
}

/// A compile check running in its child, polled from the supervisor's loop.
pub struct LintWatch {
    pid: Pid,
    stderr: OwnedFd,
    captured: Vec<u8>,
    declared: String,
}

impl LintWatch {
    /// The child's pid. The supervisor ends the child's group with `end_probe` and reaps
    /// it, on this pid.
    #[must_use]
    pub fn pid(&self) -> Pid {
        self.pid
    }

    /// Reads what the child has written. `exited` is the status the supervisor reaped,
    /// once it has one: until then there is no verdict (`None`).
    pub fn poll(&mut self, exited: Option<ExitStatus>) -> Option<LintVerdict> {
        read_tail(&self.stderr, &mut self.captured);
        exited.map(|status| judge(status, &self.captured, &self.declared))
    }
}

/// Forks the compile check of `binding`'s entry. `declared` is the entry as the
/// manifest writes it, which the sentence names.
///
/// # Errors
///
/// The reason the child could not be started: its pipe, or the fork.
pub fn spawn(
    binding: &PhpBinding,
    limits: Rlimits,
    mask: SignalMask,
    forker: Forker<'_>,
    protocol: ForkProtocol,
) -> Result<LintWatch, String> {
    let (stderr, stderr_write) =
        blastit_sys::pipe().map_err(|err| format!("the entry check's pipe: {err}"))?;
    rustix::fs::fcntl_setfl(&stderr, rustix::fs::OFlags::NONBLOCK)
        .map_err(|err| format!("the entry check's pipe: {err}"))?;
    let child = ChildIo {
        stdout: None,
        stderr: Some(stderr_write),
        keep: binding.pinned_fds(),
        limits,
        working_dir: Some(binding.view_tmp.clone()),
    };
    let fork =
        forker(protocol).map_err(|err| format!("the entry check could not be forked: {err}"))?;
    match fork {
        Fork::Parent(pid) => {
            // The write end is the child's alone: a copy here would hold the read end open
            // past the child's exit.
            drop(child);
            join_group(pid);
            Ok(LintWatch {
                pid,
                stderr,
                captured: Vec::new(),
                declared: binding.declared_entry.clone(),
            })
        }
        Fork::Child => {
            // `ChildIo::prepare` closes every descriptor the child does not keep, this one
            // included; the `OwnedFd` must not drop afterwards.
            std::mem::forget(stderr);
            lint_child(binding, child, mask)
        }
    }
}

/// What the child does after the fork. Never returns.
fn lint_child(binding: &PhpBinding, child: ChildIo, mask: SignalMask) -> ! {
    let plan = ChildPlan {
        name: "entry check".to_string(),
        io: child,
        privileges: binding.privileges,
        filter: binding.filter,
        // Its own group, so the supervisor ends everything it forks with it (#516).
        pgroup: true,
        mask: Some(mask),
    };
    // The saved file by its path, not the boot's pinned inode: an editor's save replaces the
    // inode the boot pinned. The engine's messages name it as the manifest writes it.
    let declared = Path::new(&binding.declared_entry);
    let answer = run_contained(plan, binding, |loaded| {
        compile_entry(loaded, &binding.entry, declared)
    });
    match answer {
        Ok(EntryCheck::Compiles) => child_exit("", 0),
        Ok(EntryCheck::Unchecked | EntryCheck::Broken) => {
            child_exit("this PHP shim predates the compile check", 1)
        }
        Err(LoadFailure::Entry(engine)) => {
            let (line, message) = engine_parts(&engine, &binding.declared_entry);
            child_exit(&format!("{LINT_PREFIX}{line} {message}"), REFUSED)
        }
        Err(LoadFailure::Failed(message)) => child_exit(&message, 1),
    }
}

/// PHP's message and the line it names, from the engine's own words
/// (`PHP Parse error:  syntax error, … in index.php on line 3`): the `PHP ` prefix, the
/// ` in <entry>` and the ` on line N` are dropped from the message, which the sentence puts
/// back as its own ` on line N`. A message that names no line keeps its words, with line `0`.
fn engine_parts(engine: &str, declared: &str) -> (i64, String) {
    let text = one_line(engine);
    let text = text.strip_prefix("PHP ").unwrap_or(&text);
    let Some((head, tail)) = text.rsplit_once(" on line ") else {
        return (0, text.to_owned());
    };
    let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
    let Ok(line) = digits.parse::<i64>() else {
        return (0, text.to_owned());
    };
    let head = head
        .strip_suffix(&format!(" in {declared}"))
        .unwrap_or(head);
    (line, head.to_owned())
}

/// The verdict a child that ended with `status` and wrote `captured` gives.
fn judge(status: ExitStatus, captured: &[u8], declared: &str) -> LintVerdict {
    match status {
        ExitStatus::Code(0) => LintVerdict::Compiles,
        ExitStatus::Code(REFUSED) => match last_refusal(captured) {
            Some((line, message)) => LintVerdict::Refused(sentence(declared, line, &message)),
            None => LintVerdict::Inconclusive,
        },
        _ => LintVerdict::Inconclusive,
    }
}

/// The refusal sentence: the file, PHP's message and the line it names. One line, and no file
/// contents. What a request answers meanwhile is the supervisor's to say (`REFUSAL_ENDING`).
fn sentence(declared: &str, line: i64, message: &str) -> String {
    let at = if line > 0 {
        format!(" on line {line}")
    } else {
        String::new()
    };
    format!(
        "PHP entry \"{declared}\" does not compile: {}{at}",
        clip(message)
    )
}

/// The last [`LINT_PREFIX`] line of `captured`: the line the child named and PHP's message.
fn last_refusal(captured: &[u8]) -> Option<(i64, String)> {
    String::from_utf8_lossy(captured)
        .lines()
        .rev()
        .find_map(|line| {
            let rest = line.strip_prefix(LINT_PREFIX)?;
            let (number, message) = rest.split_once(' ').unwrap_or((rest, ""));
            Some((number.parse::<i64>().ok()?, message.to_owned()))
        })
}

/// `text` with its whitespace collapsed to single spaces: PHP can print more than one
/// line, and a refusal is one line.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text` clipped to [`MESSAGE_MAX`] characters, with an ellipsis when it was cut.
fn clip(text: &str) -> String {
    let text = one_line(text);
    match text.char_indices().nth(MESSAGE_MAX) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

/// Reads what the child has written so far, keeping the last [`STDERR_CAP`] bytes.
fn read_tail(stderr: &OwnedFd, captured: &mut Vec<u8>) {
    let mut buffer = [0_u8; 1024];
    loop {
        match rustix::io::read(stderr.as_fd(), &mut buffer) {
            Ok(0) | Err(Errno::AGAIN) => return,
            Ok(read) => {
                captured.extend_from_slice(&buffer[..read]);
                let excess = captured.len().saturating_sub(STDERR_CAP);
                captured.drain(..excess);
            }
            Err(Errno::INTR) => {}
            Err(_) => return,
        }
    }
}
