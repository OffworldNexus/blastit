//! The PHP worker's configuration and its refusals: [`PhpRuntimeConfig`] is the
//! one value a worker is built from, [`PhpError`] is why it could not start.

use std::path::PathBuf;

use blastit_php_sapi::LoadError;

use crate::pinning::{EntryPin, PhpBinding};

/// What a PHP view process is told about itself; fixed for its lifetime.
///
/// Built by [`PhpRuntimeConfig::new`] from one [`PhpBinding`], so the worker's
/// view of the slot cannot drift from the descriptors and the record the boot
/// verified.
#[derive(Debug, Clone)]
pub struct PhpRuntimeConfig {
    /// The route whose entry is pinned, for the refusal sentence.
    pub route: String,
    /// Absolute path of the script `SCRIPT_FILENAME` is pinned to — the path
    /// `entrypoint php` resolved to. Never request-derived (ADR-0010 §2).
    pub entry: PathBuf,
    /// The application root PHP sees as `DOCUMENT_ROOT` and `open_basedir`.
    pub document_root: PathBuf,
    /// The route's mount point, reported as `SCRIPT_NAME`; empty at the root.
    pub script_name: String,
    /// The `ZEND_INI_SYSTEM` blob [`blastit_php_sapi::IniPolicy`] rendered.
    pub ini: String,
    /// The view's private scratch directory (`open_basedir` allows it too;
    /// it is the process's `HOME`/`TMPDIR` and PHP's `sys_temp_dir`).
    pub view_tmp: PathBuf,
    /// Requests this process serves before it retires (`max_requests`).
    pub max_requests: u32,
    /// The largest request body this worker buffers, in bytes.
    ///
    /// The same number the route's INI pins as `post_max_size` / upload size.
    /// The C ABI takes one `body` slice, so the whole body is buffered before
    /// `php_request_startup`; without this cap a client could make one worker
    /// allocate without bound (the scheduler's own body limit is the first
    /// line, this is the worker's).
    pub max_body_bytes: usize,
    /// The record of the resolved `entry` the boot took (`ADR-0010` §3):
    /// `(st_dev, st_ino)` plus the size/ctime content half, checked once at
    /// load and again before every request.
    ///
    /// Set by the boot and **required**: the pin is re-checked inside the runtime only,
    /// so a value that could be left unset would be a fail-open seam. Nothing
    /// reads it back out — the check is [`super::runtime::PhpEmbedRuntime`]'s.
    pub(super) pin: EntryPin,
}

impl PhpRuntimeConfig {
    /// The worker's configuration for one PHP slot.
    ///
    /// Everything the worker is told about itself comes from the binding the
    /// boot verified — the two pinned descriptors, the resolved entry, the INI
    /// blob, the scratch directory and the two budgets — plus the mount point
    /// the composition root normalised and the entry's record.
    ///
    /// `pin` is a required argument rather than a field read back out of
    /// `binding`, because that is the value the check is about: a runtime built
    /// without one would run whatever is at `SCRIPT_FILENAME` now
    /// (`ADR-0016` decision 2).
    #[must_use]
    pub fn new(binding: &PhpBinding, script_name: String, pin: EntryPin) -> Self {
        Self {
            route: binding.route.clone(),
            entry: binding.entry.clone(),
            document_root: binding.document_root.clone(),
            script_name,
            ini: binding.ini.clone(),
            view_tmp: binding.view_tmp.clone(),
            max_requests: binding.max_requests,
            max_body_bytes: binding.max_body_bytes,
            pin,
        }
    }

    /// Refuses a configuration the worker could not serve, at boot.
    ///
    /// # Errors
    ///
    /// A message naming the field and the fix — never a secret. Everything here
    /// would otherwise become a first-request fault, and the rule is that a PHP
    /// worker fails at boot or not at all.
    pub fn validate(&self) -> Result<(), String> {
        if !self.entry.is_absolute() {
            return Err(format!(
                "entry {} must be an absolute path (the path `entrypoint php` resolved to)",
                self.entry.display()
            ));
        }
        if !self.entry.is_file() {
            return Err(format!(
                "entry {} is not a file: SCRIPT_FILENAME is pinned to it",
                self.entry.display()
            ));
        }
        if !self.document_root.is_absolute() || !self.document_root.is_dir() {
            return Err(format!(
                "the application root {} must be an existing absolute directory",
                self.document_root.display()
            ));
        }
        if !self.view_tmp.is_absolute() || !self.view_tmp.is_dir() {
            return Err(format!(
                "view_tmp {} must be an existing absolute directory: it is the worker's \
                 HOME, TMPDIR and PHP's sys_temp_dir",
                self.view_tmp.display()
            ));
        }
        if !self.script_name.is_empty()
            && (!self.script_name.starts_with('/') || self.script_name.ends_with('/'))
        {
            return Err(format!(
                "script_name {:?} must be empty or a mount point like \"/app\"",
                self.script_name
            ));
        }
        if self.ini.is_empty() {
            return Err(
                "the INI lockdown is empty; render it with IniPolicy::new() instead of \
                 inheriting the host's php.ini"
                    .to_string(),
            );
        }
        if self.max_requests == 0 {
            return Err("max_requests must be at least 1".to_string());
        }
        if self.max_body_bytes == 0 {
            return Err(
                "max_body_bytes must be at least 1: the worker buffers the whole body \
                 before PHP runs"
                    .to_string(),
            );
        }
        Ok(())
    }
}

/// Why a worker could not start. Every variant is a boot refusal, never a
/// degraded request.
#[derive(Debug, thiserror::Error)]
pub enum PhpError {
    /// The route's configuration cannot be served.
    #[error("invalid PHP route configuration: {0}")]
    Config(String),

    /// The `libphp`/shim load was refused (see [`LoadError`]).
    #[error(transparent)]
    Load(#[from] LoadError),
}
