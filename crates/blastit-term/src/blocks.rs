//! The blocks of `cli-ux.md` §5.5: a refusal and a warning (a head, then `what`, and
//! optionally `why:` and `fix:`), a link and a line. Each one renders to the text of
//! one stream: `render` takes that stream's [`Caps`] and returns whole lines, each
//! ending in a newline. Colour and width come only from the `Caps` given.

use crate::caps::Caps;
use crate::measure;
use crate::sgr;
use crate::text::{Line, Role, Text};
use crate::units::Elapsed;

/// The column where `why:` and `fix:` text starts: two spaces, four letters, a colon
/// and a space.
const LABEL_WIDTH: usize = 7;

/// What the developer copies to fix a problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fix {
    /// A command, pasted as it is. It is never wrapped, and it is shown in the
    /// command role.
    Command(Text),
    /// An edit, described in words. It wraps like `why`.
    Edit(Text),
}

/// A problem that stopped the command, rendered as `error:`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// What happened, in one sentence.
    pub what: Text,
    /// Why it matters, if the reader needs it.
    pub why: Option<Text>,
    /// What to do next.
    pub fix: Option<Fix>,
}

impl Refusal {
    /// The lines for `caps`.
    pub fn render(&self, caps: Caps) -> String {
        problem(
            Head::Error,
            &self.what,
            self.why.as_ref(),
            self.fix.as_ref(),
            caps,
        )
    }
}

/// A refusal with the given words: `what`, an optional `why`, and an optional fix that
/// is a command, shown as it is. Every CLI refusal is built through this one function.
pub fn plain(what: &str, why: Option<&str>, fix: Option<&str>) -> Refusal {
    Refusal {
        what: Text::new(what),
        why: why.map(Text::new),
        fix: fix.map(|command| Fix::Command(Text::verbatim(command))),
    }
}

/// A problem the command carried on past, rendered as `warning:`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    /// What the developer should know, in one sentence.
    pub what: Text,
    /// Why production would refuse this, or why it matters.
    pub why: Option<Text>,
    /// What to do about it.
    pub fix: Option<Fix>,
}

impl Warning {
    /// The lines for `caps`.
    pub fn render(&self, caps: Caps) -> String {
        problem(
            Head::Warning,
            &self.what,
            self.why.as_ref(),
            self.fix.as_ref(),
            caps,
        )
    }
}

/// A URL, shown whole in the link role. It is never wrapped or shortened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The address.
    pub url: Text,
}

impl Link {
    /// The line for `caps`.
    pub fn render(&self, caps: Caps) -> String {
        let mut out = String::new();
        sgr::paint(&mut out, Role::Link, caps.colour, self.url.as_str());
        out.push('\n');
        out
    }
}

impl Line {
    /// The line for `caps`. It is never wrapped. The edge spaces of the whole line are
    /// dropped, and the spans keep their roles.
    pub fn render(&self, caps: Caps) -> String {
        let mut parts: Vec<(Role, &str)> = self
            .spans
            .iter()
            .map(|span| (span.role, span.text.as_str()))
            .collect();
        trim_edges(&mut parts);
        let mut out = String::new();
        for (role, text) in parts {
            sgr::paint(&mut out, role, caps.colour, text);
        }
        out.push('\n');
        out
    }
}

/// A whole multi-line snippet, shown exactly as written: a help page, a Blastfile
/// fragment. Each line keeps its spaces and goes through [`Text::verbatim`], so
/// control characters are escaped; nothing is wrapped, shortened or coloured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Code {
    lines: Vec<Text>,
}

impl Code {
    /// The snippet, one line per line of `snippet`.
    pub fn new(snippet: &str) -> Self {
        Self {
            lines: snippet.lines().map(Text::verbatim).collect(),
        }
    }

    /// The lines, each ending in a newline. Width and glyphs do not apply.
    pub fn render(&self) -> String {
        let mut out = String::new();
        for line in &self.lines {
            out.push_str(line.as_str());
            out.push('\n');
        }
        out
    }
}

/// Where a waiting line is: the wait is running, or it has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhaseState {
    /// The wait has begun: `starting`.
    Starting,
    /// The wait has ended: `started`.
    Started,
}

impl PhaseState {
    fn word(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Started => "started",
        }
    }
}

/// The column the state word is padded to: the longest word and two spaces.
const WORD_COLUMN: usize = "starting".len() + 2;

