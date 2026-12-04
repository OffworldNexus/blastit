//! `blastit_sys::child::enter`: the view child sequence, five unprivileged cases
//! (view-crates-architecture.md R4; ARCHITECTURE.md §7.2–§7.3).
//!
//! `enter` closes descriptors, drops identities and installs a seccomp filter
//! that the kernel never takes back, so it never runs in the process that checks
//! it. Each case re-execs this binary with `--exact <case>` and the
//! `BLASTIT_CHILD_SEQUENCE_PROBE` marker set to the case name. The re-exec'd
//! process is a fresh probe: it runs `enter` on its own main thread, prints
//! `READY` and its observations on stdout when `enter` returns `Ok`, and on a
//! refusal prints the sentence `enter` returned on stderr and exits non-zero
//! without `READY`. The parent asserts on those markers and on the exit status.
//!
//! `harness = false` (see `Cargo.toml`): `install` refuses a process with more
//! than one thread, and libtest runs every test on a thread of its own, so a
//! probe started through libtest could never install a filter. This file is its
//! own runner. `--list` prints the five cases in libtest's format, and a run
//! prints the `test … ok` and `test result:` lines libtest would.
//!
//! | Case | `ChildPlan` | What the parent asserts |
//! |---|---|---|
//! | `dumpable_is_zero_after_enter` | `Shared`, `Off` | the probe's `dumpable()` is `false` |
//! | `a_seccomp_filter_is_on_after_enter` | `Shared`, `Seccomp(View)` | `/proc/self/status` `Seccomp:` is `2` (filter mode) |
//! | `the_probe_is_a_group_leader_before_the_filter` | `Shared`, `Seccomp(EmbeddedView)`, `pgroup` | `getpgrp() == getpid()`; `EmbeddedView` refuses `setpgid`, so the call ran first |
//! | `a_symlinked_working_directory_is_refused` | `Shared`, `Off`, `working_dir` | a real directory is entered (control); a symlink to it is refused before `READY` |
//! | `a_drop_to_another_uid_fails_before_ready` | `DropTo(other)`, `Off` | `enter` errs before `READY`; the suite must run as a non-root uid |

use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Instant;

use blastit_sys::child::{self, ChildIo, ChildPlan, Filter, Privileges};
use blastit_sys::{Rlimits, SeccompRole, dumpable};

/// Set in a probe: the name of the case it runs.
const PROBE_VAR: &str = "BLASTIT_CHILD_SEQUENCE_PROBE";
/// Set on a probe that needs a path: the working directory it asks `enter` for.
const PATH_VAR: &str = "BLASTIT_CHILD_SEQUENCE_PATH";
/// The probe's name, which prefixes every refusal it prints.
const PROBE_NAME: &str = "child-sequence probe";
/// Printed on stdout once `enter` has returned `Ok`.
const READY: &str = "child-sequence READY";

const DUMPABLE: &str = "dumpable_is_zero_after_enter";
const SECCOMP: &str = "a_seccomp_filter_is_on_after_enter";
const GROUP_LEADER: &str = "the_probe_is_a_group_leader_before_the_filter";
const SYMLINK_CWD: &str = "a_symlinked_working_directory_is_refused";
const DROP: &str = "a_drop_to_another_uid_fails_before_ready";

/// One case: the parent's check, and the probe that check re-execs.
struct Case {
    name: &'static str,
    check: fn() -> Result<(), String>,
    probe: fn() -> !,
}

const CASES: &[Case] = &[
    Case {
        name: DUMPABLE,
        check: check_dumpable,
        probe: probe_dumpable,
    },
    Case {
        name: SECCOMP,
        check: check_seccomp,
        probe: probe_seccomp,
    },
    Case {
        name: GROUP_LEADER,
        check: check_group_leader,
        probe: probe_group_leader,
    },
    Case {
        name: SYMLINK_CWD,
        check: check_symlink_cwd,
        probe: probe_cwd,
    },
    Case {
        name: DROP,
        check: check_drop,
        probe: probe_drop,
    },
];

fn main() {
    if let Some(name) = std::env::var_os(PROBE_VAR) {
        run_probe(&name.to_string_lossy());
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--list") {
        for case in CASES {
            println!("{}: test", case.name);
        }
        println!("\n{} tests, 0 benchmarks", CASES.len());
        return;
    }
    run_parent(&args);
}

/// The probe side: runs one case's `enter` in this process. Never returns.
fn run_probe(name: &str) -> ! {
    match CASES.iter().find(|case| case.name == name) {
        Some(case) => (case.probe)(),
        None => child::child_exit(&format!("{PROBE_NAME}: no case named {name}"), 2),
    }
}

/// Flags that take their value as the next argument, so that value is never
/// read as the test filter.
const VALUE_FLAGS: &[&str] = &[
    "--test-threads",
    "--skip",
    "--color",
    "--format",
    "-Z",
    "--logfile",
    "--shuffle-seed",
];

