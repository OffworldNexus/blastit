//! App output: one line printed by a child process, and the pieces a line too
//! long for one event is split into.

use crate::Stream;

/// One line printed by a child process (§8.1 `app.output`).
///
/// init wraps every child line in one of these. A line that does not fit is
/// split by [`split_app_output`](crate::split_app_output) into `parts` events,
/// `part` being 1-based.
#[derive(Debug, Clone, PartialEq)]
pub struct AppOutput {
    pub(crate) stream: Stream,
    pub(crate) line: String,
    pub(crate) part: u32,
    pub(crate) parts: u32,
}

impl AppOutput {
    /// A single, whole line.
    pub fn new(stream: Stream, line: impl Into<String>) -> Self {
        Self {
            stream,
            line: line.into(),
            part: 1,
            parts: 1,
        }
    }

    /// Marks this event as piece `part` of `parts`.
    ///
    /// Returns [`PartOutOfRange`] unless `1 <= part <= parts`: a part number
    /// outside the set it belongs to would make a reader drop or duplicate
    /// app output, so it is rejected rather than clamped.
    pub fn with_part(self, part: u32, parts: u32) -> Result<Self, PartOutOfRange> {
        if part < 1 || part > parts {
            return Err(PartOutOfRange { part, parts });
        }
        Ok(Self {
            part,
            parts,
            ..self
        })
    }

    /// One measured piece of a line, built by [`split_app_output`](crate::split_app_output)
    /// while it works out how many pieces there are.
    pub(crate) fn piece(stream: Stream, line: String, part: u32, parts: u32) -> Self {
        Self {
            stream,
            line,
            part,
            parts,
        }
    }

    /// Which stream the line came from.
    pub fn stream(&self) -> Stream {
        self.stream
    }

    /// The line, without its terminating newline.
    pub fn line(&self) -> &str {
        &self.line
    }

    /// Index of this piece, 1-based.
    pub fn part(&self) -> u32 {
        self.part
    }

    /// Number of pieces the original line was split into.
    pub fn parts(&self) -> u32 {
        self.parts
    }
}

/// Returned by [`AppOutput::with_part`] for a `part` outside `1..=parts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("part {part} is not within 1..={parts}")]
pub struct PartOutOfRange {
    part: u32,
    parts: u32,
}
