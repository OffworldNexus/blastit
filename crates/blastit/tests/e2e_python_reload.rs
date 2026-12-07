//! `TESTING_PLAN.md` §4 (`blastit dev`: live reload) and §2 (applications & runtimes):
//! a save that makes the Python app raise, or never finish loading, must not end
//! `blastit dev` (#513). The boot keeps answering with the last working app, prints one
//! warning that names the failure, and applies the next good save. Driven through the real
//! binary with reload **on**, one tiny app per case. A broken save made while a drain
//! waits on a held request is covered too (#537): the same promise holds across the drain.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(feature = "python")]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use blastit_testkit::wait;

#[path = "common/exec.rs"]
#[allow(dead_code)]
mod exec;
#[path = "common/ports.rs"]
mod ports;
#[path = "common/project.rs"]
mod project;
#[path = "common/views.rs"]
#[allow(dead_code)]
mod views;

/// The boot facade every `blastit dev` launch goes through.
#[path = "common/boot.rs"]
#[expect(dead_code, reason = "this suite uses a subset of the boot facade")]
mod boot;
use boot::{BootCommand, Running};

use boot::lab::Forwarded;
use ports::{boot_on_free_port, lost_the_port};
use project::Project;

/// The binary cargo built for this suite.
const BINARY: &str = env!("CARGO_BIN_EXE_blastit");

/// The lab limit of the non-terminating case: short, and long enough that a healthy
/// interpreter start never reaches it.
const SHORT_LIMIT_MS: &str = "2000";

/// The one-view project every case boots.
const MANIFEST: &str = "app \"app\"\nentrypoint python \"app:application\"\n\n\
                        view app regex '.*' {\n}\n";

/// An app whose one answer is `body`.
fn answering(body: &str) -> String {
    format!(
        "def application(environ, start_response):\n    \
         start_response('200 OK', [('Content-Type', 'text/plain')])\n    \
         return [b'{body}']\n"
    )
}

/// `target/py-sapi`, where `make py-sapi` writes the per-minor CPython shims.
fn python_shim_dir() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/py-sapi");
    dir.is_dir().then_some(dir)
}

/// A project whose app answers `body`.
fn project(tag: &str, body: &str) -> Project {
    let project = Project::new(tag);
    project.write("Blastfile", MANIFEST);
    project.write("app.py", answering(body));
    project
}

/// The `blastit dev` command of every case: reload on (the default), an empty
/// environment, the loader variables the embedded CPython needs, and the lab `budgets`.
fn dev_boot(dir: &Path, port: u16, budgets: Forwarded) -> BootCommand {
    let mut boot = BootCommand::new(BINARY)
        .dir(dir)
        .args(&["dev"])
        .args(&["--port", &port.to_string()])
        .inherit(&["LD_LIBRARY_PATH", "HOME", "TMPDIR", "PATH"])
        .budgets(budgets)
        .env("BLASTIT_MEM_HIGH_WATERMARK", "100");
    if let Some(shim) = python_shim_dir() {
        boot = boot.env("BLASTIT_PY_SHIM_DIR", shim);
    }
    boot
}

/// The lab budgets of a case that shortens the probe limit to `millis`.
fn limit(millis: &str) -> Forwarded {
    Forwarded::from_pairs(&[(boot::lab::PROBE_TIMEOUT_MS, millis)])
}

/// Everything a running boot wrote, on either stream.
fn text(running: &Running) -> String {
    format!("{}{}", running.stdout_text(), running.stderr_text())
}

/// Waits until the boot answers `/` with `body`: the app that is served now.
fn answers(running: &mut Running, body: &str) {
    let reply = running
        .wait_answer("/", wait::PATIENCE, |reply| {
            reply.status == 200 && reply.body == body
        })
        .unwrap_or_else(|err| panic!("the boot never answered `{body}`: {err}"));
    assert_eq!(reply.body, body);
}

