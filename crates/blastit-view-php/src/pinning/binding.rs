//! The boot's PHP values: [`PhpBinding`] (one per PHP slot, with the descriptors
//! a worker is forked with), [`EntryPin`] (the record of `SCRIPT_FILENAME`),
//! [`PhpSlot`] and [`PhpBootLimits`].

use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

use blastit_sys::child::{Filter, Privileges};
use blastit_sys::pin::SharedObject;

use super::entry::{pin_entry, resolve_entry};

/// Everything the child needs to load and run `entrypoint php`.
///
/// Both shared objects are **descriptors**, never paths: the child keeps them
/// across [`blastit_sys::child::ChildIo::prepare`] and `dlopen`s
/// `/proc/self/fd/<n>`, so the file cannot be swapped between the
/// `(st_dev, st_ino)` verification and the load (`ADR-0010` §3). There is no
/// path variant and therefore no fallback: a missing descriptor is a boot
/// refusal, not a load of something unverified.
///
/// `entry` is pinned by its **record**, not by a descriptor, because
/// `SCRIPT_FILENAME` has to stay the path the application reads (and the path
/// `open_basedir` is written in terms of): the boot records the resolved file's
/// `(st_dev, st_ino)` **and** `st_size`/`st_ctime` here, holds an `O_PATH`
/// descriptor so that inode cannot be freed and its number handed back, and
/// every worker compares the file at that path against the record **before each
/// request** (the worker calls `verify_entry`).
#[derive(Debug)]
pub struct PhpBinding {
    /// The host's NTS `libphp.so`, opened and identity-checked at boot.
    pub libphp: SharedObject,
    /// The matching `libblastit_php8X.so` shim.
    pub shim: SharedObject,
    /// Absolute `SCRIPT_FILENAME` (the `entrypoint php`), pinned at boot: the
    /// record is [`PhpBinding::entry_pin`] beside it, and every request
    /// re-checks the file at this path against that record.
    pub entry: PathBuf,
    /// The manifest's own spelling of [`PhpBinding::entry`] — the `entrypoint
    /// php` string, relative to the application root.
    ///
    /// A live reload re-resolves **this**, never a path a save happens to leave
    /// behind: [`PhpBinding::repin_entry`] joins it under the manifest directory
    /// again, so a reload can never widen what the boot confined.
    pub declared_entry: String,
    /// The record of the resolved `entry` taken at boot (`ADR-0010` §3): the
    /// inode, its size and its `st_ctime`. Every request compares against it
    /// before the script runs.
    pub entry_pin: EntryPin,
    /// `O_PATH | O_CLOEXEC` on that same inode, held from boot to the worker.
    ///
    /// Keeping the file open is what makes the record's `(st_dev, st_ino)`
    /// meaningful: without a reference, an unlinked inode may be freed and its
    /// number handed back to the next `create` (a measured 4-in-20 on xfs), and
    /// then a `rm` + recreate looks identical to the file the boot recorded.
    pub entry_fd: OwnedFd,
    /// The application root (`DOCUMENT_ROOT`, `open_basedir`).
    pub document_root: PathBuf,
    /// The `ZEND_INI_SYSTEM` blob the composition root rendered.
    pub ini: String,
    /// The view's private scratch directory: the child's `chdir`, `HOME`,
    /// `TMPDIR` and PHP's `sys_temp_dir` (`<runtime>/views/<uid>` in
    /// production).
    pub view_tmp: PathBuf,
    /// Requests per process before it retires.
    pub max_requests: u32,
    /// The largest request body the worker buffers (the route's `post_max_size`).
    pub max_body_bytes: usize,
    /// The route this binding serves: every refusal below names it.
    pub route: String,
    /// The uid the route runs under, for the probe child's identity and its
    /// refusals. A `dev`/`check` boot keeps init's identity instead of dropping
    /// to it (design §4.4 D1 decides that), and this is still the route's own
    /// number.
    pub uid: u32,
    /// `SCRIPT_NAME`, normalised by the composition root: empty at the root,
    /// otherwise `/prefix`.
    pub script_name: String,
    /// The identity the child keeps, as stage 1 decided it (`DropTo(uid)` in
    /// production, `Shared` in `dev`/`check`).
    ///
    /// Carried here, not re-derived at the fork: this crate may not build a
    /// `Privileges` (design §4.4 D1), and the fork must be given the value the
    /// binding was built with.
    pub privileges: Privileges,
    /// The filter the child installs, as stage 1 decided it:
    /// `Seccomp(EmbeddedView { egress })` in every mode, `Off` only for an
    /// explicit `BLASTIT_SECCOMP=0`.
    pub filter: Filter,
}

impl PhpBinding {
    /// The descriptors the child must keep across `ChildIo::prepare`: the
    /// pinned `libphp` and shim, and the `O_PATH` descriptor on the entry.
    ///
    /// Without the first two `close_fds_except` closes exactly the files the
    /// child is about to `dlopen` through `/proc/self/fd/<n>`; without the third
    /// the recorded inode could be freed and its number reused between the
    /// per-request check and PHP's own open.
    pub(crate) fn pinned_fds(&self) -> Vec<RawFd> {
        vec![
            self.libphp.as_raw_fd(),
            self.shim.as_raw_fd(),
            self.entry_fd.as_raw_fd(),
        ]
    }

    /// Whether the file at [`PhpBinding::entry`] is still the one
    /// [`PhpBinding::entry_pin`] records (size and `st_ctime` included).
    ///
    /// The supervisor asks this before it forks a PHP worker on a `dev` boot
    /// with reload on: a save that landed before the watcher's debounce fired
    /// (or before the very first `SPAWN`) has to be pinned **now**, or the
    /// worker would refuse it as "changed since this boot recorded it".
    /// It is a read-only question — a file that cannot be read is *not*
    /// current, so the caller repins and turns the failure into its one
    /// `manifest.warning`.
    #[must_use]
    pub fn entry_is_current(&self) -> bool {
        std::fs::metadata(&self.entry)
            .ok()
            .filter(std::fs::Metadata::is_file)
            .is_some_and(|metadata| EntryPin::of(&metadata) == self.entry_pin)
    }

