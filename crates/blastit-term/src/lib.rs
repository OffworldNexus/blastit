//! `blastit-term`: the one crate that knows about spaces, widths, escape codes,
//! terminals and layout (ADR-0020, `docs/design/cli-ux.md` §4.3).
//!
//! This first slice holds what refusals and warnings need: presentation decisions
//! ([`caps`]), the escaping boundary ([`text`]), width arithmetic ([`measure`]),
//! the blocks ([`blocks`]), the writers ([`out`]) and the unit formats ([`units`]).
//! Nothing here reads the environment or the terminal: the composition root reads
//! them once and passes plain values in.

pub mod blocks;
pub mod caps;
pub mod measure;
pub mod out;
pub mod text;
pub mod units;

mod sgr;
