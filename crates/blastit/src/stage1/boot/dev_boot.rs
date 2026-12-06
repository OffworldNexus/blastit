//! What `blastit dev` adds to a boot: the `--learn` channels a boot attaches, and
//! the private view directories a replacement image makes for the routes its new
//! manifest declares (§4.6 step 6, `R20`, `R26`).

use std::os::fd::RawFd;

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

/// Makes, or verifies, the private directory of every view slot, `0700` (`R20`).
///
/// Each slot is `mkdir(2)`ed at `0700` when it is missing and verified on its
/// open descriptor either way, so the umask never widens it and a directory that
/// is not the caller's private one refuses the reload instead of being used.
pub(super) fn view_dirs(emitter: &Emitter, dev: &Dev, slots: usize) {
    for index in 0..slots {
        if let Err(err) = dev.ensure_view_dir(index) {
            fail(emitter, Some(dev), &format!("view directory: {err}"));
        }
    }
}
