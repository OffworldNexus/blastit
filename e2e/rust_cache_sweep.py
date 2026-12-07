"""Proves `scripts/rust-cache-sweep`, the reference copy of the host's build-cache sweeper,
keeps a build directory that a `scripts/cargo-job.sh` job is using, deletes an idle one,
and never reaches outside its roots (#489):

    uv run --no-project e2e/rust_cache_sweep.py

Real subprocesses: the real sweep script with `SWEEP_ROOTS` pointed at a scratch
worktree, and the real `cargo-job.sh` holding its lock in that worktree. No cargo runs
here, and the host's own sweeper is never run. Ordering comes from FIFOs the test blocks
on, never from sleeps. A watchdog bounds every test, so a broken script fails instead of
hanging.
"""

from __future__ import annotations

import fcntl
import os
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
SWEEP = ROOT / "scripts" / "rust-cache-sweep"
JOB = ROOT / "scripts" / "cargo-job.sh"
WATCHDOG_S = 300
HAS_FLOCK = shutil.which("flock") is not None
DEVNULL = subprocess.DEVNULL
LOCK_FILES = (".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock")


def scratch(prefix: str) -> Path:
    return Path(os.path.realpath(tempfile.mkdtemp(prefix=prefix)))


def quote(path: Path) -> str:
    return shlex.quote(str(path))


def build_dir(path: Path) -> Path:
    """A profile directory as cargo leaves it between builds: locks and a binary."""
    path.mkdir(parents=True)
    for name in LOCK_FILES:
        (path / name).touch()
    (path / "blastit").write_text("built\n")
    return path


