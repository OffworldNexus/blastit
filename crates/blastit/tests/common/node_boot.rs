//! The `blastit dev` boots every Node leg shares: the Nodes under test, a boot that
//! stops on drop, and the request a Node leg writes to it.
//!
//! Node resolution is the one `ADR-0018` §4 names: `BLASTIT_NODE` names the one Node,
//! otherwise the newest `~/.nvm` install of each tested major, otherwise `node` on
//! `PATH`, and a Node under 22 is refused by name. The project copies a leg boots are
//! made in `node_app.rs` and re-exported here. The wire is `views.rs` (`frame`,
//! `round_trip`, `parse`, `dechunk`); what this module adds is the request a Node leg
//! writes: a `Host` that names the boot's port, because SvelteKit's form-origin check
//! compares the `Origin` with that URL, and a chunked body framed on the wire when a leg
//! asks for it. A boot that lost its port to another process retries on a fresh one
//! (`ports.rs`, `boot_on_free_port`). [`Boot::on_each_node`] is the loop the legs share:
//! one boot at a time, on each Node under test.

#![allow(dead_code)] // each suite uses its own subset of these helpers

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};

use crate::ports::{boot_on_ports, free_port, lost_the_port};
use crate::views::{self, Body, Response};

/// The project copies (`node_app.rs`).
#[path = "node_app.rs"]
mod node_app;

/// The lab budgets and their default (`lab.rs`), which a Node boot forwards too. The
/// facade (`boot.rs`) loads the same file, and a suite that includes both loads it twice.
#[allow(clippy::duplicate_mod)]
#[path = "lab.rs"]
pub mod lab;

/// Which Nodes the legs run on (`nodes.rs`).
#[cfg(feature = "node")]
#[path = "nodes.rs"]
mod nodes;
#[cfg(feature = "node")]
#[allow(unused_imports)]
// root legs use the candidates and the probe; the rest take `nodes_under_test`
pub use nodes::{NodeUnderTest, node_candidates, nodes_under_test, probe_node};

// Each suite re-uses a different subset of these (the websocket legs use `prepared_app`
// and `plain_project`; the dev and prod legs use `Served`), so each may be unused.
#[allow(unused_imports)]
#[cfg(any(feature = "python", feature = "php"))]
pub use node_app::plain_project;
#[allow(unused_imports)]
#[cfg(feature = "node")]
pub use node_app::{
    APPS, SVELTEKIT_SCAFFOLD, Served, copy_tree, node_path, npm, prepared_app, prepared_in_folder,
    prepared_monorepo, prepared_served, prepared_vite_major, remove_tree, restore_vite_major,
    vite_served, write_project, write_vite_dev_blastfile,
};

/// A Node handler for a busy-view leg (`e2e_node_dev_queue_wait`, and the production twin in
/// `e2e_prod_refusals`): `/slow` holds the view's only worker for five seconds, and every
/// other path answers at once with `fast`.
pub const BUSY_HANDLER: &str = r#"export default {
  fetch: async (request) => {
    const slow = request.url.endsWith('/slow')
    if (slow) {
      await new Promise((resolve) => setTimeout(resolve, 5000))
    }
    return new Response(slow ? 'slow' : 'fast', { headers: { 'content-type': 'text/plain' } })
  },
};
"#;

/// The binary cargo built for the suite that includes this module.
pub const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// How long one request of a Node leg may wait for its answer. A first answer can
/// wait out a cold start of the app, so this is longer than the shared client's.
pub const READ: Duration = Duration::from_secs(60);

/// How long one poll of a starting boot may wait for its answer. A poll that gets
/// no answer is retried, so this only needs to outlast one slow answer.
const POLL_READ: Duration = Duration::from_secs(20);

/// A directory under this run's target temp dir.
fn target_tmp(sub: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(sub)
}

