//! The one way a suite boots the real `blastit` binary and talks to it (ADR-0019
//! point 3).
//!
//! A suite describes a boot with a [`BootCommand`]: the binary, its directory, its
//! arguments, the variables it inherits from the test process by name, and the
//! variables it adds. The environment is cleared first. Two things are always
//! forwarded from the test process: the coverage sink (`LLVM_PROFILE_FILE`) and the
//! lab budgets in `lab.rs` (`BLASTIT_PROBE_TIMEOUT_MS`), so a lab's patience reaches
//! every boot. Nothing else is read here or picked: the suites differ on purpose (a
//! passthrough `PATH` in one, a fixed one in another, a memory watermark in some), so
//! each passes its own.
//!
//! Order of the environment a boot gets, last write wins:
//! 1. the cleared environment;
//! 2. the inherited names and the coverage sink ([`BootCommand::inherit`]);
//! 3. the lab budgets, which overwrite an inherited copy of the same name;
//! 4. the suite's [`BootCommand::env`] calls, in the order given.
//!
//! A lab default ([`lab::Forwarded::from_process_or_lab_default`]) is part of layer 3,
//! not a `.env` call: a process-exported value beats it, and a suite's `.env` beats
//! both. [`BootCommand::new`] adds no default, so a boot that needs one names it.
//!
//! [`BootCommand::spawn`] starts the child as a [`Running`]. Its stdout and stderr
//! are each read to their end on a thread ([`Lines`]), so every wait here is bounded
//! and a failure can print what the boot wrote. Requests go through `views.rs`, the
//! one wire reader, so every suite sends and parses the same bytes.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use blastit_testkit::child::{self, Lines};
use blastit_testkit::wait;

use crate::exec;
use crate::views::{self, Body, Response};

/// The lab budgets a boot is given (`lab.rs`). `node_boot.rs` loads the same file for the
/// Node boots that build their own command, so a suite that includes both loads it twice:
/// the duplicate is the one shared source, compiled once per module path.
#[allow(clippy::duplicate_mod)]
#[path = "lab.rs"]
pub mod lab;
use lab::Forwarded;

/// How long a boot may take to exit after `SIGTERM`, before it is killed.
const GRACE: Duration = Duration::from_secs(15);

/// How often a wait looks at the boot again.
const POLL: Duration = Duration::from_millis(20);

/// A hook that finishes a boot's command after its environment is set.
type Hook = Box<dyn Fn(&mut Command)>;

/// What a boot is started with. A suite builds one, then spawns it.
pub struct BootCommand {
    binary: PathBuf,
    dir: Option<PathBuf>,
    args: Vec<String>,
    inherit: Vec<String>,
    budgets: Forwarded,
    vars: Vec<(String, OsString)>,
    host: String,
    hook: Option<Hook>,
}

impl BootCommand {
    /// A boot of `binary`, inheriting nothing, serving on `127.0.0.1`. The lab budgets
    /// the test process exports are forwarded unless [`BootCommand::budgets`] replaces
    /// them.
    pub fn new(binary: impl AsRef<Path>) -> Self {
        Self {
            binary: binary.as_ref().to_path_buf(),
            dir: None,
            args: Vec::new(),
            inherit: Vec::new(),
            budgets: Forwarded::from_process(),
            vars: Vec::new(),
            host: "127.0.0.1".to_owned(),
            hook: None,
        }
    }

    /// Replaces the lab budgets this boot is given, for a case that names its own (a
    /// probe budget small enough to refuse on a loaded host).
    pub fn budgets(mut self, budgets: Forwarded) -> Self {
        self.budgets = budgets;
        self
    }

    /// Lets the suite finish the command itself, after its environment is set: a
    /// `pre_exec` hook (a seccomp filter, a umask) is the use. Every launch of the
    /// boot runs the hook, so a relaunch is confined the same way.
    pub fn configure(mut self, hook: impl Fn(&mut Command) + 'static) -> Self {
        self.hook = Some(Box::new(hook));
        self
    }

    /// Runs the boot in `dir`.
    pub fn dir(mut self, dir: &Path) -> Self {
        self.dir = Some(dir.to_path_buf());
        self
    }

    /// Appends command-line arguments.
    pub fn args(mut self, args: &[&str]) -> Self {
        self.args.extend(args.iter().map(|arg| (*arg).to_owned()));
        self
    }

    /// Copies each named variable from the test process, when it is set.
    pub fn inherit(mut self, names: &[&str]) -> Self {
        self.inherit
            .extend(names.iter().map(|name| (*name).to_owned()));
        self
    }

    /// Adds one variable to the boot's environment.
    pub fn env(mut self, name: &str, value: impl AsRef<OsStr>) -> Self {
        self.vars
            .push((name.to_owned(), value.as_ref().to_os_string()));
        self
    }

    /// The `Host` the boot's requests name (the default is `127.0.0.1`).
    pub fn host(mut self, host: &str) -> Self {
        self.host = host.to_owned();
        self
    }