    /// Records the `entrypoint php` again — the live-reload half of
    /// `ADR-0010` §3.
    ///
    /// A `blastit dev` save replaces the file at the pinned path (in place, or
    /// by an atomic `rename`), which is exactly what `verify_entry` refuses:
    /// the record is the boot's, and only a boot may move it. A dev boot whose
    /// watcher is live is the one caller allowed to move it, and it does so by
    /// re-running the boot's declared join under `manifest_dir` with the
    /// reload's own confinement — `resolve_entry`, then `pin_entry` — so a save
    /// cannot widen what the boot decided: a `..` path, a missing file and a
    /// symlink whose target is outside the root are all `Err`, and the caller
    /// keeps the previous pin.
    ///
    /// # Errors
    ///
    /// The sentence naming the route, the declared entry and why it cannot be
    /// pinned now. Whoever sees it emits one `manifest.warning`; the pins that
    /// were already in force stay, so nothing fails open.
    pub fn repin_entry(&mut self, manifest_dir: &Path, declared_entry: &str) -> Result<(), String> {
        let entry = resolve_entry(manifest_dir, declared_entry, &self.route)?;
        let (entry_pin, entry_fd) = pin_entry(&entry, &self.route, declared_entry)?;
        self.entry = entry;
        self.entry_pin = entry_pin;
        self.entry_fd = entry_fd;
        Ok(())
    }
}

/// The `entrypoint php` as the boot recorded it (`ADR-0010` §3).
///
/// `(st_dev, st_ino)` says *which* file, and the pair alone is not enough: a
/// rewrite **in place** — what `cp`, `tar -x` and a deploy script do — keeps the
/// inode and changes only the bytes. `st_size` catches a rewrite that changes
/// length; `st_ctime` catches one that does not **unless it lands inside the
/// same coarse-clock tick (~1–4 ms) as this record** — the documented residual,
/// `docs/security.md` "PHP front controllers" — because the kernel stamps it on
/// every write and on every metadata change, and unlike `st_mtime` no user can
/// set it back (only the clock can). The two together are the content half; the
/// `O_PATH` descriptor held beside them (`PhpBinding::entry_fd`) is the identity
/// half, so a freed inode number cannot be handed back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryPin {
    /// `st_dev` of the recorded file.
    pub dev: u64,
    /// `st_ino` of the recorded file.
    pub ino: u64,
    /// `st_size` at record time.
    pub size: u64,
    /// `st_ctime`, whole seconds.
    pub ctime_s: i64,
    /// `st_ctime`, nanoseconds.
    pub ctime_ns: i64,
}

impl EntryPin {
    /// The record of `metadata` — the same five numbers the boot reads.
    #[must_use]
    pub fn of(metadata: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            size: metadata.size(),
            ctime_s: metadata.ctime(),
            ctime_ns: metadata.ctime_nsec(),
        }
    }
}

/// One PHP slot, as stage 1 knows it: the values [`boot_bindings`](crate::pinning::boot_bindings) builds a
/// binding from, and the values a forked child is described by
/// (`view-crates-architecture` §4.4 D2).
///
/// One `Privileges`/`Filter` per slot, decided by stage 1 — never here, and
/// never in the child, where every `BLASTIT_*` is gone after the `execve`
/// barrier and a mode read there would be forgeable.
#[derive(Debug, Clone)]
pub struct PhpSlot {
    /// The route's name: the child's log prefix and the refusal sentence's
    /// first word.
    pub route: String,
    /// The uid the route runs under.
    pub uid: u32,
    /// The view's private scratch directory: the child's `chdir`, `HOME`,
    /// `TMPDIR`, PHP's `sys_temp_dir` — one value, never two (S6).
    pub dir: PathBuf,
    /// Whether the route's filter keeps `AF_INET`/`AF_INET6` (§7.3), which also
    /// pins `allow_url_fopen` in the INI blob.
    pub egress: bool,
    /// `SCRIPT_NAME`, normalised by the composition root: empty at the root.
    pub script_name: String,
    /// The identity the child keeps: `DropTo(uid)` in production, `Shared` in
    /// `dev`/`check`.
    pub privileges: Privileges,
    /// The filter the child installs: `Seccomp(EmbeddedView { egress })` in
    /// every mode, `Off` only for an explicit `BLASTIT_SECCOMP=0`.
    pub filter: Filter,
}

/// The boot's PHP budgets: the deployment's, not a route's (`ADR-0012` §12.3
/// removed the per-view `workers` keyword, so a file declares none).
#[derive(Debug, Clone, Copy)]
pub struct PhpBootLimits {
    /// The scheduler's wall clock, which `max_execution_time` mirrors.
    pub request_timeout: Duration,
    /// Requests per worker before it retires; `u32::MAX` is "no cap".
    pub max_requests: u32,
    /// The largest request body one worker buffers.
    pub max_body_bytes: usize,
}

impl PhpBootLimits {
    /// `max_execution_time`, in whole seconds: a runaway script bails out as a
    /// contained fatal instead of a stuck worker.
    ///
    /// Clamped at one second: PHP reads the directive as an integer, and a zero
    /// would mean "no limit", which is the opposite of what the boot wants.
    pub(super) fn request_timeout_s(&self) -> u32 {
        let seconds = self.request_timeout.as_secs();
        u32::try_from(seconds).unwrap_or(u32::MAX).max(1)
    }
}
