//! The payload ceiling a decoder enforces.

/// The default message ceiling: 1 MiB of payload.
pub const DEFAULT_MAX_MESSAGE: usize = 1024 * 1024;

/// How large a message may be. A message is one data frame, or the fragments of
/// one, and its payload bytes are summed before the check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    max_message: usize,
}

impl Limits {
    /// Limits whose messages carry at most `max_message` payload bytes.
    #[must_use]
    pub const fn new(max_message: usize) -> Self {
        Self { max_message }
    }

    /// The payload bytes one message may carry.
    #[must_use]
    pub const fn max_message(self) -> usize {
        self.max_message
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_MESSAGE)
    }
}
