//! The `ctl.chan` messages between init and the scheduler (ARCHITECTURE.md §3,
//! §4).
//!
//! These share the frame header with `http.chan` and `view.chan` but use their
//! own type-code range (`0x40`–`0x48`) and always carry `id == 0`. Payload
//! layout:
//!
//! | Type | Code | Payload |
//! |---|---|---|
//! | `SPAWN` | `0x40` | `route u32` |
//! | `SPAWNED` | `0x41` | `route u32`, `pid u32` |
//! | `RETIRE` | `0x42` | `route u32`, `pid u32`, `reason string32` |
//! | `EXITED` | `0x43` | `route u32`, `pid u32`, `status u8 tag + i32` |
//! | `DRAIN` | `0x44` | empty |
//! | `RELOAD` | `0x45` | empty |
//! | `RELOAD_DRAIN` | `0x46` | empty |
//! | `DEV_ERROR` | `0x47` | `detail string32` (empty: a plain `500`) |
//! | `DEV_OK` | `0x48` | empty |
//!
//! `EXITED` with `pid == 0` names no process: it answers a `SPAWN` init could
//! not honour (a refused or failed fork), so the scheduler frees that route's
//! spawn slot instead of looking for a worker (`ADR-0015` decision 8).
//!
//! The scheduler's end of a new `view.chan` is **not** part of the `SPAWNED`
//! payload: it travels alongside the message as a file descriptor with
//! `SCM_RIGHTS` in the same `sendmsg`, so the payload only names the process.

use crate::error::FrameError;
use crate::frame::TypeCode;
use crate::wire::{Reader, Sink};

/// How a view process ended, carried by [`Ctl::Exited`].
///
/// Wire value: `u8` tag `0` for a normal exit with a code, `1` for a signal,
/// each followed by the `i32` value. Signals are validated against
/// `MIN_SIGNAL`..=`MAX_SIGNAL` so that a forged `EXITED` cannot invent a
/// signal number the kernel does not have; exit codes are left unconstrained,
/// because there is no upper bound on what a process can return.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitStatus {
    /// `WIFEXITED`: the process returned this status.
    Code(i32),
    /// `WIFSIGNALED`: the process was killed by this signal.
    Signal(i32),
}

/// Lowest real-time-agnostic signal number: `SIGHUP`.
pub const MIN_SIGNAL: i32 = 1;

/// Highest signal number this crate accepts: the usual `NSIG - 1` ceiling.
pub const MAX_SIGNAL: i32 = 64;

impl ExitStatus {
    /// The wire value of this status.
    pub const fn code(self) -> i32 {
        match self {
            Self::Code(value) | Self::Signal(value) => value,
        }
    }

    /// The tag byte that tells exit code from signal.
    pub const fn tag(self) -> u8 {
        match self {
            Self::Code(_) => 0,
            Self::Signal(_) => 1,
        }
    }

    /// Rebuild a status from its tag and value.
    ///
    /// # Errors
    ///
    /// [`FrameError::BadEnum`] for any tag other than `0` or `1`, and
    /// [`FrameError::OutOfRange`] for a signal outside `1..=64`.
    pub const fn from_parts(tag: u8, value: i32) -> Result<Self, FrameError> {
        match tag {
            0 => Ok(Self::Code(value)),
            1 => Self::Signal(value).validated(),
            other => Err(FrameError::BadEnum {
                field: "exit status tag",
                value: other as u64,
            }),
        }
    }

    /// Reject a signal number that cannot be real.
    ///
    /// # Errors
    ///
    /// [`FrameError::OutOfRange`] for a [`ExitStatus::Signal`] outside
    /// `1..=64`. Exit codes are always accepted.
    pub const fn validated(self) -> Result<Self, FrameError> {
        match self {
            Self::Signal(value) if value < MIN_SIGNAL || value > MAX_SIGNAL => {
                Err(FrameError::OutOfRange {
                    field: "signal",
                    detail: "must be in 1..=64",
                })
            }
            status => Ok(status),
        }
    }

    pub(crate) fn write(&self, sink: &mut impl Sink) -> Result<(), FrameError> {
        self.validated()?;
        sink.put_u8(self.tag());
        sink.put_raw(&self.code().to_le_bytes());
        Ok(())
    }

    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, FrameError> {
        let tag = reader.u8("exit status tag")?;
        let value = reader.i32("exit status")?;
        Self::from_parts(tag, value)
    }
}

