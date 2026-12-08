//! What a save that does not load tells the scheduler (#643): `DEV_ERROR` with the
//! sentence the refusal names, and `DEV_OK` once a check passes. Only a `dev` boot has the
//! app's requests to answer, so only a dev boot sends either.

use blastit_frame::Ctl;

use super::Supervisor;
use crate::dev_learn::is_loopback;

impl Supervisor<'_> {
    /// The save did not load: the scheduler answers every request for a view `500` with
    /// `sentence` until a check passes. On a dev server bound beyond loopback the `500`
    /// carries no detail, so the sentence (which names paths) never leaves the machine.
    pub(super) fn dev_error(&mut self, sentence: &str) {
        let Some(dev) = self.dev.as_ref() else {
            return;
        };
        let detail = if is_loopback(&dev.host()) {
            sentence.to_owned()
        } else {
            String::new()
        };
        self.dev_broken = true;
        self.send_ctl(&Ctl::DevError { detail });
    }

    /// A check passed: the scheduler serves the app again. Sent only where a probe or a
    /// compile check passed (`decide`, `publish_checked`), never for a save nobody checked.
    pub(super) fn dev_ok(&mut self) {
        if self.dev.is_some() {
            self.dev_broken = false;
            self.send_ctl(&Ctl::DevOk);
        }
    }
}