@unittest.skipUnless(HAS_FLOCK, "flock(1) is missing: the sweep cannot take its locks")
class RustCacheSweep(unittest.TestCase):
    def setUp(self) -> None:
        self.base = scratch("rust-cache-sweep-")
        self.root = self.base / "worktree"
        self.root.mkdir()
        # Outside the roots the tests give the sweep: nothing in here may be touched.
        self.outside = scratch("rust-cache-sweep-outside-")
        self.procs: list[subprocess.Popen[str]] = []
        self.watchdog = threading.Timer(WATCHDOG_S, self._expired)
        self.watchdog.daemon = True
        self.watchdog.start()

    def tearDown(self) -> None:
        self.watchdog.cancel()
        self._kill_groups()
        shutil.rmtree(self.base, ignore_errors=True)
        shutil.rmtree(self.outside, ignore_errors=True)

    def _kill_groups(self) -> None:
        # Every job is its own process group, so one killpg reaches what it left behind.
        for proc in self.procs:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except (ProcessLookupError, PermissionError):
                pass
            proc.wait()

    def _expired(self) -> None:
        self._kill_groups()
        print(
            f"rust_cache_sweep: a test outlived {WATCHDOG_S} s; killed", file=sys.stderr
        )
        os._exit(124)

    def sweep(self, *, roots: str | None = None, cargo_homes: str = "") -> list[str]:
        """Runs the real sweep. Its only root is the scratch worktree unless named."""
        env = {k: v for k, v in os.environ.items() if not k.startswith("SWEEP_")}
        env["SWEEP_ROOTS"] = str(self.root) if roots is None else roots
        env["SWEEP_CARGO_HOMES"] = cargo_homes
        done = subprocess.run(
            ["bash", str(SWEEP)],
            cwd=self.base,
            env=env,
            capture_output=True,
            text=True,
            timeout=WATCHDOG_S,
            check=False,
        )
        self.assertEqual(done.returncode, 0, done.stderr)
        return done.stdout.splitlines()

    def start_job(
        self, command: list[str], *, target: Path | None = None
    ) -> subprocess.Popen[str]:
        """Runs `command` as a real cargo-job.sh job in the scratch worktree."""
        env = {
            k: v
            for k, v in os.environ.items()
            if k not in ("BLASTIT_CARGO_JOB", "CARGO_TARGET_DIR")
        }
        env["CARGO_JOB_ROOT"] = str(self.root)
        if target is not None:
            env["CARGO_TARGET_DIR"] = str(target)
        proc: subprocess.Popen[str] = subprocess.Popen(
            [str(JOB), *command],
            cwd=self.root,
            env=env,
            stdout=DEVNULL,
            stderr=DEVNULL,
            start_new_session=True,
            text=True,
        )
        self.procs.append(proc)
        return proc

    def test_a_an_idle_profile_directory_in_the_roots_is_deleted(self) -> None:
        target = build_dir(self.root / "target" / "debug")
        lines = self.sweep()
        self.assertIn(f"Deleted {target}", lines)
        self.assertFalse(target.exists())

    def test_b_the_sweep_never_touches_anything_outside_its_roots(self) -> None:
        inside = build_dir(self.root / "target" / "debug")
        outside = build_dir(self.outside / "target" / "debug")
        home = self.outside / ".cargo"
        (home / "registry").mkdir(parents=True)
        lines = self.sweep(cargo_homes="")
        self.assertIn(f"Deleted {inside}", lines)
        self.assertFalse(inside.exists())
        self.assertTrue((outside / "blastit").is_file())
        self.assertTrue((home / "registry").is_dir())
        self.assertFalse(any("crate caches" in line for line in lines), lines)
        self.assertFalse(any(str(self.outside) in line for line in lines), lines)

    def test_c_an_empty_root_list_searches_nothing_not_the_working_directory(
        self,
    ) -> None:
        # `find` with no paths searches `.`; an empty SWEEP_ROOTS must never reach it.
        target = build_dir(self.base / "target" / "debug")
        lines = self.sweep(roots="", cargo_homes="")
        self.assertFalse(any(line.startswith(("Deleted", "In use")) for line in lines))
        self.assertTrue((target / "blastit").is_file())

    def test_d_a_running_cargo_job_keeps_its_profile_directory_until_it_ends(
        self,
    ) -> None:
        target = build_dir(self.root / "target" / "debug")
        held, release = self.base / "held", self.base / "release"
        os.mkfifo(held)
        os.mkfifo(release)
        job = self.start_job(
            [
                "sh",
                "-c",
                f"echo held > {quote(held)}; read line < {quote(release)}",
            ]
        )
        with open(held) as fifo:
            self.assertEqual(fifo.readline(), "held\n")

        # The job holds its lock for the whole run, tests included, while cargo's own
        # locks on target/debug are free: the sweep must keep the directory anyway.
        self.assertIn(f"In use, kept {target}", self.sweep(cargo_homes=""))
        self.assertTrue((target / "blastit").is_file())

        with open(release, "w") as fifo:
            fifo.write("go\n")
        self.assertEqual(job.wait(timeout=WATCHDOG_S), 0)
        self.assertIn(f"Deleted {target}", self.sweep(cargo_homes=""))
        self.assertFalse(target.exists())

    def test_e_a_held_cargo_lock_keeps_its_profile_directory(self) -> None:
        target = build_dir(self.root / "target" / "debug")
        fd = os.open(target / ".cargo-lock", os.O_RDONLY)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            self.assertIn(f"In use, kept {target}", self.sweep(cargo_homes=""))
            self.assertTrue((target / "blastit").is_file())
        finally:
            os.close(fd)
        self.assertIn(f"Deleted {target}", self.sweep(cargo_homes=""))

    def test_f_the_cargo_home_override_is_the_only_home_swept(self) -> None:
        home = self.base / "cargo-home"
        (home / "registry" / "index").mkdir(parents=True)
        (home / "registry" / "index" / "config.json").write_text("{}\n")
        lines = self.sweep(cargo_homes=str(home))
        self.assertIn(f"Deleted the crate caches in {home}", lines)
        self.assertFalse((home / "registry").exists())

    def test_g_a_target_outside_the_job_root_is_kept_while_the_job_runs(self) -> None:
        # The job's own lock sits in its worktree root, which is not above this target:
        # the target's `.cargo-job.lock` is the one the sweep must see (#489).
        target = build_dir(self.outside / "target" / "debug")
        held, release = self.base / "held", self.base / "release"
        os.mkfifo(held)
        os.mkfifo(release)
        job = self.start_job(
            ["sh", "-c", f"echo held > {quote(held)}; read line < {quote(release)}"],
            target=self.outside / "target",
        )
        with open(held) as fifo:
            self.assertEqual(fifo.readline(), "held\n")

        self.assertIn(f"In use, kept {target}", self.sweep(roots=str(self.outside)))
        self.assertTrue((target / "blastit").is_file())

        with open(release, "w") as fifo:
            fifo.write("go\n")
        self.assertEqual(job.wait(timeout=WATCHDOG_S), 0)
        self.assertIn(f"Deleted {target}", self.sweep(roots=str(self.outside)))
        self.assertFalse(target.exists())


if __name__ == "__main__":
    unittest.main(verbosity=2)
