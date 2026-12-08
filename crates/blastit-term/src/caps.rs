//! Presentation decisions (`cli-ux.md` §4.3 and R4). Plain data in, plain data out:
//! the composition root reads the environment and the terminal, and passes the
//! results here, so every rule is a table in a test.

/// The narrowest terminal width Blastit lays out for (§6.2).
pub const MIN_WIDTH: usize = 20;
/// The widest terminal width Blastit lays out for (§6.2).
pub const MAX_WIDTH: usize = 500;
/// The widest prose wraps, and the width of a stream that is not a terminal.
pub const TEXT_WIDTH: usize = 80;

/// The `--color` value. `Auto` when the flag is absent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ColorChoice {
    /// Colour where the rules of R4 say so.
    #[default]
    Auto,
    /// Colour, even on a pipe.
    Always,
    /// No colour, on any stream.
    Never,
}

/// The facts the root reads for one stream (R19). Plain data, so each decision is
/// testable without a terminal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// The stream is a terminal (`IsTerminal`).
    pub tty: bool,
    /// `NO_COLOR` is set and not empty.
    pub no_color: bool,
    /// `CLICOLOR_FORCE` is set, not empty and not `0`.
    pub clicolor_force: bool,
    /// The value of `TERM`, when it is set.
    pub term: Option<String>,
    /// The first of `LC_ALL`, `LC_CTYPE` and `LANG` that is set names UTF-8.
    pub utf8_locale: bool,
    /// `COLUMNS`, parsed by the root.
    pub columns: Option<usize>,
    /// The width `TIOCGWINSZ` reports on this stream. Zero means "unknown".
    pub winsize: Option<usize>,
    /// The `--color` flag, or `Auto` when it is absent.
    pub choice: ColorChoice,
}

/// The two glyph sets. ASCII is used for `TERM=dumb` and for a locale that does
/// not name UTF-8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyphs {
    /// `…` and the other Unicode glyphs.
    Unicode,
    /// Plain ASCII stand-ins.
    Ascii,
}

impl Glyphs {
    /// The mark that shows a shortened cell.
    pub fn ellipsis(self) -> &'static str {
        match self {
            Self::Unicode => "…",
            Self::Ascii => "...",
        }
    }

    /// The mark between two items on one line, such as `0 done · 1 refused`.
    pub fn separator(self) -> &'static str {
        match self {
            Self::Unicode => " · ",
            Self::Ascii => " - ",
        }
    }
}

/// What one stream may show. It is `Copy`, and it is decided once per stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// SGR colour is written.
    pub colour: bool,
    /// The glyph set.
    pub glyphs: Glyphs,
    /// The terminal's width in columns. `None` unless the stream is a terminal.
    pub width: Option<usize>,
    /// The stream is a terminal that may be rewritten in place.
    pub rewrite: bool,
}

impl Caps {
    /// What a stream shows when nothing decided for it: no colour, ASCII glyphs, no
    /// width and no rewrite. A capture, and a stream a process was not given facts for.
    pub const PLAIN: Self = Self {
        colour: false,
        glyphs: Glyphs::Ascii,
        width: None,
        rewrite: false,
    };

    /// The width prose is wrapped to: the terminal's, never more than [`TEXT_WIDTH`].
    pub fn text_width(self) -> usize {
        self.width.map_or(TEXT_WIDTH, |width| width.min(TEXT_WIDTH))
    }
}

/// Whether a stream is coloured (R4). The first rule that applies decides:
/// `--color never`, then `--color always`, then a non-empty `NO_COLOR`, then
/// `TERM=dumb`, then `CLICOLOR_FORCE`, and last whether the stream is a terminal.
pub fn colour_on(choice: ColorChoice, facts: &Facts) -> bool {
    match choice {
        ColorChoice::Never => false,
        ColorChoice::Always => true,
        ColorChoice::Auto if facts.no_color => false,
        ColorChoice::Auto if is_dumb(facts) => false,
        ColorChoice::Auto if facts.clicolor_force => true,
        ColorChoice::Auto => facts.tty,
    }
}

/// The capabilities of one stream, from its facts.
pub fn caps(facts: &Facts) -> Caps {
    let dumb = is_dumb(facts);
    let glyphs = if dumb || !facts.utf8_locale {
        Glyphs::Ascii
    } else {
        Glyphs::Unicode
    };
    let width = if facts.tty {
        facts
            .columns
            .or(facts.winsize.filter(|width| *width > 0))
            .map(|width| width.clamp(MIN_WIDTH, MAX_WIDTH))
    } else {
        None
    };
    Caps {
        colour: colour_on(facts.choice, facts),
        glyphs,
        width,
        rewrite: facts.tty && !dumb,
    }
}

fn is_dumb(facts: &Facts) -> bool {
    facts.term.as_deref() == Some("dumb")
}
