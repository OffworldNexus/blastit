"""Offline proofs for tools/load_rig.py, run against fake doctl, ssh and ssh-keygen.

The shims in tools/tests/bin come first on PATH. They record every call in a log and answer
from a state directory, so no test reaches the network or a real droplet. The fake doctl
hands out droplet 777001 and ssh key 4242. The other droplet ids are placeholders for
droplets the account already has: the rig must never delete them.

Most tests run the tool as a child process, and signal its process group. Timeout tests run
`load_rig.main` in this process, so they can patch a timeout constant down to a second.

Run with `make docs-unit`, or `uv run --no-project python -m unittest tools/tests/test_load_rig.py`.
"""

from __future__ import annotations

import contextlib
import fcntl
import io
import json
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import time
import unittest
from datetime import UTC, datetime, timedelta
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
TOOL = ROOT / "tools" / "load_rig.py"
SHIMS = Path(__file__).resolve().parent / "bin"
sys.path.insert(0, str(TOOL.parent))
import load_rig

RIG_DROPLET = "777001"
RIG_KEY = "4242"
EXISTING_A = "900000001"
EXISTING_B = "900000002"
SIZES = json.dumps(
    [
        {
            "slug": "c-8",
            "vcpus": 8,
            "price_hourly": 0.25,
            "regions": ["nyc1"],
            "available": True,
        },
        {
            "slug": "c-16",
            "vcpus": 16,
            "price_hourly": 0.5,
            "regions": ["nyc1"],
            "available": True,
        },
        {
            "slug": "c-32",
            "vcpus": 32,
            "price_hourly": 1.0,
            "regions": ["nyc1"],
            "available": True,
        },
    ]
)
DELETE = re.compile(r"doctl compute (droplet|ssh-key) delete (\S+) --force")
CREATE = re.compile(
    r"doctl compute droplet create (blastit-load-[0-9a-f]{8}) .*--tag-names (\S+)"
)


def droplet(
    droplet_id: str, name: str, tags: list[str], days_old: float
) -> dict[str, object]:
    created = datetime.now(UTC) - timedelta(days=days_old)
    return {
        "id": int(droplet_id),
        "name": name,
        "tags": tags,
        "created_at": created.strftime("%Y-%m-%dT%H:%M:%SZ"),
        "networks": {"v4": [{"type": "public", "ip_address": "192.0.2.99"}]},
    }


class LoadRigTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="load-rig-test-"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.state = self.tmp / "state"
        self.results = self.tmp / "results"
        self.log = self.tmp / "calls.log"
        self.home = self.tmp / "home"
        self.repo = self.tmp / "repo"
        for path in (self.state, self.results, self.home, self.tmp / "tmp", self.repo):
            path.mkdir()
        self.log.touch()
        (self.results / "run.log").write_text("ran on the droplet\n")
        (self.state / "sizes.json").write_text(SIZES)
        self.set_droplets([])
        for shim in SHIMS.iterdir():
            shim.chmod(0o755)
        self.env = {
            k: v for k, v in os.environ.items() if k != "DIGITALOCEAN_ACCESS_TOKEN"
        }
        self.env.update(
            PATH=f"{SHIMS}{os.pathsep}{os.environ['PATH']}",
            HOME=str(self.home),
            TMPDIR=str(self.tmp / "tmp"),
            FAKE_LOG=str(self.log),
            FAKE_STATE=str(self.state),
            FAKE_RESULTS=str(self.results),
            DIGITALOCEAN_ACCESS_TOKEN="fake-token-for-tests",
            GIT_AUTHOR_NAME="load-rig-test",
            GIT_AUTHOR_EMAIL="load-rig-test@example.invalid",
            GIT_COMMITTER_NAME="load-rig-test",
            GIT_COMMITTER_EMAIL="load-rig-test@example.invalid",
        )
        self.git("init", "-q")
        (self.repo / "a.txt").write_text("committed\n")
        self.commit("a.txt")

    # --- helpers -----------------------------------------------------------------------

    def git(self, *args: str) -> None:
        subprocess.run(
            ["git", "-C", str(self.repo), *args],
            env=self.env,
            check=True,
            capture_output=True,
        )

    def commit(self, *paths: str) -> None:
        self.git("add", "--", *paths)
        self.git("commit", "-q", "-m", "test")

    def tool(
        self, *args: str, extra: dict[str, str] | None = None
    ) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, str(TOOL), *args],
            cwd=self.repo,
            env={**self.env, **(extra or {})},
            capture_output=True,
            text=True,
            timeout=120,
            check=False,
        )

    def start(
        self, *args: str, extra: dict[str, str] | None = None
    ) -> subprocess.Popen[str]:
        """Start the tool in its own session, so the test can signal its whole group."""
        proc = subprocess.Popen(
            [sys.executable, str(TOOL), *args],
            cwd=self.repo,
            env={**self.env, **(extra or {})},
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        )
        self.addCleanup(self.kill_group, proc)
        return proc

    @staticmethod
    def kill_group(proc: subprocess.Popen[str]) -> None:
        if proc.poll() is None:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(proc.pid, signal.SIGKILL)

    def in_process(
        self,
        *args: str,
        extra: dict[str, str] | None = None,
        patches: tuple[tuple[str, object], ...] = (),
    ) -> tuple[int, str, str]:
        """Run load_rig.main in this process, with some module constants patched."""
        env = {**self.env, **(extra or {})}
        out, err = io.StringIO(), io.StringIO()
        saved_mask = signal.pthread_sigmask(signal.SIG_BLOCK, [])
        saved_handlers = {sig: signal.getsignal(sig) for sig in load_rig.SIGNALS}
        saved_tmp, saved_cwd = tempfile.tempdir, os.getcwd()
        try:
            with (
                mock.patch.dict(os.environ, env, clear=True),
                contextlib.ExitStack() as stack,
            ):
                for name, value in patches:
                    stack.enter_context(mock.patch.object(load_rig, name, value))
                tempfile.tempdir = None
                os.chdir(self.repo)
                with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                    rc = load_rig.main(list(args))
        finally:
            os.chdir(saved_cwd)
            tempfile.tempdir = saved_tmp
            signal.pthread_sigmask(signal.SIG_SETMASK, saved_mask)
            for sig, handler in saved_handlers.items():
                signal.signal(sig, handler)
        return rc, out.getvalue(), err.getvalue()

    def calls(self) -> list[str]:
        return self.log.read_text().splitlines()

    def deletes(self) -> list[tuple[str, str]]:
        return [m.groups() for c in self.calls() if (m := DELETE.fullmatch(c))]

    def wait_for(self, text: str) -> None:
        deadline = time.monotonic() + 60
        while text not in self.log.read_text():
            if time.monotonic() > deadline:
                self.fail(f"the run never reached {text!r}")
            time.sleep(0.1)

    def put(self, entry: dict[str, object]) -> None:
        (self.state / f"droplet-{entry['id']}.json").write_text(json.dumps(entry))

    def set_droplets(self, entries: list[dict[str, object]]) -> None:
        """The tag-filtered listing the fake doctl returns, and each droplet's own record."""
        (self.state / "tagged.json").write_text(json.dumps(entries))
        for entry in entries:
            self.put(entry)

    def interrupted(
        self,
        sig: signal.Signals,
        *,
        wait_for: str = "run-started",
        extra: dict[str, str] | None = None,
        second: bool = False,
    ) -> tuple[int, str]:
        """Start a run that hangs, signal its group, and return (exit code, stderr)."""
        proc = self.start(
            "run",
            "--branch",
            "HEAD",
            "--",
            "sleep",
            "600",
            extra={"FAKE_RUN_HANG": "1", **(extra or {})},
        )
        self.wait_for(wait_for)
        os.killpg(proc.pid, sig)
        if second:
            self.wait_for("doctl compute droplet delete")  # cleanup has started
            os.kill(proc.pid, sig)
        _, err = proc.communicate(timeout=120)
        return proc.returncode, err

    # --- run: the cleanup contract ------------------------------------------------------

    def test_dry_run_creates_and_deletes_nothing(self) -> None:
        result = self.tool("run", "--dry-run", "--branch", "HEAD", "--", "true")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("c-16", result.stdout)
        self.assertIn("region nyc1", result.stdout)
        self.assertEqual(self.calls(), ["doctl compute size list -o json"])

    def test_failed_command_deletes_only_its_own_droplet_and_key(self) -> None:
        result = self.tool(
            "run", "--branch", "HEAD", "--", "false", extra={"FAKE_RUN_RC": "7"}
        )
        self.assertEqual(result.returncode, 7, result.stderr)
        self.assertIn("size=c-16", result.stdout)
        self.assertIn("estimate", result.stdout)
        create = CREATE.search("\n".join(self.calls()))
        self.assertIsNotNone(create, self.calls())
        self.assertEqual(create.group(2), f"blastit-load,{create.group(1)}")
        self.assertEqual(
            self.deletes(), [("droplet", RIG_DROPLET), ("ssh-key", RIG_KEY)]
        )
        self.assertFalse(any("LEAK token" in c for c in self.calls()))
        out_dir = (
            Path(os.path.realpath(self.repo)) / "target" / "load-rig" / create.group(1)
        )
        self.assertTrue((out_dir / "run.log").exists())

    def test_sigterm_to_the_group_still_deletes_its_own_droplet_and_key(self) -> None:
        rc, err = self.interrupted(signal.SIGTERM)
        self.assertEqual(rc, 130, err)
        self.assertEqual(
            self.deletes(), [("droplet", RIG_DROPLET), ("ssh-key", RIG_KEY)]
        )

    def test_sigint_to_the_group_still_deletes_its_own_droplet_and_key(self) -> None:
        rc, err = self.interrupted(signal.SIGINT)
        self.assertEqual(rc, 130, err)
        self.assertEqual(
            self.deletes(), [("droplet", RIG_DROPLET), ("ssh-key", RIG_KEY)]
        )

    def test_sighup_to_the_group_still_deletes_its_own_droplet_and_key(self) -> None:
        rc, err = self.interrupted(signal.SIGHUP)
        self.assertEqual(rc, 130, err)
        self.assertEqual(
            self.deletes(), [("droplet", RIG_DROPLET), ("ssh-key", RIG_KEY)]
        )

    def test_a_second_sigterm_during_cleanup_still_deletes_by_id(self) -> None:
        rc, err = self.interrupted(
            signal.SIGTERM, extra={"FAKE_DELETE_SLEEP": "2"}, second=True
        )
        self.assertEqual(rc, 130, err)
        self.assertEqual(
            self.deletes(), [("droplet", RIG_DROPLET), ("ssh-key", RIG_KEY)]
        )
        self.assertFalse((self.state / f"droplet-{RIG_DROPLET}.json").exists())

    def test_an_interrupted_create_is_a_loud_leak_and_nothing_is_guessed(self) -> None:
        rc, err = self.interrupted(
            signal.SIGTERM,
            wait_for="doctl compute droplet create",
            extra={"FAKE_CREATE_HANG": "1"},
        )
        self.assertEqual(rc, 3, err)
        self.assertIn("LEAK?:", err)
        self.assertEqual(self.deletes(), [("ssh-key", RIG_KEY)])

    def test_an_api_refusal_of_the_create_is_a_plain_error_not_a_leak(self) -> None:
        result = self.tool(
            "run", "--branch", "HEAD", "--", "true", extra={"FAKE_CREATE_REFUSE": "1"}
        )
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertIn("422", result.stderr)
        self.assertNotIn("LEAK?", result.stderr)
        self.assertEqual(self.deletes(), [("ssh-key", RIG_KEY)])

    def test_a_get_404_on_stdout_is_read_as_deleted_with_no_leak(self) -> None:
        # doctl answers the post-delete `get` with the API error as JSON on stdout
        result = self.tool("run", "--branch", "HEAD", "--", "true")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("LEAK", result.stderr)
        self.assertNotIn("warning", result.stderr)
        self.assertEqual(
            self.deletes(), [("droplet", RIG_DROPLET), ("ssh-key", RIG_KEY)]
        )

    def test_a_404_on_delete_means_already_gone_with_no_leak(self) -> None:
        result = self.tool(
            "run", "--branch", "HEAD", "--", "true", extra={"FAKE_DELETE_GONE": "1"}
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("LEAK", result.stderr)
        self.assertNotIn("warning", result.stderr)
        self.assertEqual(
            self.deletes(), [("droplet", RIG_DROPLET), ("ssh-key", RIG_KEY)]
        )

    def test_a_droplet_without_its_tags_is_never_deleted(self) -> None:
        result = self.tool(
            "run", "--branch", "HEAD", "--", "true", extra={"FAKE_CREATE_NO_TAGS": "1"}
        )
        self.assertEqual(result.returncode, 3, result.stderr)
        self.assertIn("LEAK?:", result.stderr)
        self.assertEqual(self.deletes(), [("ssh-key", RIG_KEY)])

    def test_the_remote_cap_exits_124_and_deletes_the_droplet(self) -> None:
        result = self.tool(
            "run", "--branch", "HEAD", "--", "sleep", "9", extra={"FAKE_RUN_RC": "124"}
        )
        self.assertEqual(result.returncode, 124, result.stderr)
        self.assertEqual(
            self.deletes(), [("droplet", RIG_DROPLET), ("ssh-key", RIG_KEY)]
        )

    def test_the_local_cap_kills_the_ssh_child_and_exits_124(self) -> None:
        rc, _out, err = self.in_process(
            "run",
            "--branch",
            "HEAD",
            "--",
            "sleep",
            "600",
            extra={"FAKE_RUN_HANG": "1"},
            patches=(("_seconds_left", lambda _rig: 1), ("CAP_GRACE_SECONDS", 1)),
        )
        self.assertEqual(rc, 124, err)
        self.assertEqual(
            self.deletes(), [("droplet", RIG_DROPLET), ("ssh-key", RIG_KEY)]
        )

    def test_a_timeout_in_setup_still_prints_the_summary_and_cleans_up(self) -> None:
        rc, out, err = self.in_process(
            "run",
            "--branch",
            "HEAD",
            "--",
            "true",
            extra={"FAKE_TOOLCHAIN_HANG": "1"},
            patches=(("TOOLCHAIN_TIMEOUT", 1),),
        )
        self.assertEqual(rc, 2, err)
        self.assertIn("TimeoutExpired", err)
        self.assertNotIn("Traceback", err)
        self.assertIn("size=c-16", out)
        self.assertEqual(
            self.deletes(), [("droplet", RIG_DROPLET), ("ssh-key", RIG_KEY)]
        )

    def test_setup_waits_for_cloud_init_then_apt_with_the_lock_timeout_on_both_calls(
        self,
    ) -> None:
        # A fresh droplet's first boot holds the apt lock; setup must wait, not fail on it.
        lines = load_rig.SETUP_SCRIPT.splitlines()
        wait = lines.index("cloud-init status --wait >/dev/null 2>&1 || true")
        for verb in ("update -qq", "install -y -qq"):
            (call,) = [
                line for line in lines if line.startswith("apt-get") and verb in line
            ]
            self.assertIn("-o DPkg::Lock::Timeout=600", call)
            self.assertLess(wait, lines.index(call))

    def test_the_droplet_gets_only_the_committed_tree(self) -> None:
        (self.repo / "a.txt").write_text("EDITED\n")  # an uncommitted edit
        (self.repo / ".env").write_text("SECRET=1\n")  # an untracked secret
        (self.repo / "scratch.txt").write_text("x\n")  # untracked
        result = self.tool("run", "--branch", "HEAD", "--", "true")
        self.assertEqual(result.returncode, 0, result.stderr)
        with tarfile.open(self.state / "tree.tar") as tar:
            names = tar.getnames()
            content = tar.extractfile("a.txt").read().decode()  # type: ignore[union-attr]
        self.assertIn("a.txt", names)
        self.assertNotIn(".env", names)
        self.assertNotIn("scratch.txt", names)
        self.assertEqual(content, "committed\n")

    def test_a_single_argument_runs_as_shell_text_and_its_status_comes_back(
        self,
    ) -> None:
        result = self.tool(
            "run",
            "--branch",
            "HEAD",
            "--",
            "echo hi; exit 7",
            extra={"FAKE_RUN_EXEC": "1"},
        )
        self.assertEqual(result.returncode, 7, result.stderr)
        self.assertIn("hi", result.stdout)

    def test_several_arguments_are_argv_and_stay_quoted(self) -> None:
        result = self.tool(
            "run",
            "--branch",
            "HEAD",
            "--",
            "echo",
            "one;two",
            extra={"FAKE_RUN_EXEC": "1"},
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("one;two", result.stdout)

    def test_a_quote_inside_one_argument_stays_shell_text(self) -> None:
        result = self.tool(
            "run",
            "--branch",
            "HEAD",
            "--",
            "echo 'quoted arg'",
            extra={"FAKE_RUN_EXEC": "1"},
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("quoted arg", result.stdout)

    def test_the_dry_run_shows_a_single_argument_as_the_command_that_runs(self) -> None:
        result = self.tool(
            "run", "--dry-run", "--branch", "HEAD", "--", "echo hi; exit 7"
        )
        self.assertIn("run      echo hi; exit 7", result.stdout)

    def test_a_committed_env_file_is_refused_before_anything_is_created(self) -> None:
        (self.repo / ".env").write_text("SECRET=1\n")
        self.commit(".env")
        result = self.tool("run", "--branch", "HEAD", "--", "true")
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertIn(".env", result.stderr)
        self.assertFalse(any("create" in c for c in self.calls()))

    def test_no_cpu_size_in_the_default_region_refuses_instead_of_taking_a_gpu(
        self,
    ) -> None:
        cheap = {
            "slug": "c-16",
            "vcpus": 16,
            "price_hourly": 0.5,
            "regions": ["ams3"],
            "available": True,
        }
        gpu = {
            "slug": "gpu-h100x1-80gb",
            "vcpus": 20,
            "price_hourly": 4.41,
            "regions": ["nyc1"],
            "available": True,
        }
        (self.state / "sizes.json").write_text(json.dumps([cheap, gpu]))
        result = self.tool("run", "--branch", "HEAD", "--", "true")
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertIn("c-16", result.stderr)
        self.assertIn("ams3", result.stderr)
        self.assertNotIn("gpu", result.stderr)
        self.assertFalse(any("create" in c for c in self.calls()))

    def test_make_passes_cmd_as_exactly_one_argument(self) -> None:
        for cmd in (
            "cargo --version; echo hi; exit 7",
            "echo 'a b'; printf '%s' \"it's\"",
        ):
            made = subprocess.run(
                ["make", "-n", "load-rig", "BRANCH=HEAD", f"CMD={cmd}"],
                cwd=ROOT,
                capture_output=True,
                text=True,
                timeout=600,
                check=False,
            )
            self.assertEqual(made.returncode, 0, made.stderr)
            lines = [
                line for line in made.stdout.splitlines() if "load_rig.py run" in line
            ]
            self.assertEqual(len(lines), 1, made.stdout)
            argv = shlex.split(lines[0])
            self.assertEqual(argv[argv.index("--") + 1 :], [cmd])

    def test_make_passes_a_hostile_branch_as_one_quoted_argument(self) -> None:
        branch = "x'; echo INJECTED; '"
        made = subprocess.run(
            ["make", "-n", "load-rig", f"BRANCH={branch}", "CMD=true"],
            cwd=ROOT,
            capture_output=True,
            text=True,
            timeout=600,
            check=False,
        )
        self.assertEqual(made.returncode, 0, made.stderr)
        lines = [line for line in made.stdout.splitlines() if "load_rig.py run" in line]
        self.assertEqual(len(lines), 1, made.stdout)
        argv = shlex.split(lines[0])
        self.assertEqual(argv[argv.index("--branch") + 1], branch)
        self.assertFalse(
            any(line.lstrip().startswith("echo") for line in made.stdout.splitlines())
        )

    # --- reap ---------------------------------------------------------------------------

    def test_reap_refuses_when_a_listed_droplet_lacks_the_tag(self) -> None:
        self.set_droplets(
            [
                droplet(EXISTING_A, "tenant-vm-a", ["tenant-tag-a"], 30),
                droplet(EXISTING_B, "tenant-vm-b", ["tenant-tag-b"], 30),
                droplet(
                    "777002",
                    "blastit-load-0000aaaa",
                    ["blastit-load", "blastit-load-0000aaaa"],
                    2,
                ),
            ]
        )
        result = self.tool("reap", "--max-age-hours", "3")
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertEqual(self.deletes(), [])
        self.assertTrue((self.state / "droplet-777002.json").exists())

    def test_reap_deletes_only_the_stale_tagged_droplet_by_id(self) -> None:
        self.set_droplets(
            [
                droplet(
                    "777002",
                    "blastit-load-0000aaaa",
                    ["blastit-load", "blastit-load-0000aaaa"],
                    2,
                ),
                droplet(
                    "777003",
                    "blastit-load-0000bbbb",
                    ["blastit-load", "blastit-load-0000bbbb"],
                    0,
                ),
            ]
        )
        result = self.tool("reap", "--max-age-hours", "3")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.deletes(), [("droplet", "777002")])
        self.assertTrue((self.state / "droplet-777003.json").exists())

    def test_reap_refuses_when_the_droplet_itself_lacks_the_tag(self) -> None:
        old = droplet(
            "777002",
            "blastit-load-0000aaaa",
            ["blastit-load", "blastit-load-0000aaaa"],
            2,
        )
        self.set_droplets([old])
        self.put(
            droplet("777002", "blastit-load-0000aaaa", ["blastit-load-0000aaaa"], 2)
        )
        result = self.tool("reap", "--max-age-hours", "3")
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertEqual(self.deletes(), [])

    def test_reap_does_nothing_while_a_run_holds_the_lock(self) -> None:
        self.set_droplets(
            [
                droplet(
                    "777002",
                    "blastit-load-0000aaaa",
                    ["blastit-load", "blastit-load-0000aaaa"],
                    2,
                )
            ]
        )
        lock = self.home / ".cache" / "blastit-load" / "lock"
        lock.parent.mkdir(parents=True)
        with lock.open("w") as held:
            fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
            result = self.tool("reap", "--max-age-hours", "3")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("reap skipped", result.stderr)
        self.assertEqual(self.deletes(), [])


if __name__ == "__main__":
    unittest.main()
