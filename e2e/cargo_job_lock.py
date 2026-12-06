"""Proves `scripts/cargo-job.sh` runs one cargo job at a time per worktree and reports a
`target/debug` or `target/debug/blastit` that vanishes during a job (#489):

    uv run --no-project e2e/cargo_job_lock.py

Real subprocesses of the real script, in a scratch worktree root (`CARGO_JOB_ROOT`).
No cargo runs here. Ordering comes from FIFOs and pipes the test blocks on, never from
sleeps. A watchdog bounds every test, so a broken script fails instead of hanging.
"""

from __future__ import annotations

import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts" / "cargo-job.sh"
WATCHDOG_S = 300
HAS_FLOCK = shutil.which("flock") is not None
HAS_PROC = os.path.isdir("/proc/self")
PIPE = subprocess.PIPE
DEVNULL = subprocess.DEVNULL
NO_FLOCK_TOOLS = ("bash", "sh", "dirname", "readlink", "cat", "date", "rm")


def quote(path: Path) -> str:
    return shlex.quote(str(path))


class CargoJobLock(unittest.TestCase):
    def setUp(self) -> None:
        self.root = Path(os.path.realpath(tempfile.mkdtemp(prefix="cargo-job-lock-")))
        (self.root / "target" / "debug").mkdir(parents=True)
        (self.root / "target" / "debug" / "blastit").write_text("first build\n")
        self.procs: list[subprocess.Popen[str]] = []
        self.watchdog = threading.Timer(WATCHDOG_S, self._expired)
        self.watchdog.daemon = True
        self.watchdog.start()

    def tearDown(self) -> None:
        self.watchdog.cancel()
        self._kill_groups()
        shutil.rmtree(self.root, ignore_errors=True)

    def _kill_groups(self) -> None:
        # Kills what a test left behind too (a background child of a job): every job
        # is its own process group, so one killpg reaches the whole tree.
        for proc in self.procs:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except (ProcessLookupError, PermissionError):
                pass
            proc.wait()

    def _expired(self) -> None:
        self._kill_groups()
        print(f"cargo_job_lock: a job outlived {WATCHDOG_S} s; killed", file=sys.stderr)
        os._exit(124)

    def start(
        self,
        command: list[str],
        *,
        env: dict[str, str] | None = None,
        stdout: int = DEVNULL,
        stderr: int = DEVNULL,
    ) -> subprocess.Popen[str]:
        """Runs `command` through the real script, in the scratch root."""
        base = {
            k: v
            for k, v in os.environ.items()
            if k not in ("BLASTIT_CARGO_JOB", "CARGO_TARGET_DIR")
        }
        base["CARGO_JOB_ROOT"] = str(self.root)
        base.update(env or {})
        proc: subprocess.Popen[str] = subprocess.Popen(
            [str(SCRIPT), *command],
            cwd=self.root,
            env=base,
            stdout=stdout,
            stderr=stderr,
            start_new_session=True,
            text=True,
        )
        self.procs.append(proc)
        return proc

    def fifo(self, name: str) -> Path:
        path = self.root / name
        os.mkfifo(path)
        return path

    def holder(self, held: Path, release: Path, done: Path) -> subprocess.Popen[str]:
        """A job that holds the lock until the test writes to `release`."""
        script = (
            f"echo held > {quote(held)}; "
            f"read line < {quote(release)}; "
            f"echo done > {quote(done)}"
        )
        return self.start(["sh", "-c", script])

    def expect_held(self, held: Path) -> None:
        with open(held) as fifo:
            self.assertEqual(fifo.readline(), "held\n")

    def release(self, release: Path) -> None:
        with open(release, "w") as fifo:
            fifo.write("go\n")

    @unittest.skipUnless(HAS_FLOCK, "flock(1) is missing: no lock is taken here")
    def test_a_second_job_waits_for_the_first_and_runs_after_it(self) -> None:
        held, release = self.fifo("held"), self.fifo("release")
        done = self.root / "first.done"
        first = self.holder(held, release, done)
        self.expect_held(held)

        second = self.start(
            [
                "sh",
                "-c",
                f"if [ -e {quote(done)} ]; then echo after; else echo before; fi",
            ],
            stdout=PIPE,
            stderr=PIPE,
        )
        waiting = second.stderr.readline()
        self.assertTrue(
            waiting.startswith(f"cargo-job: waiting for {first.pid} sh -c "),
            waiting,
        )
        # Blocked in flock(2): the second command cannot have finished yet.
        self.assertIsNone(second.poll())

        self.release(release)
        self.assertEqual(first.wait(timeout=WATCHDOG_S), 0)
        out, err = second.communicate(timeout=WATCHDOG_S)
        self.assertEqual(second.returncode, 0)
        self.assertEqual(out, "after\n")
        self.assertEqual(err, "")

    @unittest.skipUnless(HAS_PROC, "the tripwire lists processes from /proc")
    def test_b_vanished_target_debug_prints_a_tripwire_logs_it_and_keeps_the_status(
        self,
    ) -> None:
        # A process named `rustc` whose working directory is the worktree, alive when
        # the job ends. Popen returns only after exec, so its comm is already `rustc`.
        rustc = self.root / "rustc"
        os.symlink(shutil.which("sleep") or "/bin/sleep", rustc)
        stub = subprocess.Popen(
            [str(rustc), "600"],
            cwd=self.root,
            stdout=DEVNULL,
            stderr=DEVNULL,
            start_new_session=True,
        )
        self.procs.append(stub)

        command = "rm -rf target/debug; exit 3"
        job = self.start(["sh", "-c", command], stderr=PIPE)
        _, err = job.communicate(timeout=WATCHDOG_S)
        self.assertEqual(job.returncode, 3)
        self.assertEqual(
            [line for line in err.splitlines() if "TRIPWIRE" in line],
            [f"TRIPWIRE: target/debug vanished during: sh -c {command}"],
        )

        # The directory is named once: its binary went with it.
        log_path = self.root / ".cargo-job.log"
        lines = log_path.read_text().splitlines()
        self.assertEqual(len(lines), 1, lines)
        pattern = (
            r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z TRIPWIRE target/debug vanished during: "
            + re.escape(f"sh -c {command}")
            + "; processes: "
        )
        self.assertRegex(lines[0], pattern)
        self.assertIn(f"{stub.pid} rustc", lines[0])

    def test_b2_a_binary_removed_inside_a_present_dir_is_a_tripwire(self) -> None:
        command = "rm -f target/debug/blastit; exit 4"
        job = self.start(["sh", "-c", command], stderr=PIPE)
        _, err = job.communicate(timeout=WATCHDOG_S)
        self.assertEqual(job.returncode, 4)
        self.assertEqual(
            [line for line in err.splitlines() if "TRIPWIRE" in line],
            [f"TRIPWIRE: target/debug/blastit vanished during: sh -c {command}"],
        )
        lines = (self.root / ".cargo-job.log").read_text().splitlines()
        self.assertEqual(len(lines), 1, lines)
        self.assertRegex(
            lines[0],
            r"TRIPWIRE target/debug/blastit vanished during: "
            + re.escape(f"sh -c {command}")
            + "; processes: ",
        )

    def test_b3_a_legitimate_replace_inside_the_job_prints_no_tripwire(self) -> None:
        # Cargo's own uplift: remove the binary, then link a new one in the same dir.
        # The inode changes; the path does not vanish, so nothing is reported.
        job = self.start(
            [
                "sh",
                "-c",
                "rm -f target/debug/blastit; echo second build > target/debug/blastit",
            ],
            stderr=PIPE,
        )
        _, err = job.communicate(timeout=WATCHDOG_S)
        self.assertEqual((job.returncode, err), (0, ""))
        self.assertEqual(
            (self.root / "target" / "debug" / "blastit").read_text(), "second build\n"
        )
        self.assertFalse((self.root / ".cargo-job.log").exists())

    def test_c_a_job_that_keeps_target_debug_reports_nothing_and_keeps_its_status(
        self,
    ) -> None:
        job = self.start(["sh", "-c", "exit 5"], stderr=PIPE)
        _, err = job.communicate(timeout=WATCHDOG_S)
        self.assertEqual(job.returncode, 5)
        self.assertNotIn("TRIPWIRE", err)
        self.assertFalse((self.root / ".cargo-job.log").exists())

    @unittest.skipUnless(HAS_FLOCK, "flock(1) is missing: no lock is taken here")
    def test_d_a_job_nested_in_this_worktrees_locked_job_runs_without_the_lock(
        self,
    ) -> None:
        held, release = self.fifo("held"), self.fifo("release")
        done = self.root / "first.done"
        first = self.holder(held, release, done)
        self.expect_held(held)

        nested = self.start(
            ["sh", "-c", "echo nested"],
            env={"BLASTIT_CARGO_JOB": str(self.root)},
            stdout=PIPE,
            stderr=PIPE,
        )
        out, err = nested.communicate(timeout=WATCHDOG_S)
        self.assertEqual((nested.returncode, out, err), (0, "nested\n", ""))

        self.release(release)
        self.assertEqual(first.wait(timeout=WATCHDOG_S), 0)

    @unittest.skipUnless(HAS_FLOCK, "flock(1) is missing: no lock is taken here")
    def test_d2_a_BLASTIT_CARGO_JOB_naming_another_worktree_still_takes_the_lock(
        self,
    ) -> None:
        held, release = self.fifo("held"), self.fifo("release")
        done = self.root / "first.done"
        first = self.holder(held, release, done)
        self.expect_held(held)

        other = self.start(
            ["sh", "-c", "echo other"],
            env={"BLASTIT_CARGO_JOB": "/elsewhere/else"},
            stdout=PIPE,
            stderr=PIPE,
        )
        waiting = other.stderr.readline()
        self.assertTrue(
            waiting.startswith(f"cargo-job: waiting for {first.pid} sh -c "),
            waiting,
        )
        self.assertIsNone(other.poll())

        self.release(release)
        self.assertEqual(first.wait(timeout=WATCHDOG_S), 0)
        out, _ = other.communicate(timeout=WATCHDOG_S)
        self.assertEqual((other.returncode, out), (0, "other\n"))

    @unittest.skipUnless(HAS_FLOCK, "flock(1) is missing: no lock is taken here")
    def test_e_a_background_child_of_a_job_does_not_hold_the_lock(self) -> None:
        # The job leaves `sleep` running and exits. The child's descriptor for the lock
        # was closed, so the next job must get the lock within the watchdog; a leaked
        # descriptor would hold it for the 600 s the sleep runs.
        first = self.start(["sh", "-c", "sleep 600 & exit 0"])
        self.assertEqual(first.wait(timeout=WATCHDOG_S), 0)

        second = self.start(["sh", "-c", "echo second"], stdout=PIPE, stderr=PIPE)
        out, err = second.communicate(timeout=WATCHDOG_S)
        self.assertEqual((second.returncode, out, err), (0, "second\n", ""))

    def test_f_without_flock_the_job_runs_unlocked_and_says_so(self) -> None:
        # Real script, PATH without flock(1): the command runs, the one-line notice is
        # printed, and no lock file is taken.
        bindir = self.root / "bin"
        bindir.mkdir()
        for tool in NO_FLOCK_TOOLS:
            found = shutil.which(tool)
            if found is None:
                self.skipTest(
                    f"{tool} is missing, so the no-flock PATH cannot be built"
                )
            os.symlink(found, bindir / tool)
        env = {"PATH": str(bindir), "CARGO_JOB_ROOT": str(self.root)}
        job = subprocess.Popen(
            [str(SCRIPT), "sh", "-c", "echo ran"],
            cwd=self.root,
            env=env,
            stdout=PIPE,
            stderr=PIPE,
            text=True,
            start_new_session=True,
        )
        self.procs.append(job)
        out, err = job.communicate(timeout=WATCHDOG_S)
        self.assertEqual((job.returncode, out), (0, "ran\n"))
        self.assertEqual(
            err, "cargo-job: no flock(1); cargo jobs are not serialised on this host\n"
        )
        self.assertFalse((self.root / ".cargo-job.lock").exists())


if __name__ == "__main__":
    unittest.main(verbosity=2)
