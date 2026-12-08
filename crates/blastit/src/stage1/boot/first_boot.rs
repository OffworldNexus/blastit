//! What stage 1 does with an app that cannot start on its first boot (#679).
//!
//! A failure in the app's own code (a syntax error, a missing import, a top-level throw, an
//! entry with no usable export, a PHP file the engine will not compile) is the app's failure,
//! not blastit's. Under `blastit dev` with reload on, the boot goes on: the supervisor tells the
//! scheduler the app is broken, the same refusal a broken save gets (#675), and the next save that
//! loads serves the app. Every other refusal, and every boot without reload, fails here as it
//! always did.

use crate::dev_learn::Dev;
use crate::logs::Emitter;
use crate::stage1::fail;

#[cfg(feature = "node")]
use crate::node_view::ProbeRefusal;
#[cfg(feature = "python")]
use crate::stage1::load::LoadRefusal;
#[cfg(feature = "php")]
use blastit_view_php::PhpProbeError;

/// The app's import failing on this first boot (#679): its sentence is kept when `serves`, and
/// every other refusal fails the boot. Called from `serve`, which applies the kept sentence.
#[cfg(feature = "python")]
pub(in crate::stage1) fn python(
    emitter: &Emitter,
    dev: Option<&Dev>,
    serves: bool,
    refusal: LoadRefusal,
) -> Option<String> {
    match refusal {
        LoadRefusal::App(sentence) if serves => Some(sentence),
        other => fail(emitter, dev, other.sentence()),
    }
}

/// A PHP boot probe's refusal: the app's own failure is kept when `serves`, anything else fails
/// the boot.
#[cfg(feature = "php")]
pub(super) fn php(
    emitter: &Emitter,
    dev: Option<&Dev>,
    serves: bool,
    refusal: PhpProbeError,
) -> Option<String> {
    match refusal {
        PhpProbeError::Entry(sentence) if serves => Some(sentence),
        other => fail(emitter, dev, other.sentence()),
    }
}

/// A Node boot probe's refusal: the app's own failure is kept when `serves`, anything else fails
/// the boot.
#[cfg(feature = "node")]
pub(super) fn node(
    emitter: &Emitter,
    dev: Option<&Dev>,
    serves: bool,
    refusal: ProbeRefusal,
) -> Option<String> {
    match refusal {
        ProbeRefusal::App(sentence) if serves => Some(sentence),
        ProbeRefusal::App(sentence) | ProbeRefusal::Boot(sentence) => fail(emitter, dev, &sentence),
    }
}

/// Records the sentence a runtime kept for this boot (#679): the one place `start_error` is
/// written. The first runtime to keep one wins, so a later runtime's `None` (it started cleanly)
/// or its own sentence never replaces an earlier kept sentence.
pub(in crate::stage1) fn keep(slot: &mut Option<String>, kept: Option<String>) {
    if slot.is_none() {
        *slot = kept;
    }
}
