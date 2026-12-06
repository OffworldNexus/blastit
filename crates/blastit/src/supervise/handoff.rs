//! The validated Blastfile a reload cycle hands its replacement (§4.6 step 6).
//!
//! A cycle validates a save, drains the views and execs a replacement. The
//! replacement used to re-read the path at its own boot, so a save that landed
//! during the drain was served under grants dbproxy had been given for the
//! validated save, and a half-written file stopped the replacement dead. The
//! validated text now travels in a sealed memory file, and the replacement
//! parses exactly those bytes.

use std::os::fd::{AsFd, FromRawFd, OwnedFd, RawFd};

use blastit_manifest::blastfile::MAX_SOURCE_BYTES;

/// One mebibyte, the unit the refusal names the limit in.
const MIB: usize = 1024 * 1024;

/// Seals `text` into a fresh memory file and returns its descriptor.
///
/// The text is the one the manifest reader accepted, so it is within
/// [`MAX_SOURCE_BYTES`]; a larger one is refused with the same limit named.
///
/// # Errors
///
/// One sentence: the text is over the limit, or the memory file could not be
/// created, written or sealed. Nothing a cycle has started is undone on
/// failure: the caller refuses the save before it drains anything.
pub(super) fn send(text: &str) -> Result<OwnedFd, String> {
    if text.len() > MAX_SOURCE_BYTES {
        return Err(format!(
            "live reload: the Blastfile is {} bytes, more than the {} MiB limit for a live reload; \
             restart blastit dev to apply it",
            text.len(),
            MAX_SOURCE_BYTES / MIB
        ));
    }
    blastit_sys::sealed_memfd("blastit-manifest", text.as_bytes())
        .map_err(|err| format!("live reload: the Blastfile handoff: {err}"))
}

/// Reads the handed text from `fd`, a descriptor this image owns, from offset 0.
///
/// # Errors
///
/// One sentence: the read failed, the text is over [`MAX_SOURCE_BYTES`], or it
/// is not UTF-8. Each refuses the replacement's boot, before anything is bound.
pub(crate) fn receive_manifest(fd: RawFd) -> Result<String, String> {
    // SAFETY: `exec_cycle` cleared `FD_CLOEXEC` on exactly this descriptor and
    // handed it over; this image is its only owner, and the `OwnedFd` closes it.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    let bytes = blastit_sys::read_sealed(owned.as_fd(), MAX_SOURCE_BYTES)
        .map_err(|err| format!("reload: the Blastfile handoff: {err}"))?;
    if bytes.len() > MAX_SOURCE_BYTES {
        return Err(format!(
            "reload: the Blastfile handoff is over the {} MiB limit",
            MAX_SOURCE_BYTES / MIB
        ));
    }
    String::from_utf8(bytes).map_err(|_| "reload: the Blastfile handoff is not UTF-8".to_string())
}