/// The test filter: the first argument that is neither a flag nor the value of
/// a value-taking flag. Unknown flags are ignored.
fn filter_of(args: &[String]) -> Option<&str> {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if VALUE_FLAGS.contains(&arg.as_str()) {
            args.next();
        } else if !arg.starts_with('-') {
            return Some(arg.as_str());
        }
    }
    None
}

/// The parent side: runs the selected cases, libtest-style, and exits 101 on a
/// failure the way libtest does. A run that selects no case is a failure too.
fn run_parent(args: &[String]) {
    let exact = args.iter().any(|arg| arg == "--exact");
    let filter = filter_of(args);
    let selected: Vec<&Case> = CASES
        .iter()
        .filter(|case| match filter {
            None => true,
            Some(text) if exact => case.name == text,
            Some(text) => case.name.contains(text),
        })
        .collect();
    if selected.is_empty() {
        eprintln!(
            "no critical_child_sequence case matches \"{}\"",
            filter.unwrap_or_default()
        );
        std::process::exit(101);
    }

    let started = Instant::now();
    println!("\nrunning {} tests", selected.len());
    let mut failures = Vec::new();
    for case in &selected {
        print!("test {} ... ", case.name);
        let _ = std::io::stdout().flush();
        match (case.check)() {
            Ok(()) => println!("ok"),
            Err(message) => {
                println!("FAILED");
                failures.push((case.name, message));
            }
        }
    }
    if !failures.is_empty() {
        println!("\nfailures:");
        for (name, message) in &failures {
            println!("\n---- {name} ----\n{message}");
        }
    }
    println!(
        "\ntest result: {}. {} passed; {} failed; 0 ignored; 0 measured; {} filtered out; finished in {:.2}s\n",
        if failures.is_empty() { "ok" } else { "FAILED" },
        selected.len() - failures.len(),
        failures.len(),
        CASES.len() - selected.len(),
        started.elapsed().as_secs_f64(),
    );
    if !failures.is_empty() {
        std::process::exit(101);
    }
}

// ---------------------------------------------------------------- the probes

/// `enter` with the plan `probe_plan` builds, then report what `report` reads.
fn enter_and_report(plan: ChildPlan, report: fn() -> String) -> ! {
    match child::enter(plan) {
        Ok(()) => {
            let mut out = std::io::stdout();
            let _ = writeln!(out, "{READY}");
            let _ = writeln!(out, "{}", report());
            let _ = out.flush();
            child::child_exit("", 0)
        }
        Err(message) => child::child_exit(&message, 1),
    }
}

/// A plan whose stdout and stderr are this probe's own, so `READY` and refusals
/// still reach the parent after `enter` moves descriptors 0–2.
fn probe_plan(
    working_dir: Option<PathBuf>,
    privileges: Privileges,
    filter: Filter,
    pgroup: bool,
) -> ChildPlan {
    let stdout = std::io::stdout().as_fd().try_clone_to_owned();
    let stderr = std::io::stderr().as_fd().try_clone_to_owned();
    let (stdout, stderr) = match (stdout, stderr) {
        (Ok(out), Ok(err)) => (out, err),
        (Err(err), _) | (_, Err(err)) => {
            child::child_exit(&format!("{PROBE_NAME}: {err}"), 1);
        }
    };
    ChildPlan {
        name: PROBE_NAME.to_string(),
        io: ChildIo {
            stdout: Some(stdout),
            stderr: Some(stderr),
            keep: Vec::new(),
            limits: Rlimits::default(),
            working_dir,
        },
        privileges,
        filter,
        pgroup,
        mask: None,
    }
}

fn no_report() -> String {
    String::new()
}

fn probe_dumpable() -> ! {
    let plan = probe_plan(None, Privileges::Shared, Filter::Off, false);
    enter_and_report(plan, || match dumpable() {
        Ok(on) => format!("dumpable={on}"),
        Err(err) => format!("dumpable=unreadable ({err})"),
    })
}

fn probe_seccomp() -> ! {
    let filter = Filter::Seccomp(SeccompRole::View { egress: false });
    let plan = probe_plan(None, Privileges::Shared, filter, false);
    enter_and_report(plan, seccomp_line)
}

/// The `Seccomp:` line of `/proc/self/status`, as `seccomp=<mode>`.
fn seccomp_line() -> String {
    match std::fs::read_to_string("/proc/self/status") {
        Ok(text) => match text.lines().find_map(|line| line.strip_prefix("Seccomp:")) {
            Some(mode) => format!("seccomp={}", mode.trim()),
            None => "seccomp=absent".to_string(),
        },
        Err(err) => format!("seccomp=unreadable ({err})"),
    }
}

fn probe_group_leader() -> ! {
    let filter = Filter::Seccomp(SeccompRole::EmbeddedView { egress: false });
    let plan = probe_plan(None, Privileges::Shared, filter, true);
    enter_and_report(plan, || {
        format!(
            "pid={} pgrp={}",
            rustix::process::getpid().as_raw_nonzero(),
            rustix::process::getpgrp().as_raw_nonzero(),
        )
    })
}

