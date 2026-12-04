//! Lifecycle records: the payload of `boot`, `ready` and `shutdown`, and the
//! `manifest.warning` a boot can raise while it validates the manifest.

use std::collections::BTreeMap;

/// Payload of the `boot`, `ready` and `shutdown` events (§8.1).
///
/// `outputs` is the caller's contract: the *names* of the environment
/// variables each proxy renders for the app, never their values. A value is
/// the secret the proxy exists to hide (§5), so it must not reach this type;
/// the names alone are what lets an operator line the log up with the
/// manifest.
///
/// The memory fields (`immortalize`, `immortalize_reason`, `immortalized`,
/// `immortalize_ms`, `mem_total`, `mem_used`, `max_view_processes`) are the
/// preload phase of §4 and §8 Sizing: whether the heap was immortalised and why
/// not when it was not, how much of it was (§9.2 #7), and how the view process
/// cap was derived from the machine's memory (§8). They are counts, byte
/// figures and interpreter names, never content.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Lifecycle {
    pub(crate) stage: Option<String>,
    pub(crate) routes: Option<u32>,
    pub(crate) workers: Option<u32>,
    pub(crate) duration_ms: Option<f64>,
    pub(crate) seccomp: Option<bool>,
    pub(crate) privilege: Option<String>,
    /// The build the `preload` `boot` event reports (`R23`).
    ///
    /// Only the `preload` `boot` carries it: the version of the binary that is
    /// about to serve. Every other lifecycle event leaves it `None`, so the line
    /// is the one place a log reader can learn which build a deployment runs.
    pub(crate) build: Option<String>,
    pub(crate) capabilities: Vec<String>,
    pub(crate) bounding_set: Option<bool>,
    pub(crate) immortalize: Option<bool>,
    pub(crate) immortalize_reason: Option<String>,
    pub(crate) immortalized: Option<u64>,
    pub(crate) immortalize_ms: Option<f64>,
    pub(crate) mem_total: Option<u64>,
    pub(crate) mem_used: Option<u64>,
    pub(crate) max_view_processes: Option<u32>,
    pub(crate) outputs: BTreeMap<String, Vec<String>>,
    pub(crate) preset: Option<String>,
    pub(crate) preset_settings: BTreeMap<String, String>,
    pub(crate) preset_overridden: Vec<String>,
}

impl Lifecycle {
    /// Sets the phase name.
    #[must_use]
    pub fn with_stage(mut self, stage: impl Into<String>) -> Self {
        self.stage = Some(stage.into());
        self
    }

    /// Sets the route count.
    #[must_use]
    pub fn with_routes(mut self, routes: u32) -> Self {
        self.routes = Some(routes);
        self
    }

    /// Sets the worker budget.
    #[must_use]
    pub fn with_workers(mut self, workers: u32) -> Self {
        self.workers = Some(workers);
        self
    }

    /// Sets the phase duration, in milliseconds.
    #[must_use]
    pub fn with_duration_ms(mut self, duration_ms: f64) -> Self {
        self.duration_ms = Some(duration_ms);
        self
    }

    /// Whether the §7.3 seccomp filters are on.
    ///
    /// The `boot` event carries this: a booted server with the filters off
    /// looks exactly like one with them on from the outside, and the log is
    /// where an operator sees it.
    #[must_use]
    pub fn with_seccomp(mut self, seccomp: bool) -> Self {
        self.seccomp = Some(seccomp);
        self
    }

    /// Sets the privilege mode init itself runs in: `root` or `capabilities`
    /// (D6).
    ///
    /// A server started as an unprivileged user holding a few capabilities
    /// looks exactly like one started as root from the outside, and the two
    /// have different failure modes when a platform forgets a capability — so
    /// which one is in force belongs in the log, next to `seccomp` and for the
    /// same reason.
    #[must_use]
    pub fn with_privilege(mut self, privilege: impl Into<String>) -> Self {
        self.privilege = Some(privilege.into());
        self
    }

