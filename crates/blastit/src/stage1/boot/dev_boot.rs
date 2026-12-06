//! What `blastit dev` adds to a boot: the `--learn` channels a boot attaches, and
//! the private view directories a replacement image makes for the routes its new
//! manifest declares (§4.6 step 6, `R20`, `R26`).

use std::os::fd::RawFd;
use std::os::unix::fs::PermissionsExt;

use crate::dev_learn::{Dev, Learn};
use crate::logs::Emitter;
use crate::stage1::fail;

/// Attaches the `--learn` observation and attribution channels, when this boot
/// was given them (`R26`, `R27`).
pub(super) fn attach_learn(
    emitter: &Emitter,
    dev: Option<&Dev>,
    learn_fds: Option<(RawFd, Option<RawFd>)>,
) -> Option<Learn> {
    match learn_fds {
        Some((fd, ctl)) => match Learn::adopt(fd, ctl) {
            Ok(learn) => Some(learn),
            Err(err) => fail(emitter, dev, &format!("blastit dev --learn: {err}")),
        },
        None => None,
    }
}

/// Creates the private directory of every view slot, `0700` (`R20`).
#[expect(
    clippy::disallowed_methods,
    reason = "each view directory is chmodded to 0700 right after creation (R20); the umask only shapes an intermediate parent, a follow-up (ADR-0019)"
)]
pub(super) fn view_dirs(emitter: &Emitter, dev: &Dev, slots: usize) {
    for index in 0..slots {
        let dir = dev.view_dir(index);
        if let Err(err) = std::fs::create_dir_all(&dir) {
            fail(emitter, Some(dev), &format!("view directory: {err}"));
        }
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
}