fn probe_cwd() -> ! {
    let working_dir = std::env::var_os(PATH_VAR).map(PathBuf::from);
    let plan = probe_plan(working_dir, Privileges::Shared, Filter::Off, false);
    enter_and_report(plan, no_report)
}

fn probe_drop() -> ! {
    let other = rustix::process::geteuid().as_raw().wrapping_add(4242);
    let plan = probe_plan(None, Privileges::DropTo(other), Filter::Off, false);
    enter_and_report(plan, no_report)
}

// --------------------------------------------------------------- the parent

fn check_dumpable() -> Result<(), String> {
    let output = spawn_probe(DUMPABLE, None)?;
    expect_ready(&output)?;
    expect_fact(&output, "dumpable", "false")
}

fn check_seccomp() -> Result<(), String> {
    let output = spawn_probe(SECCOMP, None)?;
    expect_ready(&output)?;
    expect_fact(&output, "seccomp", "2")
}

fn check_group_leader() -> Result<(), String> {
    let output = spawn_probe(GROUP_LEADER, None)?;
    expect_ready(&output)?;
    let pid = fact(&output, "pid");
    let pgrp = fact(&output, "pgrp");
    ensure(pid.is_some() && pid == pgrp, || {
        format!("the probe is not its own process-group leader (pid {pid:?}, pgrp {pgrp:?})")
    })?;
    let parent = std::process::id().to_string();
    ensure(pid.as_deref() != Some(parent.as_str()), || {
        "the probe reported this process's pid, not a re-exec's".to_string()
    })
}

fn check_symlink_cwd() -> Result<(), String> {
    let scratch = Scratch::new("symlink-cwd")?;
    let real = scratch.dir.join("real");
    std::fs::create_dir(&real).map_err(|err| format!("the real directory: {err}"))?;
    let link = scratch.dir.join("link");
    symlink(&real, &link).map_err(|err| format!("the symlink: {err}"))?;

    let control = spawn_probe(SYMLINK_CWD, Some(real.as_path()))?;
    expect_ready(&control).map_err(|why| {
        format!("a real directory was refused, so the refusal below proves nothing: {why}")
    })?;
    expect_refused(&spawn_probe(SYMLINK_CWD, Some(link.as_path()))?)
}

fn check_drop() -> Result<(), String> {
    let euid = rustix::process::geteuid().as_raw();
    ensure(euid != 0, || {
        "run the suite as a non-root uid: as root the drop to another uid succeeds, \
         so the refusal cannot be observed"
            .to_string()
    })?;
    expect_refused(&spawn_probe(DROP, None)?)
}

/// Re-execs this binary as the probe for `case`, with `path` for it if given.
fn spawn_probe(case: &str, path: Option<&Path>) -> Result<Output, String> {
    let exe = std::env::current_exe().map_err(|err| format!("this binary's path: {err}"))?;
    let mut command = Command::new(exe);
    command
        .args(["--exact", case])
        .env(PROBE_VAR, case)
        .stdin(Stdio::null());
    if let Some(path) = path {
        command.env(PATH_VAR, path);
    }
    command
        .output()
        .map_err(|err| format!("spawning the probe for {case}: {err}"))
}

fn ensure(condition: bool, message: impl FnOnce() -> String) -> Result<(), String> {
    if condition { Ok(()) } else { Err(message()) }
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The probe reached `READY`.
fn expect_ready(output: &Output) -> Result<(), String> {
    ensure(stdout_of(output).contains(READY), || {
        format!(
            "the probe never printed `{READY}`\nstdout:\n{}\nstderr:\n{}",
            stdout_of(output),
            stderr_of(output),
        )
    })
}

/// The probe was refused: no `READY`, a non-zero exit, and its name on stderr.
fn expect_refused(output: &Output) -> Result<(), String> {
    ensure(!stdout_of(output).contains(READY), || {
        format!("the probe printed `{READY}` where a refusal was expected")
    })?;
    ensure(!output.status.success(), || {
        "the refused probe exited 0".to_string()
    })?;
    ensure(
        stderr_of(output).contains(&format!("{PROBE_NAME}:")),
        || {
            format!(
                "the refusal does not name the probe\nstderr:\n{}",
                stderr_of(output)
            )
        },
    )
}

/// The value a probe reported as `key=value`.
fn fact(output: &Output, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    stdout_of(output)
        .split_whitespace()
        .find_map(|token| token.strip_prefix(prefix.as_str()))
        .map(str::to_string)
}

fn expect_fact(output: &Output, key: &str, want: &str) -> Result<(), String> {
    let got = fact(output, key);
    ensure(got.as_deref() == Some(want), || {
        format!(
            "`{key}` is {got:?}, expected `{want}`\nstdout:\n{}",
            stdout_of(output)
        )
    })
}

/// A directory under the workspace's own target tree, removed when dropped.
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Result<Self, String> {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("child-sequence-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)
            .map_err(|err| format!("the scratch directory {}: {err}", dir.display()))?;
        Ok(Self { dir })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