    /// Sets the build string the `preload` `boot` event reports (`R23`).
    ///
    /// `build` is blastit's own version (`env!("CARGO_PKG_VERSION")` in the
    /// crate that constructs the event), never a value from the environment.
    /// Only the `preload` `Boot` event is built with it; `stage0`, `config`,
    /// `ready` and `shutdown` leave it out, so a reader can point at exactly one
    /// line to learn which build is running.
    #[must_use]
    pub fn with_build(mut self, build: impl Into<String>) -> Self {
        self.build = Some(build.into());
        self
    }

    /// Records that the process holds the capability `name` (D6).
    ///
    /// A capability *name* (`cap_setuid`), never a value: this is a list of the
    /// fixed names the kernel defines.
    #[must_use]
    pub fn with_capability(mut self, name: impl Into<String>) -> Self {
        self.capabilities.push(name.into());
        self
    }

    /// Whether the children's **bounding** capability set is emptied (D6, M1).
    ///
    /// `false` means `cap_setpcap` was not held: every other set is still
    /// cleared on the way down, and `no_new_privs` still stops an `execve` from
    /// granting what the bounding set allows, so the boot runs and says so
    /// rather than refusing.
    #[must_use]
    pub fn with_bounding_set(mut self, dropped: bool) -> Self {
        self.bounding_set = Some(dropped);
        self
    }

    /// Sets whether §9.2 #7's pass ran at all, which the preload `boot` event
    /// reports as `on` or `off`.
    ///
    /// The pass is skipped on an interpreter where its marker is unsafe or
    /// unknown ([`Self::with_immortalize_reason`]), and a skipped pass looks
    /// exactly like a run that marked nothing from the outside.
    #[must_use]
    pub fn with_immortalize(mut self, immortalize: bool) -> Self {
        self.immortalize = Some(immortalize);
        self
    }

    /// Sets why §9.2 #7's pass was skipped (§9.2 #7).
    ///
    /// The reason names the interpreter or the setting that turned it off; it
    /// is a sentence built by blastit, never a value from the environment.
    #[must_use]
    pub fn with_immortalize_reason(mut self, reason: impl Into<String>) -> Self {
        self.immortalize_reason = Some(reason.into());
        self
    }

    /// Sets how many heap objects were made immortal (§9.2 #7).
    #[must_use]
    pub fn with_immortalized(mut self, objects: u64) -> Self {
        self.immortalized = Some(objects);
        self
    }

    /// Sets how long the immortalisation pass took, in milliseconds (§9.2 #7).
    #[must_use]
    pub fn with_immortalize_ms(mut self, immortalize_ms: f64) -> Self {
        self.immortalize_ms = Some(immortalize_ms);
        self
    }

    /// Sets the machine's total memory, in bytes (§8 Sizing).
    #[must_use]
    pub fn with_mem_total(mut self, mem_total: u64) -> Self {
        self.mem_total = Some(mem_total);
        self
    }

    /// Sets the memory in use when the cap was derived, in bytes (§8 Sizing).
    #[must_use]
    pub fn with_mem_used(mut self, mem_used: u64) -> Self {
        self.mem_used = Some(mem_used);
        self
    }

    /// Sets the live view process cap in force (§8 Sizing).
    #[must_use]
    pub fn with_max_view_processes(mut self, cap: u32) -> Self {
        self.max_view_processes = Some(cap);
        self
    }

    /// Records that proxy `proxy` will see an output variable called `name`.
    ///
    /// `name` is the variable *name*; passing the rendered value instead would
    /// put a secret on stdout.
    #[must_use]
    pub fn with_output(mut self, proxy: impl Into<String>, name: impl Into<String>) -> Self {
        self.outputs
            .entry(proxy.into())
            .or_default()
            .push(name.into());
        self
    }

    /// Names the configuration preset in force (E1).
    ///
    /// A `boot` event with no preset set says so in the encoder: the preset is
    /// `null`, not absent, so an operator never has to tell "no preset" from
    /// "this build does not know about presets".
    #[must_use]
    pub fn with_preset(mut self, preset: impl Into<String>) -> Self {
        self.preset = Some(preset.into());
        self
    }