/// Runs `body` against a `blastit dev` boot of one fresh project on each Node under
/// test, one boot at a time. The project is prepared once and shared by the boots.
#[cfg(feature = "node")]
pub fn for_each_node(
    fixture: &str,
    test: &str,
    blastfile: &str,
    files: &[(&str, &str)],
    body: impl Fn(&Boot, &NodeUnderTest),
) {
    for_each_node_env(fixture, test, blastfile, files, &[], body);
}

/// [`for_each_node`] with `extra` added to each boot's environment, such as the
/// `BLASTIT_FRAME_MAX` a malformed-traffic leg sets.
#[cfg(feature = "node")]
pub fn for_each_node_env(
    fixture: &str,
    test: &str,
    blastfile: &str,
    files: &[(&str, &str)],
    extra: &[(&str, &str)],
    body: impl Fn(&Boot, &NodeUnderTest),
) {
    let nodes = nodes_under_test();
    let project = prepared_app(fixture, test, &nodes[0], blastfile, files);
    let spec = BootSpec {
        tag: test,
        env: extra,
        args: &[],
        ready: "/",
    };
    Boot::on_each_node(&nodes, &project, &spec, |_| {}, body);
}

/// One Node leg's app: what it is, how it is prepared, and what its boots add to
/// `BLASTIT_NODE`.
#[cfg(feature = "node")]
pub struct Leg<'a> {
    /// The app's directory name under `e2e/apps/node`.
    pub app: &'a str,
    /// The test's name: it names the app's copy and the boots' logs.
    pub test: &'a str,
    /// How the project is prepared (see [`Served`]).
    pub served: Served,
    /// Extra environment on each boot, such as the dev legs' test credential.
    pub env: &'a [(&'a str, &'a str)],
    /// The serve path (the production SvelteKit leg): `Some(line)` drops the project's
    /// Vite config, so `bind` picks the built handler, and each boot waits until its
    /// log names `line`, the line a view writes before it serves.
    pub serve: Option<&'a str>,
}

/// Runs `body` against a boot of `leg`'s app on each Node under test, one boot at a
/// time. `restore` runs on the project before each boot (the dev legs put their
/// fixture back between boots, when no watcher is live). The project is prepared
/// once and shared by the boots.
#[cfg(feature = "node")]
pub fn for_each_leg(leg: &Leg, restore: impl Fn(&Path), body: impl Fn(&Boot, &str)) {
    let nodes = nodes_under_test();
    let project = prepared_served(leg.served, leg.app, leg.test, &nodes[0]);
    if leg.serve.is_some() {
        // The scaffold's Vite config is `vite.config.ts` (see `vite-scaffolds.md`).
        fs::remove_file(project.join("vite.config.ts"))
            .expect("drop the Vite config: this leg is the serve path");
    }
    let tag = format!("{}-{}", leg.app, leg.test);
    let spec = BootSpec {
        tag: &tag,
        env: leg.env,
        args: &[],
        ready: "/",
    };
    // Before each boot the project is put back (`restore`), and a Vite-served dev leg gets
    // the Blastfile with no entrypoint (`vite_served`).
    let before = |dir: &Path| {
        restore(dir);
        if leg.served == Served::FromSource && vite_served(leg.app) {
            write_vite_dev_blastfile(dir, leg.app);
        }
    };
    Boot::on_each_node(&nodes, &project, &spec, before, |boot, node| {
        if let Some(line) = leg.serve {
            // A view writes its boot line before it serves, but the line reaches the
            // boot's log a moment later, so the wait is on the line itself.
            boot.await_log(line, Duration::from_secs(10), &node.version);
        }
        // The boot is torn down when `boot` drops, before the next Node starts.
        body(boot, &node.version);
    });
}

/// What one Node's boot of a project is, for [`Boot::on_each_node`]: the stem of its
/// log directory (`{tag}-{version}`), the environment added to `BLASTIT_NODE`, the
/// flags it starts with, and the path it waits on before the body runs.
pub struct BootSpec<'a> {
    pub tag: &'a str,
    pub env: &'a [(&'a str, &'a str)],
    pub args: &'a [&'a str],
    pub ready: &'a str,
}