/// Waits until the boot's output contains `needle`, and fails if the boot exits first.
fn output_names(running: &mut Running, needle: &str) {
    let deadline = Instant::now() + wait::PATIENCE;
    while !text(running).contains(needle) {
        assert!(
            running
                .child
                .try_wait()
                .expect("the boot's state")
                .is_none(),
            "the boot exited before it named `{needle}`:\n{}",
            text(running)
        );
        assert!(
            Instant::now() < deadline,
            "the boot never named `{needle}`:\n{}",
            text(running)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The app of the drain cases: `/block` announces itself in `entered` and waits until
/// `release` exists; every other request answers `body`.
fn holding_app(body: &str, entered: &Path, release: &Path) -> String {
    format!(
        r#"import os
import time

ENTERED = "{entered}"
RELEASE = "{release}"


def application(environ, start_response):
    if environ.get("PATH_INFO", "/").endswith("/block"):
        open(ENTERED, "w").close()
        while not os.path.exists(RELEASE):
            time.sleep(0.01)
    start_response("200 OK", [("Content-Type", "text/plain")])
    return [b"{body}"]
"#,
        entered = entered.display(),
        release = release.display(),
    )
}

/// How long a save made during a drain is given to reach the watcher before the drain
/// is released. The watcher reports a change at most `MAX_WAIT` (250 ms) after it, so
/// this is generous; a negative observation cannot wait on an event that must not come.
const SETTLE: Duration = Duration::from_millis(1500);

/// The last clause of the one refusal a probe owes (`load_probe.rs`): the boot names the
/// failure once. A check's start line also says "the last working version still serves",
/// so the refusal is matched by the clause only it carries (#538).
const LAST_WORKING: &str = "the next save that loads is applied";

/// Waits until `path` exists, or fails after the shared patience.
fn wait_for_file(path: &Path) {
    let deadline = Instant::now() + wait::PATIENCE;
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "`{}` never appeared",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A good save starts a reload cycle whose drain waits on a held request. A broken
/// save made during that drain must not end the boot (#537): the drain ends with the
/// file the broken save left, the load probe refuses it once, and the old app keeps
/// answering. A later good save is then applied.
fn a_save_during_the_drain_that_breaks_the_app_keeps_the_old_app(
    tag: &str,
    broken: &str,
    named: &str,
    budget: &str,
) {
    let project = Project::new(tag);
    let entered = project.path("entered");
    let release = project.path("release");
    project.write("Blastfile", MANIFEST);
    project.write("app.py", holding_app("old", &entered, &release));
    let mut running = boot_on_free_port(
        |port| dev_boot(&project.dir, port, limit(budget)).spawn(port),
        |running| lost_the_port(&text(running)),
    );
    answers(&mut running, "old");

    let port = running.port;
    let holder = std::thread::spawn(move || views::try_request(port, "GET", "/block"));
    wait_for_file(&entered);

    // The good save starts the cycle; its drain waits for the held request.
    project.write("app.py", holding_app("new", &entered, &release));
    running
        .wait_event("dev.reload", wait::PATIENCE)
        .unwrap_or_else(|err| panic!("the good save started no cycle: {err}"));

    // The broken save lands while the drain waits.
    project.write("app.py", broken);
    std::thread::sleep(SETTLE);

    std::fs::write(&release, b"released\n").expect("the release");
    let held = held_answer(holder, &running);
    assert_eq!(
        held.status, 200,
        "the held request is answered by its own view: {}",
        held.head
    );
    assert_eq!(
        held.body, "old",
        "the held request was answered by the old app"
    );

    output_names(&mut running, LAST_WORKING);
    assert!(
        text(&running).contains(named),
        "the refusal does not name `{named}`:\n{}",
        text(&running)
    );
    assert_eq!(
        text(&running).matches(LAST_WORKING).count(),
        1,
        "the broken save is refused exactly once:\n{}",
        text(&running)
    );
    answers(&mut running, "old");
    assert!(
        running
            .child
            .try_wait()
            .expect("the boot's state")
            .is_none(),
        "a broken save made during a drain ends no boot:\n{}",
        text(&running)
    );

    project.write("app.py", holding_app("later", &entered, &release));
    answers(&mut running, "later");
    running.terminate();
}

/// A save made during a drain that makes the app raise: refused once, the boot stays up,
/// and the next good save is served (#537).
#[test]
fn a_save_that_raises_during_a_drain_keeps_the_old_app_and_a_later_good_save_is_applied() {
    a_save_during_the_drain_that_breaks_the_app_keeps_the_old_app(
        "reload-drain-raises",
        "raise RuntimeError(\"boom\")\n",
        "boom",
        "30000",
    );
}

/// A save made during a drain whose import never finishes: refused at the probe limit,
/// once, and the boot stays up (#537).
#[test]
fn a_save_that_never_finishes_loading_during_a_drain_is_refused_at_the_limit() {
    a_save_during_the_drain_that_breaks_the_app_keeps_the_old_app(
        "reload-drain-loops",
        "while True:\n    pass\n",
        "did not finish loading within 2000 ms",
        SHORT_LIMIT_MS,
    );
}

/// The lines a save appends to its own app: every import of the file rewrites it. The
/// first three imports append a marker line, and the fourth appends a line that breaks
/// the file, so the churn is bounded by the file itself and ends. The marker and the
/// break are built at run time: a literal in the source would count itself (#538 review).
fn rewriting_tail(app: &Path) -> String {
    format!(
        "\n_mark = \"# \" + \"tou\" + \"ched\"\n_text = open(\"{app}\").read()\n_n = _text.count(_mark)\nif _n < 4:\n    with open(\"{app}\", \"a\") as handle:\n        handle.write(_mark + \"\\n\" if _n < 3 else 'raise RuntimeError(\"bo\" + \"om\")\\n')\n",
        app = app.display()
    )
}

/// A drain-end check whose app rewrites its own file on every import never settles: the
/// check runs again a bounded number of times, then refuses the save once. The boot stays
/// up with the old app answering, and a later good save is applied (#537, #538 review).
#[test]
fn a_save_whose_app_keeps_changing_during_its_check_is_refused_once() {
    let project = Project::new("reload-probe-churn");
    let (mut running, release, holder) = boot_with_a_held_request(&project);
    let entered = project.path("entered");
    let app = project.path("app.py");

    project.write("app.py", holding_app("one", &entered, &release));
    running
        .wait_event("dev.reload", wait::PATIENCE)
        .unwrap_or_else(|err| panic!("the first save started no cycle: {err}"));

    // The second save is deferred by the drain; its own import is the drain-end check.
    project.write(
        "app.py",
        format!(
            "{}{}",
            holding_app("two", &entered, &release),
            rewriting_tail(&app)
        ),
    );
    std::thread::sleep(SETTLE);

    std::fs::write(&release, b"released\n").expect("the release");
    let held = held_answer(holder, &running);
    assert_eq!(
        held.body, "old",
        "the held request is answered by the old app"
    );

    output_names(&mut running, "kept changing");
    assert_eq!(
        text(&running).matches("kept changing").count(),
        1,
        "the churning save is refused exactly once:\n{}",
        text(&running)
    );
    answers(&mut running, "old");
    assert!(
        running
            .child
            .try_wait()
            .expect("the boot's state")
            .is_none(),
        "a save whose app keeps changing ends the boot:\n{}",
        text(&running)
    );

    project.write("app.py", holding_app("later", &entered, &release));
    answers(&mut running, "later");
    running.terminate();
}

/// Boots the holding app as `old`, and holds one request inside its view. Returns the
/// boot, the file that releases the held request, and the held request's thread.
fn boot_with_a_held_request(
    project: &Project,
) -> (
    Running,
    PathBuf,
    std::thread::JoinHandle<Result<views::Response, String>>,
) {
    boot_with_a_held_request_within(project, "30000")
}

/// [`boot_with_a_held_request`] with the probe limit `budget` (milliseconds).
fn boot_with_a_held_request_within(
    project: &Project,
    budget: &str,
) -> (
    Running,
    PathBuf,
    std::thread::JoinHandle<Result<views::Response, String>>,
) {
    let entered = project.path("entered");
    let release = project.path("release");
    project.write("Blastfile", MANIFEST);
    project.write("app.py", holding_app("old", &entered, &release));
    let mut running = boot_on_free_port(
        |port| dev_boot(&project.dir, port, limit(budget)).spawn(port),
        |running| lost_the_port(&text(running)),
    );
    answers(&mut running, "old");
    let port = running.port;
    let holder = std::thread::spawn(move || views::try_request(port, "GET", "/block"));
    wait_for_file(&entered);
    (running, release, holder)
}

/// The answer of the request a drain case held inside its view. A request that got no
/// answer panics with the transport step that failed and the boot's output, so a flake
/// names its step instead of a bare `None`.
fn held_answer(
    holder: std::thread::JoinHandle<Result<views::Response, String>>,
    running: &Running,
) -> views::Response {
    holder
        .join()
        .expect("the held request's thread")
        .unwrap_or_else(|err| panic!("the held request got no answer: {err}\n{}", text(running)))
}

/// How many `dev.reload` events the boot has printed (the pretty form).
fn reload_events(running: &Running) -> usize {
    text(running)
        .lines()
        .filter(|line| line.contains("INFO  dev.reload"))
        .count()
}

/// Whether one pretty log line is a component that ended by `SIGKILL`.
///
/// The boot's log is the pretty format, `<time> <LEVEL> process.exited <route> pid=N
/// uid=N <ending>`. A view's exit names its route; a component's (`http`, the scheduler,
/// dbproxy) prints `-` in the route column, and its ending is `signal=9`.
fn is_killed_component(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    let Some(at) = words.iter().position(|word| *word == "process.exited") else {
        return false;
    };
    words.get(at + 1) == Some(&"-") && words.contains(&"signal=9")
}

/// The pretty log lines of components the boot reported as killed by `SIGKILL`.
fn killed_components(running: &Running) -> Vec<String> {
    text(running)
        .lines()
        .filter(|line| is_killed_component(line))
        .map(str::to_string)
        .collect()
}

/// How many `reload.check` lines the boot has printed: one per save's load check (#538).
fn check_lines(running: &Running) -> usize {
    text(running)
        .lines()
        .filter(|line| line.contains("reload.check"))
        .count()
}

/// The lines a save appends to an app: while `arm` exists, the app's own import rewrites
/// its source to a broken one. The import is the probe's, so the break lands while that
/// probe still holds the file (#537).
fn arming_tail(arm: &Path, app: &Path) -> String {
    format!(
        "\nif os.path.exists(\"{arm}\"):\n    with open(\"{app}\", \"w\") as handle:\n        handle.write('raise RuntimeError(\"boom\")\\n')\n",
        arm = arm.display(),
        app = app.display(),
    )
}

/// A good save made during a drain is applied once the drain's probe passes (#537): the
/// replacement serves it, and no warning is printed. It prints no `dev.reload` of its own.
#[test]
fn a_good_save_during_the_drain_is_applied_after_the_probe_passes() {
    let project = Project::new("reload-drain-good");
    let (mut running, release, holder) = boot_with_a_held_request(&project);
    let entered = project.path("entered");

    // The first save starts the cycle, and its drain waits on the held request.
    project.write("app.py", holding_app("one", &entered, &release));
    running
        .wait_event("dev.reload", wait::PATIENCE)
        .unwrap_or_else(|err| panic!("the first save started no cycle: {err}"));

    // The second save lands during the drain, and it loads.
    project.write("app.py", holding_app("two", &entered, &release));
    std::thread::sleep(SETTLE);

    std::fs::write(&release, b"released\n").expect("the release");
    let held = held_answer(holder, &running);
    assert_eq!(
        held.body, "old",
        "the held request is answered by the old app"
    );

    answers(&mut running, "two");
    assert_eq!(
        check_lines(&running),
        2,
        "one check line for the first save, and one for the drain's check of the second:\n{}",
        text(&running)
    );
    assert_eq!(
        reload_events(&running),
        1,
        "the drained save is the one reload cycle; the deferred save adds none:\n{}",
        text(&running)
    );
    assert!(
        !text(&running).contains(LAST_WORKING),
        "a good save during a drain is refused:\n{}",
        text(&running)
    );
    running.terminate();
}

/// A save whose import breaks the file while the probe still runs is refused, not
/// applied: the probe's answer is checked against the disk, so the broken file is caught
/// without waiting for the watcher's debounce. The boot keeps serving the old app (#537).
#[test]
fn a_save_that_breaks_the_app_while_the_probe_loads_it_is_refused() {
    let project = Project::new("reload-probe-race");
    let (mut running, release, holder) = boot_with_a_held_request(&project);
    let entered = project.path("entered");
    let app = project.path("app.py");
    let arm = project.path("arm");

    project.write("app.py", holding_app("one", &entered, &release));
    running
        .wait_event("dev.reload", wait::PATIENCE)
        .unwrap_or_else(|err| panic!("the first save started no cycle: {err}"));

    // The second save loads, and its import breaks its own file once the drain's probe
    // is running that import.
    project.write(
        "app.py",
        format!(
            "{}{}",
            holding_app("two", &entered, &release),
            arming_tail(&arm, &app)
        ),
    );
    std::thread::sleep(SETTLE);

    std::fs::write(&arm, b"armed\n").expect("the arm");
    std::fs::write(&release, b"released\n").expect("the release");
    let held = held_answer(holder, &running);
    assert_eq!(
        held.body, "old",
        "the held request is answered by the old app"
    );

    output_names(&mut running, LAST_WORKING);
    assert!(
        text(&running).contains("boom"),
        "the refusal does not name the broken import:\n{}",
        text(&running)
    );
    answers(&mut running, "old");
    assert!(
        running
            .child
            .try_wait()
            .expect("the boot's state")
            .is_none(),
        "a save broken during its own probe ends the boot:\n{}",
        text(&running)
    );

    project.write("app.py", holding_app("later", &entered, &release));
    answers(&mut running, "later");
    running.terminate();
}

/// A save deferred by a drain is not checked once `blastit dev` is told to stop (#537
/// review): SIGTERM arrives while the drain holds a request, the request is released after
/// it, and the process exits `0` within a bound. No check starts after the stop, and the
/// deferred save's import never runs in a probe.
#[test]
fn a_save_deferred_by_a_drain_is_not_checked_once_blastit_dev_is_told_to_stop() {
    let project = Project::new("reload-stop-deferred");
    let (mut running, release, holder) = boot_with_a_held_request(&project);
    let entered = project.path("entered");
    let pids = project.path("pids.txt");

    project.write("app.py", holding_app("one", &entered, &release));
    running
        .wait_event("dev.reload", wait::PATIENCE)
        .unwrap_or_else(|err| panic!("the first save started no cycle: {err}"));
    let checks_before_stop = check_lines(&running);

    // The second save is deferred; its import is what a drain-end check would run.
    project.write(
        "app.py",
        format!(
            "{}import os\nwith open('{}', 'w') as handle:\n    handle.write(str(os.getpid()))\n",
            holding_app("two", &entered, &release),
            pids.display()
        ),
    );
    std::thread::sleep(SETTLE);

    running.sigterm();
    std::fs::write(&release, b"released\n").expect("the release");
    let held = held_answer(holder, &running);
    assert_eq!(
        held.body, "old",
        "the held request is answered by the old app"
    );

    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = running.child.try_wait().expect("the boot's state") {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "blastit dev did not exit within 30 s of SIGTERM:\n{}",
            text(&running)
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    running.drain_readers();
    assert!(
        status.success(),
        "blastit dev exited {status} on SIGTERM, not 0:\n{}",
        text(&running)
    );
    // Nothing was SIGKILLed: `http` (like the scheduler and dbproxy) left by itself,
    // rather than waiting out init's 2 s kill after the drain.
    let killed = killed_components(&running);
    assert!(
        killed.is_empty(),
        "a component was SIGKILLed on the way out: {killed:?}\n{}",
        text(&running)
    );
    assert_eq!(
        check_lines(&running),
        checks_before_stop,
        "a check started after the stop:\n{}",
        text(&running)
    );
    assert!(
        !pids.exists(),
        "a probe ran the deferred save's import during the shutdown:\n{}",
        text(&running)
    );
}

/// A drain-end check whose import starts a `sleep` the app keeps, then never finishes: the
/// check is refused at the limit, and the probe's group, the `sleep` included, ends with it.
/// The old app keeps answering, as for an ordinary save (#516, #537).
#[test]
fn a_drain_end_check_that_times_out_takes_its_grandchild_down() {
    let project = Project::new("reload-drain-grandchild");
    let (mut running, release, holder) = boot_with_a_held_request_within(&project, SHORT_LIMIT_MS);
    let entered = project.path("entered");
    let pids = project.path("pids.txt");

    // The first save starts the cycle; its drain waits on the held request.
    project.write("app.py", holding_app("one", &entered, &release));
    running
        .wait_event("dev.reload", wait::PATIENCE)
        .unwrap_or_else(|err| panic!("the first save started no cycle: {err}"));

    // The second save is deferred; its import is the drain-end check, and it hangs.
    project.write(
        "app.py",
        format!(
            "{}{}",
            holding_app("two", &entered, &release),
            spawning_app(&pids, "while True:\n    time.sleep(1)\n")
        ),
    );
    std::thread::sleep(SETTLE);

    std::fs::write(&release, b"released\n").expect("the release");
    let held = held_answer(holder, &running);
    assert_eq!(
        held.body, "old",
        "the held request is answered by the old app"
    );

    output_names(
        &mut running,
        "the Python app did not finish loading within 2000 ms",
    );
    answers(&mut running, "old");

    let (probe, grandchild) = recorded_pids(&pids);
    let _probe = Leftover(probe);
    let _grandchild = Leftover(grandchild);
    assert!(
        ended_within(grandchild, Duration::from_secs(2)),
        "the grandchild (pid {grandchild}) a drain-end check started is still running:\n{}",
        text(&running)
    );
    assert!(
        ended_within(probe, Duration::from_secs(2)),
        "the drain-end probe (pid {probe}) is still running after its refusal:\n{}",
        text(&running)
    );
    running.terminate();
}

/// How many `→ app  200` request lines the boot has logged.
fn ok_lines(running: &Running) -> usize {
    text(running)
        .lines()
        .filter(|line| line.contains("→ app  200"))
        .count()
}

/// Waits until the boot has logged more `→ app  200` request lines than `than`, so a
/// request answered after a save is logged before the scan that follows it.
fn wait_for_more_ok_lines(running: &Running, than: usize) {
    let deadline = Instant::now() + wait::PATIENCE;
    while ok_lines(running) <= than {
        assert!(
            Instant::now() < deadline,
            "the boot never logged the request answered after the save:\n{}",
            text(running)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// One save of the app file is a restart, and the log says so: its `dev.reload` reads
/// `loaded`, the requests on either side of it are logged with their status, and no
/// request line reads `0`. The pin for the hot path: a Python module that is not hot
/// stays `loaded` (#570).
#[test]
fn a_save_of_the_app_file_is_logged_as_loaded_and_no_request_line_reads_status_zero() {
    let project = project("reload-loaded-log", "old");
    let mut running = boot_on_free_port(
        |port| dev_boot(&project.dir, port, Forwarded::default()).spawn(port),
        |running| lost_the_port(&text(running)),
    );
    answers(&mut running, "old");
    output_names(&mut running, "→ app  200");
    let before = ok_lines(&running);

    project.write("app.py", answering("new"));
    let reload = running
        .wait_event("dev.reload", wait::PATIENCE)
        .unwrap_or_else(|err| panic!("the save started no reload: {err}"));
    assert!(
        reload.contains("reason=loaded"),
        "a restart of the app is `loaded`: {reload}\n{}",
        text(&running)
    );

    answers(&mut running, "new");
    wait_for_more_ok_lines(&running, before);
    let log = text(&running);
    let zero: Vec<&str> = log
        .lines()
        .filter(|line| line.contains(" → ") && line.contains("  0  "))
        .collect();
    assert!(zero.is_empty(), "a request line reads status 0:\n{log}");
    running.terminate();
}

/// A save that makes the app raise is refused with its sentence: the boot is still
/// running, the old app still answers, and the next good save is served.
#[test]
fn a_save_that_raises_keeps_the_last_working_app_and_a_later_good_save_is_applied() {
    let project = project("reload-raises", "ok");
    let mut running = boot_on_free_port(
        |port| dev_boot(&project.dir, port, limit("30000")).spawn(port),
        |running| lost_the_port(&text(running)),
    );
    answers(&mut running, "ok");

    project.write("app.py", "raise RuntimeError(\"boom\")\n");
    output_names(&mut running, "boom");
    assert_eq!(
        check_lines(&running),
        1,
        "a save's load check starts with exactly one line:\n{}",
        text(&running)
    );
    answers(&mut running, "ok");
    assert!(
        running
            .child
            .try_wait()
            .expect("the boot's state")
            .is_none(),
        "a refused save ends no boot:\n{}",
        text(&running)
    );

    project.write("app.py", answering("new"));
    answers(&mut running, "new");
    running.terminate();
}

/// A save whose import ends the process with a clean exit is refused: the app never
/// finished loading, so the probe's exit alone is not a load. One warning names it, the
/// old app keeps answering, and the next good save is served.
#[test]
fn a_save_that_ends_the_process_while_loading_is_refused_and_a_later_good_save_is_applied() {
    let project = project("reload-exits", "ok");
    let mut running = boot_on_free_port(
        |port| dev_boot(&project.dir, port, limit("30000")).spawn(port),
        |running| lost_the_port(&text(running)),
    );
    answers(&mut running, "ok");

    project.write("app.py", "import os\nos._exit(0)\n");
    output_names(
        &mut running,
        "the Python app ended the process while it was loading",
    );
    assert!(
        text(&running).contains("the last working version still serves"),
        "the refusal does not say the old version still serves:\n{}",
        text(&running)
    );
    answers(&mut running, "ok");
    assert!(
        running
            .child
            .try_wait()
            .expect("the boot's state")
            .is_none(),
        "a save that ends its process ends no boot:\n{}",
        text(&running)
    );

    project.write("app.py", answering("new"));
    answers(&mut running, "new");
    running.terminate();
}

/// An app whose import starts a `sleep` it keeps, records the probe's pid and the
/// `sleep`'s pid in `pids`, then runs `tail` (a loop or a raise).
fn spawning_app(pids: &Path, tail: &str) -> String {
    format!(
        "import os, subprocess, time\n\
         grandchild = subprocess.Popen(['sleep', '600'], stdin=subprocess.DEVNULL, \
         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)\n\
         with open('{}', 'w') as f:\n    f.write(f'{{os.getpid()}} {{grandchild.pid}}')\n\
         {tail}",
        pids.display()
    )
}

/// `pid grandchild` as a save's import wrote them, read back from its file.
fn recorded_pids(path: &Path) -> (i32, i32) {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("the import recorded no pids: {err}"));
    let mut parts = text
        .split_whitespace()
        .map(|part| part.parse::<i32>().expect("a pid"));
    (
        parts.next().expect("the probe's pid"),
        parts.next().expect("the grandchild's pid"),
    )
}

/// Whether `pid` has ended: no `/proc` entry, or a zombie nothing has collected.
fn ended(pid: i32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Err(_) => true,
        Ok(stat) => stat
            .rsplit_once(')')
            .is_some_and(|(_, rest)| matches!(rest.trim_start().chars().next(), Some('Z' | 'X'))),
    }
}

/// Polls [`ended`] for up to `within`.
fn ended_within(pid: i32, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    while !ended(pid) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// Kills a process a case started and may have left running, so a failing run leaks
/// no `sleep` and no probe.
struct Leftover(i32);

impl Drop for Leftover {
    fn drop(&mut self) {
        if ended(self.0) {
            return;
        }
        if let Some(pid) = rustix::process::Pid::from_raw(self.0) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
    }
}

/// A save whose import starts a `sleep` the app keeps, then never finishes (#516): the
/// probe is refused at the limit, and both the probe and the `sleep` are gone within two
/// seconds. The old app keeps answering.
#[test]
fn a_save_whose_import_leaves_a_grandchild_running_is_refused_and_takes_it_down() {
    let project = project("reload-grandchild", "ok");
    let mut running = boot_on_free_port(
        |port| dev_boot(&project.dir, port, limit(SHORT_LIMIT_MS)).spawn(port),
        |running| lost_the_port(&text(running)),
    );
    answers(&mut running, "ok");

    let pids = project.dir.join("pids.txt");
    project.write(
        "app.py",
        spawning_app(&pids, "while True:\n    time.sleep(1)\n"),
    );
    output_names(
        &mut running,
        "the Python app did not finish loading within 2000 ms",
    );
    answers(&mut running, "ok");

    let (probe, grandchild) = recorded_pids(&pids);
    let _probe = Leftover(probe);
    let _grandchild = Leftover(grandchild);
    assert!(
        ended_within(grandchild, Duration::from_secs(2)),
        "the grandchild (pid {grandchild}) the refused save started is still running:\n{}",
        text(&running)
    );
    assert!(
        ended_within(probe, Duration::from_secs(2)),
        "the load probe (pid {probe}) is still running after its refusal:\n{}",
        text(&running)
    );
    running.terminate();
}

/// A save whose import starts a `sleep` the app keeps, then raises (#516): the probe ends
/// on its own, and its group, the `sleep` included, is ended with it. The refusal names
/// the exception, and the old app keeps answering.
#[test]
fn a_save_that_raises_after_starting_a_grandchild_takes_the_grandchild_down() {
    let project = project("reload-grandchild-raises", "ok");
    let mut running = boot_on_free_port(
        |port| dev_boot(&project.dir, port, limit("30000")).spawn(port),
        |running| lost_the_port(&text(running)),
    );
    answers(&mut running, "ok");

    let pids = project.dir.join("pids.txt");
    project.write(
        "app.py",
        spawning_app(&pids, "raise RuntimeError('boom-516')\n"),
    );
    output_names(&mut running, "boom-516");
    assert!(
        text(&running).contains("RuntimeError"),
        "the refusal names the exception:\n{}",
        text(&running)
    );
    answers(&mut running, "ok");

    let (probe, grandchild) = recorded_pids(&pids);
    let _probe = Leftover(probe);
    let _grandchild = Leftover(grandchild);
    assert!(
        ended_within(grandchild, Duration::from_secs(2)),
        "the grandchild (pid {grandchild}) outlived the probe that started it:\n{}",
        text(&running)
    );
    assert!(
        ended_within(probe, Duration::from_secs(2)),
        "the load probe (pid {probe}) is still running after its refusal:\n{}",
        text(&running)
    );
    running.terminate();
}

/// A save whose import never finishes is refused at the probe limit: one warning with the
/// limit's sentence, the old app keeps answering, and the next good save is served.
#[test]
fn a_save_that_never_finishes_loading_is_refused_at_the_limit_and_a_later_good_save_is_applied() {
    let project = project("reload-loops", "ok");
    let mut running = boot_on_free_port(
        |port| dev_boot(&project.dir, port, limit(SHORT_LIMIT_MS)).spawn(port),
        |running| lost_the_port(&text(running)),
    );
    answers(&mut running, "ok");

    project.write("app.py", "while True:\n    pass\n");
    output_names(
        &mut running,
        "the Python app did not finish loading within 2000 ms",
    );
    answers(&mut running, "ok");
    assert!(
        running
            .child
            .try_wait()
            .expect("the boot's state")
            .is_none(),
        "a save that never loads ends no boot:\n{}",
        text(&running)
    );

    project.write("app.py", answering("new"));
    answers(&mut running, "new");
    running.terminate();
}