    /// Starts the boot, which serves on `port`, and returns it as a [`Running`].
    pub fn spawn(&self, port: u16) -> Running {
        self.try_spawn(port).expect("spawn the blastit binary")
    }

    /// [`BootCommand::spawn`] that returns the spawn error, for a caller that names
    /// its own failure.
    pub fn try_spawn(&self, port: u16) -> io::Result<Running> {
        let child = exec::spawn(&mut self.command())?;
        Ok(Running::new(child, port, self.host.clone()))
    }

    /// Runs the boot to its end, or kills it at `within`, and returns what it wrote.
    /// For a boot that is a run, not a server (the refusals, `check`-like runs).
    pub fn run(&self, within: Duration) -> child::Collected {
        self.run_with_pid(within).1
    }

    /// [`BootCommand::run`] that also returns the child's pid, for a case that names
    /// the process it ran.
    pub fn run_with_pid(&self, within: Duration) -> (u32, child::Collected) {
        let mut child = exec::spawn(&mut self.command()).expect("spawn the blastit binary");
        let pid = child.id();
        (pid, child::collect(&mut child, within))
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.binary);
        command
            .args(&self.args)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = &self.dir {
            command.current_dir(dir);
        }
        let names: Vec<&str> = self.inherit.iter().map(String::as_str).collect();
        exec::inherit(&mut command, &names);
        self.budgets.apply(&mut command);
        for (name, value) in &self.vars {
            command.env(name, value);
        }
        if let Some(hook) = &self.hook {
            hook(&mut command);
        }
        command
    }
}

/// A started boot: the child, and both of its streams as they arrive.
pub struct Running {
    /// The child. A caller that waits on it uses `blastit_testkit::child`.
    pub child: Child,
    /// The loopback port the boot serves on.
    pub port: u16,
    host: String,
    stdout: Lines,
    stderr: Lines,
}

impl Running {
    fn new(mut child: Child, port: u16, host: String) -> Self {
        let stdout = Lines::capture(child.stdout.take().expect("stdout is piped"));
        let stderr = Lines::capture(child.stderr.take().expect("stderr is piped"));
        Self {
            child,
            port,
            host,
            stdout,
            stderr,
        }
    }

    /// Every complete line stdout has produced so far.
    pub fn stdout_lines(&self) -> Vec<String> {
        lines_of(&self.stdout)
    }

    /// Stdout so far, one line per line of the boot.
    pub fn stdout_text(&self) -> String {
        self.stdout_lines().join("\n")
    }

    /// Stderr so far, one line per line of the boot.
    pub fn stderr_text(&self) -> String {
        lines_of(&self.stderr).join("\n")
    }

    /// Stdout and stderr, labelled, for a failure's message.
    pub fn transcript(&self) -> String {
        format!(
            "stdout:\n{}\nstderr:\n{}",
            self.stdout_text(),
            self.stderr_text()
        )
    }