/// `blastit dev` on `project` for a run that must refuse the boot, and returns its
/// output once it exits. `budgets` are the lab budgets the case states (a
/// [`lab::Forwarded::from_pairs`] over `LAB_BUDGETS`), then `env` on top; a run still
/// going at `within` is killed, and the case fails with what it wrote.
#[cfg(feature = "node")]
pub fn dev_refusal(
    project: &Path,
    budgets: &lab::Forwarded,
    env: &[(&str, String)],
    within: Duration,
) -> std::process::Output {
    dev_refusal_with(&[], project, budgets, env, within)
}

/// [`dev_refusal`] with `--no-reload`: an app's own first-boot failure is refused at boot, as it was
/// before live reload kept such a boot up (#679). A case that pins that refusal states it here.
#[cfg(feature = "node")]
pub fn dev_refusal_no_reload(
    project: &Path,
    budgets: &lab::Forwarded,
    env: &[(&str, String)],
    within: Duration,
) -> std::process::Output {
    dev_refusal_with(&["--no-reload"], project, budgets, env, within)
}

/// The run [`dev_refusal`] and [`dev_refusal_no_reload`] share: `dev` with `flags` before the port.
#[cfg(feature = "node")]
fn dev_refusal_with(
    flags: &[&str],
    project: &Path,
    budgets: &lab::Forwarded,
    env: &[(&str, String)],
    within: Duration,
) -> std::process::Output {
    crate::ports::boot_on_free_port(
        |port| {
            let mut command = Command::new(BINARY);
            command
                .arg("dev")
                .args(flags)
                .arg("--port")
                .arg(port.to_string())
                .current_dir(project)
                .env_clear()
                .env("PATH", "/usr/local/bin:/usr/bin:/bin")
                .env("HOME", std::env::var_os("HOME").unwrap_or_default())
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            budgets.apply(&mut command);
            for (name, value) in env {
                command.env(name, value);
            }
            let mut child = command.spawn().expect("spawn blastit dev");
            blastit_testkit::child::output(&mut child, within)
        },
        crate::ports::output_lost_the_port,
    )
}

/// The environment of a boot on the Node at `node`: `BLASTIT_NODE` names it, then `extra`.
#[cfg(feature = "node")]
pub fn node_env<'a>(node: &Path, extra: &[(&'a str, &str)]) -> Vec<(&'a str, String)> {
    let mut env = vec![("BLASTIT_NODE", node.display().to_string())];
    env.extend(
        extra
            .iter()
            .map(|(name, value)| (*name, (*value).to_owned())),
    );
    env
}

/// A running `blastit dev` on one project, stopped on drop.
pub struct Boot {
    pub(crate) child: Child,
    pub port: u16,
    /// The boot's own log directory (stdout and stderr, for a failure's message).
    pub dir: PathBuf,
    /// The project directory the boot runs in: the root a view starts in.
    #[cfg(feature = "node")]
    pub project: PathBuf,
}

impl Boot {
    /// Runs `body` against one boot of `project` on each of `nodes`, one boot at a
    /// time: each boot is `blastit dev` on that Node (`BLASTIT_NODE`) with `spec`'s
    /// environment and flags, and `before` runs on the project ahead of each boot.
    /// `body` runs once the boot answers `spec.ready`, and the boot is torn down
    /// before the next Node starts.
    #[cfg(feature = "node")]
    pub fn on_each_node(
        nodes: &[NodeUnderTest],
        project: &Path,
        spec: &BootSpec,
        before: impl Fn(&Path),
        body: impl Fn(&Boot, &NodeUnderTest),
    ) {
        for node in nodes {
            before(project);
            let tag = format!("{}-{}", spec.tag, node.version);
            let env = node_env(&node.path, spec.env);
            let boot = Boot::start_with(project, &tag, &env, spec.args, spec.ready);
            body(&boot, node);
        }
    }

