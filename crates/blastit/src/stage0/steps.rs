//! The boot's `debug` rows and the `[LEARN MODE]` badge (`cli-ux.md` §5.1).
//!
//! A boot passes through a fixed sequence of phases, and each completed phase is a
//! `boot` row at `debug`: the default level hides them and `-v` shows them. The words
//! those rows carry are [`BootStep::word`], so this enum is the one list of them.

use blastit_events::{Component, Event, EventKind, Level, Lifecycle};

use crate::logs::Emitter;

/// A phase of the boot, in the order a boot passes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BootStep {
    /// The manifest was read, and every gate that checks it passed.
    ManifestChecked,
    /// The view sockets were bound.
    SocketsBound,
    /// dbproxy was forked, and it reported ready.
    DbproxyForked,
    /// Logged just before stage 1 is `execve`'d, so the row says the exec is next. It
    /// is not a record that the exec has happened: `execve` replaces this process image.
    Stage1Exec,
}

impl BootStep {
    /// The word a step's `boot` row carries.
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::ManifestChecked => "manifest-checked",
            Self::SocketsBound => "sockets-bound",
            Self::DbproxyForked => "dbproxy-forked",
            Self::Stage1Exec => "stage1-exec",
        }
    }
}

/// A `debug` boot row for a phase that completed.
pub(crate) fn boot_step(emitter: &Emitter, step: BootStep) {
    emitter.emit(
        &Event::now(
            Component::Init,
            EventKind::Boot(Lifecycle::default().with_stage(step.word())),
        )
        .with_level(Level::Debug),
    );
}

/// The `[LEARN MODE]` badge, for a boot whose banner `-q` hid, so `dev --learn` is
/// never silent about learning. It is a `warn` row, which a `-q` run still prints.
pub(crate) fn learn_badge(emitter: &Emitter) {
    emitter.emit(
        &Event::now(
            Component::Init,
            EventKind::Boot(Lifecycle::default().with_stage("[LEARN MODE]")),
        )
        .with_level(Level::Warn),
    );
}
