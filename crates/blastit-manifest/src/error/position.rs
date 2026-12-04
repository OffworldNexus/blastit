//! Source positions: the `line:col` a refusal points at, and the prefix that renders it.

use std::fmt;

/// Where in a `Blastfile` a refusal points (§18): a 1-based `line` and a
/// 1-based `col` counted in `char`s, or [`Position::NONE`] for a whole-file
/// refusal, which renders without a position at all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Position {
    line: u32,
    col: u32,
}

impl Position {
    /// No position: a whole-file refusal such as the size cap.
    pub const NONE: Self = Self { line: 0, col: 0 };

    /// A 1-based position; `col` counts `char`s, as an editor does.
    pub const fn at(line: u32, col: u32) -> Self {
        Self { line, col }
    }

    /// The 1-based line, or `0` when there is no position.
    pub const fn line(self) -> u32 {
        self.line
    }

    /// The 1-based column, or `0` when there is no position.
    pub const fn col(self) -> u32 {
        self.col
    }

    /// True for [`Position::NONE`].
    pub const fn is_none(self) -> bool {
        self.line == 0
    }
}

impl fmt::Display for Position {
    /// Renders `line:col`, or nothing at all for [`Position::NONE`].
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_none() {
            return Ok(());
        }
        write!(f, "{}:{}", self.line, self.col)
    }
}

/// The `line:col: ` a positioned refusal starts with, or nothing at all for
/// [`Position::NONE`] (§18).
pub(crate) fn prefix(at: Position) -> String {
    if at.is_none() {
        String::new()
    } else {
        format!("{}:{}: ", at.line, at.col)
    }
}