    /// Starts `blastit dev` in `project` with `env` added to a scrubbed environment,
    /// and waits until `GET /` answers. `env` is where a leg sets `BLASTIT_NODE`,
    /// `BLASTIT_PYTHON`, `BLASTIT_FRAME_MAX` or a credential.
    pub fn start(project: &Path, tag: &str, env: &[(&str, String)]) -> Self {
        Self::start_with(project, tag, env, &[], "/")
    }

    /// [`Boot::start`] with extra command-line `args` (such as `--learn`), waiting
    /// until `GET ready` answers, so a leg can wait on a path its own routes serve.
    pub fn start_with(
        project: &Path,
        tag: &str,
        env: &[(&str, String)],
        args: &[&str],
        ready: &str,
    ) -> Self {
        Self::start_first(project, tag, env, args, ready).0
    }

    /// [`Boot::start_with`] that also returns the answer to `GET ready`: the first
    /// request of the leg, which a cold-start leg needs answered by the app itself.
    ///
    /// The port is taken by [`free_port`]: a boot that lost it to another process
    /// retries on a fresh one, and any other early exit panics with its log.
    pub fn start_first(
        project: &Path,
        tag: &str,
        env: &[(&str, String)],
        args: &[&str],
        ready: &str,
    ) -> (Self, Response) {
        Self::start_on_ports(free_port, project, tag, env, args, ready)
    }

    /// [`Boot::start_first`] with the port taken from `choose`, for the first boot and
    /// for each relaunch [`boot_on_ports`] makes. A leg that holds its own first port
    /// (`e2e_node_ws`'s `port_race`) passes its chooser here.
    pub fn start_on_ports(
        choose: impl FnMut() -> u16,
        project: &Path,
        tag: &str,
        env: &[(&str, String)],
        args: &[&str],
        ready: &str,
    ) -> (Self, Response) {
        boot_on_ports(
            choose,
            |port| {
                Self::try_start(
                    project,
                    tag,
                    &lab::Forwarded::default(),
                    env,
                    args,
                    ready,
                    port,
                )
            },
            |booted: &Result<(Self, Response), String>| {
                booted.as_ref().is_err_and(|text| lost_the_port(text))
            },
        )
        .unwrap_or_else(|text| panic!("{text}"))
    }

    /// [`Boot::start_with`] with the case's own lab budgets: `budgets` is applied over
    /// the process's budgets and the lab default, and `env` last, so a case states its
    /// probe limit through the typed list (`lab::Forwarded::from_pairs`).
    pub fn start_budgeted(
        project: &Path,
        tag: &str,
        budgets: &lab::Forwarded,
        env: &[(&str, String)],
        ready: &str,
    ) -> Self {
        boot_on_ports(
            free_port,
            |port| Self::try_start(project, tag, budgets, env, &[], ready, port),
            |booted: &Result<(Self, Response), String>| {
                booted.as_ref().is_err_and(|text| lost_the_port(text))
            },
        )
        .unwrap_or_else(|text| panic!("{text}"))
        .0
    }

