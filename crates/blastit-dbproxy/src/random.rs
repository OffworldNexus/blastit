//! The one random source dbproxy draws its unguessable values from.
//!
//! A cancel secret and the CA-bundle directory's name are the values another
//! local process must not be able to predict: a guessed secret cancels a session
//! its owner never opened, and a guessed name can be pre-created. Both are read
//! from [`RANDOM_SOURCE`] with no fallback. A clock and a pid are guessable, so a
//! host whose source cannot supply the bytes gets an error, never a value built
//! from anything else.

use std::fs::File;
use std::io::{self, Read};

/// The random source every unguessable value is read from.
pub(crate) const RANDOM_SOURCE: &str = "/dev/urandom";

/// `N` bytes from [`RANDOM_SOURCE`].
///
/// # Errors
///
/// [`io::Error`] naming [`RANDOM_SOURCE`] when it cannot be opened or does not
/// yield `N` bytes. Nothing is returned in its place.
pub(crate) fn random_bytes<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    let mut source = File::open(RANDOM_SOURCE).map_err(|err| source_error(&err))?;
    source
        .read_exact(&mut bytes)
        .map_err(|err| source_error(&err))?;
    Ok(bytes)
}

/// The refusal for a source that cannot supply the bytes, naming it. The reason
/// is the operating system's own text, which carries no secret.
fn source_error(err: &io::Error) -> io::Error {
    io::Error::new(
        err.kind(),
        format!("cannot read the random source {RANDOM_SOURCE}: {err}"),
    )
}