    /// Every event of the given name that stdout has produced, parsed.
    pub fn events(&self, name: &str) -> Vec<serde_json::Value> {
        self.stdout_lines()
            .iter()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|value| value["event"].as_str() == Some(name))
            .collect()
    }

    /// Waits, for up to the shared patience per stream, for both readers to reach the
    /// end of the output, so the transcript is complete once the boot has exited. A
    /// reader returns at end of file, so the bound only costs time when a grandchild
    /// keeps a pipe open.
    pub fn drain_readers(&self) {
        self.stdout.finish(wait::PATIENCE);
        self.stderr.finish(wait::PATIENCE);
    }

    /// Waits up to `within` for a line that is the event `name` on either stream, in
    /// its JSON or its pretty form, and returns that line. `Err` is the boot's exit with
    /// its output, or its silence past `within`.
    pub fn wait_event(&mut self, name: &str, within: Duration) -> Result<String, String> {
        self.await_event(name, within, true)
    }

    /// [`Running::wait_event`] for an event that the boot writes on stdout only.
    pub fn wait_event_on_stdout(&mut self, name: &str, within: Duration) -> Result<String, String> {
        self.await_event(name, within, false)
    }

    /// The one loop both event waits share: `stderr_too` decides whether stderr counts.
    fn await_event(
        &mut self,
        name: &str,
        within: Duration,
        stderr_too: bool,
    ) -> Result<String, String> {
        let deadline = Instant::now() + within;
        loop {
            if let Some(line) = self.event_line(name, stderr_too) {
                return Ok(line);
            }
            if let Ok(Some(status)) = self.child.try_wait() {
                self.drain_readers();
                return self.event_line(name, stderr_too).ok_or_else(|| {
                    format!(
                        "the boot exited with {status} before `{name}`\n{}",
                        self.transcript()
                    )
                });
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "the boot was not `{name}` within {within:?}\n{}",
                    self.transcript()
                ));
            }
            sleep(POLL);
        }
    }

    /// Waits up to the shared patience for stdout to contain `needle`, and reports
    /// whether it did.
    pub fn wait_for_event(&self, needle: &str) -> bool {
        let deadline = Instant::now() + wait::PATIENCE;
        loop {
            if self.stdout.text().contains(needle) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            sleep(POLL);
        }
    }

    /// Polls `GET target` until an answer that `accept` takes arrives, and returns
    /// it. An exit or the `within` deadline ends the boot, and `Err` is its output.
    pub fn wait_answer(
        &mut self,
        target: &str,
        within: Duration,
        accept: impl Fn(&Response) -> bool,
    ) -> Result<Response, String> {
        let deadline = Instant::now() + within;
        loop {
            // A probe may not outlive the deadline: its read is capped at the time left
            // (and at the shared request timeout), and a zero bound is refused by the socket.
            let left = deadline.saturating_duration_since(Instant::now());
            let read = views::REQUEST_TIMEOUT
                .min(left)
                .max(Duration::from_millis(1));
            if let Some(reply) = self
                .send_within("GET", target, &[], read)
                .filter(|reply| accept(reply))
            {
                return Ok(reply);
            }
            let exited = matches!(self.child.try_wait(), Ok(Some(_)));
            if exited || Instant::now() >= deadline {
                self.terminate();
                return Err(self.transcript());
            }
            sleep(POLL);
        }
    }

    /// Sends `signal` to the boot. Only a boot not yet reaped may be signalled: a
    /// reaped pid can name another process by now.
    pub fn signal(&self, signal: i32) {
        let pid = self.child.id();
        // SAFETY: `kill` takes a pid and a signal and touches no memory. The pid is this
        // boot's own child, which no wait of this struct has reaped.
        let sent = unsafe { libc::kill(pid as i32, signal) };
        assert_eq!(
            sent,
            0,
            "signal {signal} to pid {pid}: {}",
            std::io::Error::last_os_error()
        );
    }

    /// `SIGTERM` to the boot, the operator's stop, without a wait: a production boot
    /// drains its open websockets before it exits.
    pub fn sigterm(&self) {
        self.signal(libc::SIGTERM);
    }

    /// Stops the boot: `SIGTERM`, a bounded wait, then `SIGKILL`, and reaps it. Returns
    /// its status, or `None` when that final wait fails.
    pub fn terminate(&mut self) -> Option<ExitStatus> {
        self.terminate_within(GRACE)
    }

    /// [`Running::terminate`] with the caller's own `grace` before the `SIGKILL`.
    pub fn terminate_within(&mut self, grace: Duration) -> Option<ExitStatus> {
        let status = child::terminate(&mut self.child, grace);
        self.drain_readers();
        status
    }

    /// `SIGKILL` to the boot, reaped at once: for a boot that is not asked to stop.
    pub fn kill(&mut self) -> Option<ExitStatus> {
        let _ = self.child.kill();
        let status = child::wait_or_kill(&mut self.child, wait::PATIENCE);
        self.drain_readers();
        status
    }

    /// One request, which must be answered. `headers` are the caller's own, so a leg
    /// can say what it likes.
    pub fn request(&self, method: &str, target: &str, headers: &[(&str, &str)]) -> Response {
        self.send(method, target, headers)
            .unwrap_or_else(|| panic!("no answer for {method} {target}:\n{}", self.transcript()))
    }

    /// `GET target`, which must be answered.
    pub fn get(&self, target: &str) -> Response {
        self.request("GET", target, &[])
    }

    /// One request on a fresh connection, or `None` while the boot does not answer.
    fn send(&self, method: &str, target: &str, headers: &[(&str, &str)]) -> Option<Response> {
        self.send_within(method, target, headers, views::REQUEST_TIMEOUT)
    }

    /// [`Running::send`] with the answer read for at most `read`.
    fn send_within(
        &self,
        method: &str,
        target: &str,
        headers: &[(&str, &str)],
        read: Duration,
    ) -> Option<Response> {
        let wire = views::frame(&self.host, method, target, headers, Body::Empty);
        views::round_trip(self.port, &wire, read)
    }

    /// The first line of stdout (and of stderr, when `stderr_too`) that is the event `name`.
    fn event_line(&self, name: &str, stderr_too: bool) -> Option<String> {
        let json = format!("\"event\":\"{name}\"");
        let pretty = format!("INFO  {name}");
        let stderr = if stderr_too {
            lines_of(&self.stderr)
        } else {
            Vec::new()
        };
        self.stdout_lines()
            .into_iter()
            .chain(stderr)
            .find(|line| line.contains(&json) || line.contains(&pretty))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = child::wait_or_kill(&mut self.child, wait::PATIENCE);
    }
}

/// The complete lines a reader holds, as owned strings.
fn lines_of(lines: &Lines) -> Vec<String> {
    lines.text().lines().map(str::to_owned).collect()
}
