//! The first-boot fix watch (#679, #544): what a `dev` boot whose app did not import watches beyond
//! the files it seeded. Its image has no interpreter, so the module a fix creates was never
//! imported, and no report or seed holds it.

use std::ffi::OsStr;
use std::path::Path;

use blastit_sys::fanotify::Event;

use super::watch::Policy;

impl Policy {
    /// Makes a `.py` file created or moved into a marked directory a tracked change (#679).
    ///
    /// Only a boot whose app did not import asks for this. A boot whose app loaded never calls
    /// it, so its reload set does not change.
    pub fn watch_new_python_modules(&mut self) {
        self.new_modules = true;
    }

    /// Whether `event` created or moved a `.py` file into a directory this policy marked (#679).
    pub(super) fn is_new_module(&self, event: &Event, joined: &Path) -> bool {
        self.new_modules
            && event.mask & (libc::FAN_CREATE | libc::FAN_MOVED_TO) != 0
            && joined.extension() == Some(OsStr::new("py"))
            && self.requested.contains(&event.dir)
    }
}