    /// Records that the preset supplied the setting `name` (E1).
    ///
    /// `value` is the preset's own value — blastit's, not the operator's — and
    /// the *name* is the `BLASTIT_*` variable it would have been set by. The
    /// pair is what §8.1's "which values the boot decided" needs; the value an
    /// explicit variable replaced it with is never reported.
    #[must_use]
    pub fn with_preset_setting(
        mut self,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        self.preset_settings.insert(name.into(), value.into());
        self
    }

    /// Records that an explicit variable overrode what the preset supplied
    /// (E1).
    ///
    /// The *name* only: the value came from the environment, and §8.1 keeps
    /// environment values out of the log.
    #[must_use]
    pub fn with_preset_override(mut self, name: impl Into<String>) -> Self {
        self.preset_overridden.push(name.into());
        self
    }

    /// Named phase, for example `preload` or `drain`.
    pub fn stage(&self) -> Option<&str> {
        self.stage.as_deref()
    }

    /// Number of routes in the manifest.
    pub fn routes(&self) -> Option<u32> {
        self.routes
    }

    /// Size of the global worker budget.
    pub fn workers(&self) -> Option<u32> {
        self.workers
    }

    /// How long the phase took, in milliseconds.
    pub fn duration_ms(&self) -> Option<f64> {
        self.duration_ms
    }

    /// Whether the §7.3 seccomp filters are on, when the event says.
    pub fn seccomp(&self) -> Option<bool> {
        self.seccomp
    }

    /// `root` or `capabilities`: the mode init runs in, when the event says
    /// (D6).
    pub fn privilege(&self) -> Option<&str> {
        self.privilege.as_deref()
    }

    /// The build the `preload` `boot` event reports, when this is that event
    /// (`R23`).
    pub fn build(&self) -> Option<&str> {
        self.build.as_deref()
    }

    /// The capability names the process holds, `cap_...`; empty in root mode
    /// (D6).
    pub fn capabilities(&self) -> &[String] {
        &self.capabilities
    }

    /// Whether the children's bounding set is emptied, when the event says
    /// (D6, M1).
    pub fn bounding_set(&self) -> Option<bool> {
        self.bounding_set
    }

    /// Whether §9.2 #7's pass ran, when the event says.
    pub fn immortalize(&self) -> Option<bool> {
        self.immortalize
    }

    /// Why §9.2 #7's pass was skipped, when it was.
    pub fn immortalize_reason(&self) -> Option<&str> {
        self.immortalize_reason.as_deref()
    }

    /// How many heap objects were made immortal, when the phase did that.
    pub fn immortalized(&self) -> Option<u64> {
        self.immortalized
    }

    /// How long the immortalisation pass took, in milliseconds.
    pub fn immortalize_ms(&self) -> Option<f64> {
        self.immortalize_ms
    }

    /// The machine's total memory, in bytes.
    pub fn mem_total(&self) -> Option<u64> {
        self.mem_total
    }

    /// The memory in use when the view cap was derived, in bytes.
    pub fn mem_used(&self) -> Option<u64> {
        self.mem_used
    }

    /// The live view process cap in force, when it is known.
    pub fn max_view_processes(&self) -> Option<u32> {
        self.max_view_processes
    }

    /// Output variable names per proxy; never values.
    pub fn outputs(&self) -> &BTreeMap<String, Vec<String>> {
        &self.outputs
    }

    /// The preset in force, when one is (E1).
    pub fn preset(&self) -> Option<&str> {
        self.preset.as_deref()
    }

    /// The settings the preset supplied and the values it gave them: the
    /// `BLASTIT_*` variable name to the preset's own value (E1).
    ///
    /// Only the ones still in force: a setting an explicit variable overrode is
    /// in [`Self::preset_overridden`] instead.
    pub fn preset_settings(&self) -> &BTreeMap<String, String> {
        &self.preset_settings
    }

    /// The variables that overrode what the preset supplied, by name (E1).
    pub fn preset_overridden(&self) -> &[String] {
        &self.preset_overridden
    }
}

/// A problem found while validating the manifest (§8.1 `manifest.warning`).
#[derive(Debug, Clone, PartialEq)]
pub struct ManifestWarning {
    pub(crate) message: String,
}

impl ManifestWarning {
    /// A warning record.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// The warning text, for example an unattached group.
    pub fn message(&self) -> &str {
        &self.message
    }
}
