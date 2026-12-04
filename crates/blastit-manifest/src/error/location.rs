//! `Location`: the place a refusal names, and how that place renders.

use std::fmt;

use super::*;

/// Where in the manifest something sits, so an error can name it precisely.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Location {
    /// The top-level `groups` list, which attaches a group to every route.
    Global,
    /// A group, which a `Blastfile` spells `trait <name> { … }` (§11).
    ///
    /// The model keeps the section's old name; it renders `trait "<name>"` —
    /// the noun a developer edits (§11.3).
    Group(String),
    /// A route, by index and by name.
    Route {
        /// Index of the route in the manifest.
        index: usize,
        /// The route's name, empty when the name itself failed to parse.
        name: String,
    },
    /// A top-level `static "<prefix>"` mount, by index and by prefix (§9.1).
    Mount {
        /// Index of the mount in the manifest.
        index: usize,
        /// The prefix as written.
        prefix: String,
    },
    /// A `Blastfile` trait, by name (§11.3).
    ///
    /// It renders `trait "<name>"` — the noun a developer edits (§11.3).
    Trait(String),
    /// A `view`, by sandbox index and by name (§7.3, §10.3).
    ///
    /// One `view` may lower to several routes, so the location names the view
    /// rather than a route index. The sandbox index is kept in the variant for
    /// the callers that key on it; it is not printed, because a view is named,
    /// not numbered, and `(index 0)` in a refusal would send a reader looking
    /// for a numbering the file does not have (§18).
    View {
        /// The view's sandbox, which is its index in file order.
        index: usize,
        /// The view's name.
        name: String,
    },
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Global => f.write_str("global groups"),
            Self::Group(group) => write!(f, "trait {}", quoted(group)),
            Self::Route { index, name } => {
                write!(f, "route {} (index {index})", quoted(name))
            }
            Self::Mount { index, prefix } => {
                write!(f, "mount {} (index {index})", quoted(prefix))
            }
            Self::Trait(name) => write!(f, "trait {}", quoted(name)),
            Self::View { name, .. } => write!(f, "view {}", quoted(name)),
        }
    }
}
