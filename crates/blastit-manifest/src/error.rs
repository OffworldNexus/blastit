//! What can be wrong with a manifest: parse errors, validation errors and the
//! non-fatal warnings (§6).

mod errors;
mod location;
mod position;
mod site;
mod text;
mod variants;
mod warning;

pub use errors::ManifestErrors;
pub use location::Location;
pub use position::Position;
pub(crate) use position::prefix;
pub use text::{clipped, escape_control};
pub(crate) use text::{quoted, regex_message};
pub use variants::ManifestError;
pub use warning::ManifestWarning;