/// A message on `ctl.chan`.
///
/// `route` is the manifest route's index in the routing table, which is how
/// both ends name a view without depending on a uid or a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ctl {
    /// Scheduler → init: fork a view process for `route`.
    Spawn {
        /// Route index whose view should be started.
        route: u32,
    },
    /// Init → scheduler: the view exists, with this pid.
    ///
    /// The scheduler's end of the new `view.chan` arrives as an `SCM_RIGHTS`
    /// file descriptor next to this message.
    Spawned {
        /// Route index the view serves.
        route: u32,
        /// Pid of the new process.
        pid: u32,
    },
    /// Scheduler → init: retire the view (idle, over the LRU cap, or damaged).
    Retire {
        /// Route index the view serves.
        route: u32,
        /// Pid of the process to retire.
        pid: u32,
        /// Why, for logs.
        reason: String,
    },
    /// Init → scheduler: the view is gone and has been reaped.
    ///
    /// A `pid` of `0` names no process: it is how init answers a `SPAWN` it
    /// could not honour (a refused or failed fork, `ADR-0015` decision 8), and
    /// it frees that route's spawn slot without touching a worker.
    Exited {
        /// Route index the view served.
        route: u32,
        /// Pid of the process, or `0` for a `SPAWN` that was not honoured.
        pid: u32,
        /// How it ended.
        status: ExitStatus,
    },
    /// Scheduler → init: finish in-flight work and stop spawning.
    Drain,
    /// Init → scheduler: every view process this boot serves must be reloaded
    /// (`ADR-0014` decision 3, `ADR-0015` decision 7).
    ///
    /// The scheduler retires every worker of every route that is idle or not yet
    /// `READY`, marks the busy ones stale so nothing new reaches them and retires
    /// them at `DONE`, and retires on arrival a worker whose `SPAWN` predates the
    /// reload. The message carries no payload: one save is one reload for the
    /// whole process tree, never one per route.
    Reload,
    /// Init → scheduler: the drain of a reload cycle (`DRAIN` is the shutdown
    /// drain). Once the views are gone, the scheduler does not answer what it
    /// never dispatched with `503`: it hands each request back as `RETRY`, so
    /// http re-sends it to the replacement scheduler. A graceful shutdown keeps
    /// `DRAIN` and its `503 draining`.
    ReloadDrain,
    /// Init → scheduler: the save did not load (#643). Until the next
    /// [`Ctl::DevOk`], a request for a view is answered `500` at once, with
    /// `detail` on the page. An empty `detail` answers a plain `500` with no
    /// detail: a dev server bound beyond loopback never shows the sentence.
    DevError {
        /// The sentence the refused save names (file, line, message), or empty.
        detail: String,
    },
    /// Init → scheduler: a save loads again, so the scheduler serves the app
    /// again (#643). Sent before the reload the save brings.
    DevOk,
}

impl Ctl {
    /// The wire type code of this message.
    pub const fn type_code(&self) -> TypeCode {
        match self {
            Self::Spawn { .. } => TypeCode::Spawn,
            Self::Spawned { .. } => TypeCode::Spawned,
            Self::Retire { .. } => TypeCode::Retire,
            Self::Exited { .. } => TypeCode::Exited,
            Self::Drain => TypeCode::Drain,
            Self::Reload => TypeCode::Reload,
            Self::ReloadDrain => TypeCode::ReloadDrain,
            Self::DevError { .. } => TypeCode::DevError,
            Self::DevOk => TypeCode::DevOk,
        }
    }

    /// The wire type code as a byte.
    pub const fn code(&self) -> u8 {
        self.type_code().code()
    }

    pub(crate) fn write_payload(&self, sink: &mut impl Sink) -> Result<(), FrameError> {
        match self {
            Self::Spawn { route } => {
                sink.put_u32(*route);
                Ok(())
            }
            Self::Spawned { route, pid } => {
                sink.put_u32(*route);
                sink.put_u32(*pid);
                Ok(())
            }
            Self::Retire { route, pid, reason } => {
                sink.put_u32(*route);
                sink.put_u32(*pid);
                sink.put_str32(reason, "reason")
            }
            Self::Exited { route, pid, status } => {
                sink.put_u32(*route);
                sink.put_u32(*pid);
                status.write(sink)
            }
            Self::DevError { detail } => sink.put_str32(detail, "detail"),
            Self::Drain | Self::Reload | Self::ReloadDrain | Self::DevOk => Ok(()),
        }
    }

    pub(crate) fn decode(code: TypeCode, reader: &mut Reader<'_>) -> Result<Self, FrameError> {
        // The caller only routes the ctl.chan code range here (`Frame::decode`
        // matches on the ctl codes), but stay total anyway.
        debug_assert!(code.is_ctl(), "Ctl::decode called with {code:?}");
        match code {
            TypeCode::Spawn => Ok(Self::Spawn {
                route: reader.u32("route")?,
            }),
            TypeCode::Spawned => Ok(Self::Spawned {
                route: reader.u32("route")?,
                pid: reader.u32("pid")?,
            }),
            TypeCode::Retire => Ok(Self::Retire {
                route: reader.u32("route")?,
                pid: reader.u32("pid")?,
                reason: reader.string32("reason")?.to_owned(),
            }),
            TypeCode::Exited => Ok(Self::Exited {
                route: reader.u32("route")?,
                pid: reader.u32("pid")?,
                status: ExitStatus::read(reader)?,
            }),
            TypeCode::Drain => Ok(Self::Drain),
            TypeCode::Reload => Ok(Self::Reload),
            TypeCode::ReloadDrain => Ok(Self::ReloadDrain),
            TypeCode::DevError => Ok(Self::DevError {
                detail: reader.string32("detail")?.to_owned(),
            }),
            TypeCode::DevOk => Ok(Self::DevOk),
            _ => Err(FrameError::OutOfRange {
                field: "ctl type code",
                detail: "not a ctl.chan message",
            }),
        }
    }
}
