//! What every `libphp` child of a boot runs after its fork (`ADR-0010` §3), spelled once for
//! the boot probe ([`crate::probe`]) and a save's compile check ([`crate::lint`]) so both are
//! contained alike, and the one compile-only check of an entry both of them ask for
//! (`blastit_php_compile_check`, through [`blastit_php_sapi::Loaded::check_entry`]).

use std::path::Path;

use blastit_php_sapi::{EntryCheck, Loaded, SharedObject, Sink};
use blastit_sys::child::ChildPlan;

use crate::pinning::PhpBinding;
use crate::spawn::set_view_environment;

/// Why a contained child stopped before its work answered.
pub(crate) enum LoadFailure {
    /// The child could not be contained, or the pair did not load or start: its own sentence.
    Failed(String),
    /// The engine refused the entry: its messages, one line, the entry named by its own path.
    Entry(String),
}

/// The child's `enter` (its group, identity, filter and mask, all in `plan`), `HOME`/`TMPDIR`,
/// then the pinned pair loaded and started, `work` on the running module, and the module shut
/// down again.
///
/// [`Loaded::load`] is the ABI check and the minor check, so a pair that disagrees never reaches
/// `worker_init`; `worker_init` is what proves the module and the INI lockdown start on this
/// host. `work` runs between `worker_init` and `worker_shutdown`, the only window in which PHP's
/// own globals (the `php.ini` it opened) are meaningful.
pub(crate) fn run_contained<T>(
    plan: ChildPlan,
    binding: &PhpBinding,
    work: impl FnOnce(&mut Loaded) -> Result<T, LoadFailure>,
) -> Result<T, LoadFailure> {
    blastit_sys::child::enter(plan).map_err(LoadFailure::Failed)?;
    set_view_environment(&binding.view_tmp)
        .map_err(|err| LoadFailure::Failed(format!("HOME/TMPDIR: {err}")))?;
    let mut loaded = Loaded::load(
        SharedObject::Fd(binding.libphp.as_raw_fd()),
        SharedObject::Fd(binding.shim.as_raw_fd()),
    )
    .map_err(|err| LoadFailure::Failed(err.to_string()))?;
    loaded
        .worker_init(&binding.ini, &binding.view_tmp)
        .map_err(|err| LoadFailure::Failed(err.to_string()))?;
    let answer = work(&mut loaded);
    loaded.worker_shutdown();
    answer
}

/// Compiles the file at `path` without running it: nothing in it runs, no top-level statement
/// and no include. `Ok` is [`EntryCheck::Compiles`] or [`EntryCheck::Unchecked`] (a shim that
/// predates the check); a file the engine refuses is [`LoadFailure::Entry`] with the engine's
/// own words, where `path` is named as `entry` (the boot compiles a pinned `/proc/self/fd/N`).
pub(crate) fn compile_entry(
    loaded: &Loaded,
    path: &Path,
    entry: &Path,
) -> Result<EntryCheck, LoadFailure> {
    let mut messages = EngineMessages::default();
    match loaded.check_entry(path, &mut messages) {
        Ok(EntryCheck::Broken) => {
            Err(LoadFailure::Entry(messages.0.join(" ").replace(
                &path.display().to_string(),
                &entry.display().to_string(),
            )))
        }
        Ok(checked) => Ok(checked),
        Err(err) => Err(LoadFailure::Failed(format!(
            "the entry could not be checked: {err}"
        ))),
    }
}

/// The engine's own messages for one entry, from the shim's log callback.
#[derive(Default)]
struct EngineMessages(Vec<String>);

impl Sink for EngineMessages {
    // The entry check writes no output and no headers; a head or a body is the
    // engine doing something a compile never does, so it aborts.
    fn head(&mut self, _status: i32, _name: Option<&[u8]>, _value: &[u8]) -> bool {
        false
    }

    fn body(&mut self, _data: &[u8]) -> bool {
        false
    }

    fn log(&mut self, _level: i32, line: &str) {
        self.0.push(line.to_owned());
    }
}