    /// One boot on `port`. `Err` is the boot's exit, with its log, when it ended
    /// before it answered `ready`.
    fn try_start(
        project: &Path,
        tag: &str,
        budgets: &lab::Forwarded,
        env: &[(&str, String)],
        args: &[&str],
        ready: &str,
        port: u16,
    ) -> Result<(Self, Response), String> {
        let dir = target_tmp("node-boots").join(format!("{tag}-{port}"));
        blastit_testkit::fs::create_private_dirs(&dir).expect("boot log directory");
        let stdout = File::create(dir.join("stdout.txt")).expect("stdout log");
        let stderr = File::create(dir.join("stderr.txt")).expect("stderr log");
        let mut command = Command::new(BINARY);
        command
            .arg("dev")
            .arg("--port")
            .arg(port.to_string())
            .args(args)
            .current_dir(project)
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("HOME", std::env::var_os("HOME").unwrap_or_default())
            .env("BLASTIT_MEM_HIGH_WATERMARK", "100")
            .env("BLASTIT_LOG_FORMAT", "json")
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr);
        // The lab budgets, defaulted where the process exports none; the leg's own
        // `env` below is applied last and wins over both.
        lab::forward_with_lab_default(&mut command);
        budgets.apply(&mut command);
        for (name, value) in env {
            command.env(name, value);
        }
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
            command.env("XDG_RUNTIME_DIR", runtime);
        }
        let child = command.spawn().expect("spawn blastit dev");
        let mut boot = Self {
            child,
            port,
            dir,
            #[cfg(feature = "node")]
            project: project.to_path_buf(),
        };
        let first = boot.wait_until_answering(ready)?;
        Ok((boot, first))
    }

    /// Polls `GET path` (bounded) until any answer arrives, and returns that answer.
    /// The first poll waits up to [`READ`], which can outlast a cold start of the app;
    /// the polls after it wait [`POLL_READ`] each. `Err` names the boot's exit and its
    /// log when the process ends first.
    fn wait_until_answering(&mut self, path: &str) -> Result<Response, String> {
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut read = READ;
        loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                return Err(format!(
                    "blastit dev exited ({status}) before serving:\n{}",
                    self.log()
                ));
            }
            if let Some(reply) = send(self.port, "GET", path, &[], None, read) {
                return Ok(reply);
            }
            read = POLL_READ;
            assert!(
                Instant::now() < deadline,
                "blastit dev never answered:\n{}",
                self.log()
            );
            sleep(Duration::from_millis(200));
        }
    }

    /// The boot's stdout and stderr, for a failure's message.
    pub fn log(&self) -> String {
        let read = |name: &str| fs::read_to_string(self.dir.join(name)).unwrap_or_default();
        format!(
            "--- stdout\n{}--- stderr\n{}",
            read("stdout.txt"),
            read("stderr.txt")
        )
    }

    /// `GET path`, which must answer at all.
    pub fn get(&self, path: &str) -> Response {
        self.request("GET", path, &[], None)
    }

    /// One request, which must answer at all. `headers` are the caller's; a
    /// `Transfer-Encoding: chunked` header frames `body` on the wire.
    pub fn request(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Response {
        send(self.port, method, path, headers, body, READ)
            .unwrap_or_else(|| panic!("no answer for {method} {path}:\n{}", self.log()))
    }

    /// `GET path` on a `read` timeout, or `None` while the boot does not answer. A
    /// poll that may land on a request the reload lost (#318) gives up after `read`
    /// and is retried by the caller.
    pub fn try_get(&self, path: &str, read: Duration) -> Option<Response> {
        send(self.port, "GET", path, &[], None, read)
    }

    /// The `Origin` a browser would send for this boot's own URL.
    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// `GET path`, which must answer `200` with a JSON body.
    #[cfg(feature = "node")]
    pub fn json(&self, path: &str) -> serde_json::Value {
        let reply = self.get(path);
        assert_eq!(reply.status, 200, "GET {path}:\n{}", self.log());
        serde_json::from_str(&reply.body)
            .unwrap_or_else(|err| panic!("GET {path} is not JSON ({err}): {}", reply.body))
    }

    /// Polls `GET path` (bounded) until its JSON body is `want`, then returns it.
    #[cfg(feature = "node")]
    pub fn await_json(&self, path: &str, want: &serde_json::Value) -> serde_json::Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let got = self.json(path);
            if &got == want {
                return got;
            }
            assert!(
                Instant::now() < deadline,
                "GET {path} never showed {want} (last {got}):\n{}",
                self.log()
            );
            sleep(Duration::from_millis(200));
        }
    }

    /// Polls the boot's log (bounded by `within`) until it contains `needle`, then
    /// returns the log. The boot writes its lines asynchronously, so a line about a
    /// refusal the client already saw can land after the client's read: the wait is on
    /// the line itself, never on a fixed delay. `line` names the Node under test in a
    /// failure's message.
    #[cfg(feature = "node")]
    pub fn await_log(&self, needle: &str, within: Duration, line: &str) -> String {
        self.await_log_while(needle, within, line, || sleep(Duration::from_millis(100)))
    }

    /// [`Boot::await_log`] whose poll step is `tick` instead of a sleep. A leg that
    /// must keep a socket drained while it waits runs that drain as its tick, so the
    /// same deadline and the same failure message serve both waits.
    #[cfg(feature = "node")]
    pub fn await_log_while(
        &self,
        needle: &str,
        within: Duration,
        line: &str,
        tick: impl FnMut(),
    ) -> String {
        self.await_log_with(
            within,
            line,
            &format!("the boot never logged {needle:?}"),
            |log| log.contains(needle),
            tick,
        )
    }

    /// The one deadline loop over the boot's log: polls it (bounded by `within`) until
    /// `done` accepts it, running `tick` between polls, and returns the log. `line` names
    /// the Node under test and `what` the wait, in a failure's message. A boot that exits
    /// before `done` accepts its log fails at once, with that log, not at `within`.
    #[cfg(feature = "node")]
    pub fn await_log_with(
        &self,
        within: Duration,
        line: &str,
        what: &str,
        mut done: impl FnMut(&str) -> bool,
        mut tick: impl FnMut(),
    ) -> String {
        // The exit is read before the log: once the boot has exited, the log read
        // after it is final, so a failure below names everything the boot wrote.
        blastit_testkit::wait::until(within, &format!("{line}: {what}"), || {
            let exited = self.has_exited();
            let log = self.log();
            if done(&log) {
                return Ok(log);
            }
            assert!(
                !exited,
                "{line}: blastit dev exited before the wait ended ({what}):\n{log}"
            );
            tick();
            Err(log)
        })
    }

    /// Whether the boot's process has exited. The status is read without reaping the
    /// child (`WNOWAIT`), so `blastit_testkit::child::wait_exit` and `Drop` still find it to collect.
    fn has_exited(&self) -> bool {
        let Some(pid) = i32::try_from(self.child.id()).ok().and_then(Pid::from_raw) else {
            return false;
        };
        matches!(
            waitid(
                WaitId::Pid(pid),
                WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
            ),
            Ok(Some(_))
        )
    }

    /// `SIGTERM` to the boot, the operator's stop: `blastit dev` drains its open sockets
    /// and removes its runtime root before it exits.
    pub fn terminate(&self) {
        let _ = rustix::process::kill_process(
            Pid::from_child(&self.child),
            rustix::process::Signal::TERM,
        );
    }
}

impl Drop for Boot {
    fn drop(&mut self) {
        // SIGTERM first: `blastit dev` stops its views and removes its runtime root. This
        // is cleanup after the leg, not the wait under test, so its grace is 15 s: a boot
        // still up after it is SIGKILLed rather than holding the suite. A boot that already
        // exited is reaped and not signalled, so its pid may name another process by now.
        let _ = blastit_testkit::child::terminate(&mut self.child, Duration::from_secs(15));
    }
}

/// One request a Node leg writes on a fresh connection: `Host` names the boot's own
/// port, and a body is framed as a client sends it (a `Transfer-Encoding: chunked`
/// header chunks it). `None` while the boot does not answer, which is how a starting
/// boot looks.
fn send(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    read: Duration,
) -> Option<Response> {
    let chunked = headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("transfer-encoding"));
    let framing = match body {
        None => Body::Empty,
        Some(data) if chunked => Body::Chunked(data),
        Some(data) => Body::Length(data),
    };
    let host = format!("127.0.0.1:{port}");
    let wire = views::frame(&host, method, path, headers, framing);
    views::round_trip(port, &wire, read)
}
