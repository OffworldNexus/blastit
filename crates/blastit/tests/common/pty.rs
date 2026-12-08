//! A real pseudo-terminal for the tests that tell a terminal from a pipe.
//!
//! The pair comes from rustix (`openpt`, `grantpt`, `unlockpt`, `ptsname`), and the
//! window size from `tcsetwinsize`, so no `script(1)` is needed and the test runs on
//! any host. The binary gets the slave as its stdout and stderr, which makes both
//! streams terminals (`IsTerminal`, `TIOCGWINSZ`); the test reads what it wrote from
//! the master.
//!
//! Included by path from a test file that allows `clippy::expect_used`.

use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::thread;
use std::time::Duration;

use rustix::fs::{Mode, OFlags, open};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{Winsize, tcsetwinsize};

/// How long the binary may run under the pty before the test kills it.
const LIMIT: Duration = Duration::from_secs(60);

/// Runs `binary` with `arguments` in `dir` on a fresh pseudo-terminal.
///
/// The environment is exactly `environment` on top of a fixed `PATH`. `columns` sets the
/// terminal's width; `None` leaves the kernel's default, which reports no width. The
/// returned `stdout` holds everything the terminal carried (both streams of the binary
/// arrive on it), and `stderr` is empty.
pub fn run(
    binary: &str,
    dir: &Path,
    arguments: &[&str],
    columns: Option<u16>,
    environment: &[(&str, &str)],
) -> Output {
    let (master, slave) = pair(columns);
    let mut command = Command::new(binary);
    command
        .args(arguments)
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/local/bin")
        .envs(environment.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::from(
            slave.try_clone().expect("duplicate the pty slave"),
        ))
        .stderr(Stdio::from(slave));
    let mut child = command.spawn().expect("run the binary on the pty");
    // The parent's copies of the slave go now, so the master reads to its end when the
    // binary exits.
    drop(command);
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        // Linux reports the last slave closed as `EIO`, after the bytes written before
        // it: whatever was read is the terminal's output.
        let _ = File::from(master).read_to_end(&mut bytes);
        bytes
    });
    let status = wait(&mut child);
    let stdout = reader.join().expect("read the pty to its end");
    Output {
        status,
        stdout,
        stderr: Vec::new(),
    }
}

/// A new pty master and its slave, sized to `columns` when given.
fn pair(columns: Option<u16>) -> (OwnedFd, OwnedFd) {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("open a pty master");
    grantpt(&master).expect("grant the pty slave");
    unlockpt(&master).expect("unlock the pty slave");
    let name = ptsname(&master, Vec::new()).expect("name the pty slave");
    let slave = open(
        name.as_c_str(),
        OFlags::RDWR | OFlags::NOCTTY,
        Mode::empty(),
    )
    .expect("open the pty slave");
    if let Some(columns) = columns {
        tcsetwinsize(
            &slave,
            Winsize {
                ws_row: 24,
                ws_col: columns,
                ws_xpixel: 0,
                ws_ypixel: 0,
            },
        )
        .expect("set the pty width");
    }
    (master, slave)
}

/// Waits for the binary. `wait_or_kill` kills and reaps it when it outlives [`LIMIT`],
/// and then the test fails, because a binary that never exits is a bug.
fn wait(child: &mut Child) -> ExitStatus {
    blastit_testkit::child::wait_or_kill(child, LIMIT).unwrap_or_else(|| {
        panic!("the binary ran longer than {LIMIT:?} under the pty and was killed")
    })
}
