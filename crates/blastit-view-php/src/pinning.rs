//! The boot's PHP pins and the descriptors a worker is forked with
//! (`ADR-0010` §3, design §4.4 D2).
//!
//! Two halves, decided once each. Stage 0 inspected a host NTS `libphp` and the
//! shim for its tuple and recorded `(path, st_dev, st_ino)`; [`boot_bindings`]
//! is the boot half that re-opens exactly those objects — refusing a file whose
//! identity moved — records the resolved `entrypoint php` with an `O_PATH`
//! descriptor behind it, renders the `ZEND_INI_SYSTEM` blob once, and hands the
//! supervisor one [`PhpBinding`] per PHP slot. From then on `Ctl::Spawn` looks
//! the slot up in that vector instead of asking what kind of backend the route
//! is: the choice is data, not a branch in dispatch (`ADR-0009`).
//!
//! `verify_entry` is the record applied per request — the worker calls it
//! before the body is read and before `libphp` opens `SCRIPT_FILENAME` — and
//! [`EntryPin`] is its record, the one every pinned entry shares
//! (`blastit_sys::pin`). The owner rule on the entry, its link, `libphp` and the
//! shim is the same one the Node view applies (#383 A).
//!
//! # Why the pin cannot live anywhere else
//!
//! The recording and the verification both need the boot's `O_PATH` descriptor
//! and the file it names. Neither may move to a crate `init` does not link, and
//! neither loses its refusal message: a swapped entry must read as the route,
//! the entry and the fix, never as `errno`.
//!
//! # What this module is told
//!
//! Values, never the root's configuration: a [`PhpSlot`] per view slot (its
//! route, uid, directory, egress, mount point, and the identity/filter stage 1
//! decided), the [`PhpBootLimits`] the deployment set, and stage 0's
//! [`crate::discovery::PhpRuntime`] record. Design §4.4 D2 rejected passing `Config` or
//! `RouteInfo`: the first is a private root module and the second would drag
//! the scheduler and ingress into every view crate.

mod binding;
mod boot;
mod entry;

pub use self::binding::{EntryPin, PhpBinding, PhpBootLimits, PhpSlot};
pub use self::boot::boot_bindings;
pub(crate) use self::entry::verify_entry;
