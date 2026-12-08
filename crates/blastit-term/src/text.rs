//! The injection boundary (R18, `cli-ux.md` §6.1). Every string that reaches a block
//! passes one of the constructors here. A control sequence, a bidi override or a
//! hand-made run of spaces is therefore shown escaped or flattened, never obeyed.

/// What a run of text means on screen. `sgr` decides the colour of each role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The `error:` head and `ERROR`.
    Error,
    /// The `warning:` head and `WARN`.
    Warning,
    /// Plain text in the default colour.
    Info,
    /// Success words, such as `clean`.
    Success,
    /// Secondary text: labels such as `why:`, and timestamps.
    Dim,
    /// A URL.
    Link,
    /// A command the developer can copy.
    Command,
    /// A file name, or a path.
    Path,
    /// A name or a count the developer reads as a value.
    Value,
    /// A section title.
    Heading,
}

/// Prose that is escaped, has collapsed runs of spaces, and has no leading or
/// trailing space. Its only constructors are [`Text::new`], [`Text::fragment`] and
/// [`Text::verbatim`], so a `Text` is always safe to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text(String);

impl Text {
    /// Escapes and collapses `input`, then trims both ends.
    pub fn new(input: &str) -> Self {
        Self(escape_prose(input, true))
    }

    /// Escapes and collapses `input` but keeps one space at either end, so that
    /// a span can be joined to the next one. A [`Line`] trims its
    /// outer edges when it renders.
    pub fn fragment(input: &str) -> Self {
        Self(escape_prose(input, false))
    }

    /// One line of a `Code` block: escaped character by character, with every space
    /// kept, so indentation survives. The caller splits the snippet on newlines.
    pub fn verbatim(line: &str) -> Self {
        let mut out = String::with_capacity(line.len());
        for c in line.chars() {
            push_escaped(&mut out, c);
        }
        Self(out)
    }

    /// The escaped text, which is what reaches the terminal.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A run of [`Text`] in one [`Role`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    /// The text, escaped.
    pub text: Text,
    /// The role that colours it.
    pub role: Role,
}

impl Span {
    /// A span of `text` in `role`. The edge spaces of `text` are kept.
    pub fn new(role: Role, text: &str) -> Self {
        Self {
            text: Text::fragment(text),
            role,
        }
    }
}

/// One line of spans. It is written as a single line and never wrapped.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    /// The spans, in order.
    pub spans: Vec<Span>,
}

impl Line {
    /// A line of the given spans.
    pub fn new(spans: Vec<Span>) -> Self {
        Self { spans }
    }

    /// A line of one plain span.
    pub fn plain(text: &str) -> Self {
        Self::new(vec![Span::new(Role::Info, text)])
    }
}

/// The escaping rule of R18. Control characters and bidi marks are escaped, every
/// whitespace character is a space, and each run of spaces is one space.
fn escape_prose(input: &str, trim: bool) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pending = false;
    for c in input.chars() {
        if is_space(c) {
            pending = true;
            continue;
        }
        if pending && (!trim || !out.is_empty()) {
            out.push(' ');
        }
        pending = false;
        push_escaped(&mut out, c);
    }
    if pending && !trim {
        out.push(' ');
    }
    out
}

/// Whether `c` is a space for collapsing. A tab or newline is one, so it cannot
/// break a line. A carriage return is a control character and is escaped instead.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n') || (c.is_whitespace() && !c.is_control())
}

/// Appends `c`, or its `\u{…}` form when it is a control character or a bidi mark.
fn push_escaped(out: &mut String, c: char) {
    if c.is_control() || is_bidi_mark(c) {
        out.push_str(&format!("\\u{{{:x}}}", u32::from(c)));
    } else {
        out.push(c);
    }
}

/// The bidi controls and marks of R18: Trojan Source (CVE-2021-42574) needs them.
fn is_bidi_mark(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}