/// One line of the waiting line (`cli-ux.md` §5.6): `  starting  node view`, which is
/// rewritten in place as `  started   node view in 1.4s` when the terminal allows it.
/// The state word is in the default colour and the subject in bold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phase {
    state: PhaseState,
    subject: Text,
    elapsed: Option<Elapsed>,
}

impl Phase {
    /// The starting line for `subject`, such as `node view`.
    pub fn starting(subject: &str) -> Self {
        Self {
            state: PhaseState::Starting,
            subject: Text::new(subject),
            elapsed: None,
        }
    }

    /// The line that ends the wait for `subject`, after `elapsed`.
    pub fn started(subject: &str, elapsed: Elapsed) -> Self {
        Self {
            state: PhaseState::Started,
            subject: Text::new(subject),
            elapsed: Some(elapsed),
        }
    }

    /// The line for `caps`, ending in a newline.
    pub fn render(&self, caps: Caps) -> String {
        let mut out = String::from("  ");
        out.push_str(&format!(
            "{:<width$}",
            self.state.word(),
            width = WORD_COLUMN
        ));
        sgr::paint(&mut out, Role::Value, caps.colour, self.subject.as_str());
        if let Some(elapsed) = self.elapsed {
            out.push_str(&format!(" in {elapsed}"));
        }
        out.push('\n');
        out
    }
}

/// The word that starts a problem, and its colour.
#[derive(Clone, Copy)]
enum Head {
    Error,
    Warning,
}

impl Head {
    fn word(self) -> &'static str {
        match self {
            Self::Error => "error:",
            Self::Warning => "warning:",
        }
    }

    fn role(self) -> Role {
        match self {
            Self::Error => Role::Error,
            Self::Warning => Role::Warning,
        }
    }
}

/// The layout of §5.5: the head and `what` on the first line, then `  why:` and
/// `  fix:` lines. Prose wraps at the stream's width with a hanging indent.
fn problem(head: Head, what: &Text, why: Option<&Text>, fix: Option<&Fix>, caps: Caps) -> String {
    let mut out = String::new();
    let head_width = head.word().len() + 1;
    sgr::paint(&mut out, head.role(), caps.colour, head.word());
    out.push(' ');
    push_wrapped(&mut out, what.as_str(), head_width, caps.text_width());
    if let Some(why) = why {
        push_label(&mut out, "why", caps);
        push_wrapped(&mut out, why.as_str(), LABEL_WIDTH, caps.text_width());
    }
    if let Some(fix) = fix {
        push_label(&mut out, "fix", caps);
        match fix {
            Fix::Command(command) => {
                sgr::paint(&mut out, Role::Command, caps.colour, command.as_str());
                out.push('\n');
            }
            Fix::Edit(edit) => {
                push_wrapped(&mut out, edit.as_str(), LABEL_WIDTH, caps.text_width())
            }
        }
    }
    out
}

/// Writes the two-space indented, dimmed label `name:` and the space after it.
fn push_label(out: &mut String, name: &str, caps: Caps) {
    out.push_str("  ");
    sgr::paint(out, Role::Dim, caps.colour, &format!("{name}:"));
    out.push(' ');
}

/// Writes `text` wrapped to `width` columns. The first line follows what the caller
/// has already written, which is `indent` columns; each later line starts at `indent`.
fn push_wrapped(out: &mut String, text: &str, indent: usize, width: usize) {
    let budget = width.saturating_sub(indent);
    for (index, line) in measure::wrap(text, budget, budget).iter().enumerate() {
        if index > 0 {
            out.push_str(&" ".repeat(indent));
        }
        out.push_str(line);
        out.push('\n');
    }
}

/// Drops the spaces at the two outer edges of a line, and any span that is left empty.
fn trim_edges(parts: &mut Vec<(Role, &str)>) {
    if let Some(first) = parts.first_mut() {
        first.1 = first.1.trim_start_matches(' ');
    }
    if let Some(last) = parts.last_mut() {
        last.1 = last.1.trim_end_matches(' ');
    }
    parts.retain(|(_, text)| !text.is_empty());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plain refusal keeps its fix as a command, and its words collapse their runs
    /// of whitespace like every block's.
    #[test]
    fn plain_keeps_the_fix_as_a_command_and_collapses_the_what() {
        let refusal = plain("there is   no role", None, Some("blastit --help"));
        assert_eq!(refusal.what.as_str(), "there is no role");
        assert_eq!(refusal.why, None);
        assert_eq!(
            refusal.fix,
            Some(Fix::Command(Text::verbatim("blastit --help")))
        );
    }
}
