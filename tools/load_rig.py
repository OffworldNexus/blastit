#!/usr/bin/env -S uv run --no-project --script
# /// script
# requires-python = ">=3.12"
# dependencies = []
# ///
"""Run a load or flake proof on a short-lived remote droplet, never on this host.

    uv run --no-project tools/load_rig.py run --branch <b> [--size c-16] [--region nyc1]
        [--cap-minutes 90] [--burners N] [--out DIR] [--dry-run] -- CMD...
    uv run --no-project tools/load_rig.py reap [--max-age-hours 3]

`run` archives the committed tree of <b>, creates ONE droplet tagged `blastit-load` and
`blastit-load-<8hex>`, runs CMD on it under a hard timeout (N `yes` burners on the droplet,
if asked), copies `run.log` and `target/load-rig-results/` back, and then deletes exactly
the droplet and ssh key whose numeric ids it recorded itself, even on SIGINT, SIGTERM or
SIGHUP. `reap` deletes the droplets tagged `blastit-load` that are older than the age limit,
one id at a time. No delete is ever issued by name, from a list, or with `--all`.

The command after `--` has two forms. Exactly ONE argument is shell text, run as written by
`sh -c` on the droplet (`-- 'cargo --version; echo hi; exit 7'`). Two or more arguments are
argv, quoted for the droplet (`-- cargo test -p x`).

Exit: CMD's status (124 on the cap); 2 refused or failed before the command ran; 3 LEAK
(something could not be confirmed gone, or was left for a human); 130 interrupted.
The cost printed is an estimate: price_hourly x minutes/60, minutes rounded up.
"""

from __future__ import annotations

import argparse
import fcntl
import functools
import json
import math
import os
import re
import secrets
import shlex
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import time
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path, PurePosixPath
from typing import Any

Json = dict[str, Any]

TAG = "blastit-load"
NAME_PREFIX = "blastit-load-"
IMAGE = "ubuntu-24-04-x64"
DEFAULT_REGION = "nyc1"  # c-16 is offered there; ams3 has no CPU size with 16 vCPUs
MIN_VCPUS = 16
DEFAULT_CAP_MINUTES = 90
DEFAULT_MAX_AGE_HOURS = 3.0
MAX_BURNERS = 64
SSH_READY_SECONDS = 300
DROPLET_ACTIVE_SECONDS = 300
DELETE_RETRIES = 3
COMMAND_TIMEOUT = 120
DOCTL_TIMEOUT = 600
TOOLCHAIN_TIMEOUT = 1500
CAP_GRACE_SECONDS = 120
# The repo pins no toolchain file; CI installs `stable` (dtolnay/rust-toolchain@stable).
TOOLCHAIN = "stable"
TOKEN_ENV = "DIGITALOCEAN_ACCESS_TOKEN"
EXIT_FAILED = 2
EXIT_LEAK = 3
EXIT_CAP = 124
EXIT_INTERRUPTED = 130
SIGNALS = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)

# The rustup-init and uv installers are fetched without a checksum: acceptable only because
# this VM is throwaway and is deleted at the end of every run, with nothing of ours on it.
SETUP_SCRIPT = f"""set -eu
export DEBIAN_FRONTEND=noninteractive NEEDRESTART_MODE=a
cloud-init status --wait >/dev/null 2>&1 || true
apt-get -o DPkg::Lock::Timeout=600 update -qq >/dev/null
apt-get -o DPkg::Lock::Timeout=600 install -y -qq build-essential pkg-config ca-certificates curl clang libclang-dev >/dev/null
curl -fsSL "https://static.rust-lang.org/rustup/dist/$(uname -m)-unknown-linux-gnu/rustup-init" -o /root/rustup-init
chmod +x /root/rustup-init
/root/rustup-init -y -q --profile minimal --default-toolchain {TOOLCHAIN} >/dev/null
curl -LsSf https://astral.sh/uv/install.sh -o /root/uv-install.sh
UV_NO_MODIFY_PATH=1 sh /root/uv-install.sh >/dev/null
"""

# $1 = burner count, $2 = seconds left under the cap, $3 = the command string.
RUN_SCRIPT = """set -o pipefail
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
cd /root/src
burners=""
i=0
while [ "$i" -lt "$1" ]; do yes > /dev/null & burners="$burners $!"; i=$((i + 1)); done
trap 'kill $burners 2>/dev/null; wait' EXIT
timeout --kill-after=30 "$2" sh -c "$3" 2>&1 | tee /root/run.log
exit $?
"""

COPY_SCRIPT = """set -eu
rm -rf /root/out && mkdir -p /root/out
[ ! -f /root/run.log ] || cp /root/run.log /root/out/run.log
[ ! -d /root/src/target/load-rig-results ] || cp -r /root/src/target/load-rig-results /root/out/results
tar -C /root/out -cf - .
"""


class RigError(RuntimeError):
    """A refusal or a failed step, reported on one line."""


class CommandFailed(RigError):
    """A tool exited non-zero. `not_found` is set when the API answered 404.

    doctl puts the API's error as JSON on stdout (exit 1, stderr empty), so `raw` is
    stdout plus stderr and the 404 test reads both.
    """

    def __init__(self, message: str, raw: str) -> None:
        super().__init__(message)
        self.not_found = bool(
            re.search(r"\b404\b|could not be found", raw, re.IGNORECASE)
        )


class Interrupted(BaseException):
    """SIGINT, SIGTERM or SIGHUP. A BaseException, so no `except Exception` swallows it."""


@dataclass(frozen=True, slots=True)
class Size:
    slug: str
    vcpus: int
    price_hourly: float
    regions: frozenset[str]
    available: bool


@dataclass(frozen=True, slots=True)
class Plan:
    branch: str
    sha: str
    size: Size
    region: str
    name: str
    out: Path
    cap_minutes: int
    burners: int
    command: tuple[str, ...]

    def shell_text(self) -> str:
        """What `sh -c` runs on the droplet: one argument is shell text, passed as written."""
        return self.command[0] if len(self.command) == 1 else shlex.join(self.command)


@dataclass(slots=True)
class Rig:
    """What `run` has created so far. Cleanup deletes only these recorded ids."""

    plan: Plan
    key_dir: Path | None = None
    create_started: bool = False  # a create call was made and the API did not refuse it
    key_started: bool = False
    key_id: str | None = None
    created_at: float | None = None
    droplet_id: str | None = None
    billed_until: float | None = None


@dataclass(frozen=True, slots=True)
class SshTarget:
    host: str
    key: Path
    known_hosts: Path

    def argv(self, remote: str) -> list[str]:
        # accept-new: a fresh IP has no known host key yet; the first contact pins it into
        # this run's private known_hosts, which is deleted with the key directory.
        return [
            "ssh",
            "-F",
            "/dev/null",
            "-i",
            str(self.key),
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "StrictHostKeyChecking=accept-new",
            "-o",
            f"UserKnownHostsFile={self.known_hosts}",
            "-o",
            "BatchMode=yes",
            "-o",
            "ServerAliveInterval=15",
            f"root@{self.host}",
            remote,
        ]


def _log(message: str) -> None:
    print(f"load-rig: {message}", file=sys.stderr, flush=True)


def _child_env() -> dict[str, str]:
    """The environment for ssh, git and ssh-keygen: the doctl token never reaches them."""
    return {key: value for key, value in os.environ.items() if key != TOKEN_ENV}


def _require(*tools: str) -> None:
    missing = [tool for tool in tools if shutil.which(tool) is None]
    if missing:
        raise RigError("missing on PATH: " + ", ".join(missing))


def _error_detail(stdout: str, stderr: str) -> str:
    """The readable part of a failed call: doctl puts API errors as JSON on stdout."""
    details: list[str] = []
    try:
        payload = json.loads(stdout)
    except ValueError:
        payload = None
    if isinstance(payload, dict):
        for item in payload.get("errors") or []:
            if isinstance(item, dict) and item.get("detail"):
                details.append(str(item["detail"]))
    text = " ".join(details) or stdout.strip()
    return f"{text} {stderr.strip()}".strip()


def _capture(
    argv: Sequence[str],
    *,
    label: str,
    timeout: float,
    env: dict[str, str] | None = None,
) -> str:
    """Run one tool to completion and return its stdout; a failure is a RigError.

    The child gets its own session, so a Ctrl-C or a kill aimed at the foreground group
    cannot take doctl down mid-call: this process decides what happens next.
    """
    try:
        proc = subprocess.run(
            list(argv),
            capture_output=True,
            text=True,
            stdin=subprocess.DEVNULL,
            env=_child_env() if env is None else env,
            timeout=timeout,
            check=False,
            start_new_session=True,
        )
    except FileNotFoundError as exc:
        raise RigError(f"{argv[0]} is not on PATH") from exc
    except subprocess.TimeoutExpired as exc:
        raise RigError(f"{label} timed out after {timeout:.0f} s") from exc
    if proc.returncode != 0:
        detail = _error_detail(proc.stdout, proc.stderr)
        message = f"{label} failed (exit {proc.returncode}): {detail}"
        raise CommandFailed(message, proc.stdout + proc.stderr)
    return proc.stdout


def _git(repo: Path, *args: str) -> str:
    return _capture(
        ["git", "-C", str(repo), *args], label=f"git {args[0]}", timeout=COMMAND_TIMEOUT
    )


def _doctl(
    args: Sequence[str], *, want_json: bool = True, timeout: float = DOCTL_TIMEOUT
) -> Any:
    """Call doctl with the operator's own environment: its token lives there."""
    label = "doctl " + " ".join(args[:3])
    argv = ["doctl", *args, *(["-o", "json"] if want_json else [])]
    out = _capture(argv, label=label, timeout=timeout, env=dict(os.environ))
    if not want_json:
        return None
    if not out.strip():
        return []
    try:
        return json.loads(out)
    except json.JSONDecodeError as exc:
        raise RigError(f"{label} printed no JSON") from exc


def _one(rows: Any) -> Json:
    item = rows[0] if isinstance(rows, list) and rows else rows
    if not isinstance(item, dict):
        raise RigError("doctl printed no object")
    return item


def _tags(droplet: Json) -> set[str]:
    return {str(tag) for tag in droplet.get("tags") or []}


def _owned(droplet: Json, name: str) -> bool:
    """A droplet is this run's only if it carries the generic and the per-run tag."""
    return TAG in _tags(droplet) and name in _tags(droplet)


def _tagged_droplets() -> list[Json]:
    return list(_doctl(["compute", "droplet", "list", "--tag-name", TAG]))


def _get_or_none(args: list[str]) -> Json | None:
    """The one object `doctl ... get <id>` returns, or None when the API says 404."""
    try:
        return _one(_doctl(args))
    except CommandFailed as exc:
        if exc.not_found:
            return None
        raise


def _droplet_by_id(droplet_id: str) -> Json | None:
    return _get_or_none(["compute", "droplet", "get", droplet_id])


def _key_by_id(key_id: str) -> Json | None:
    return _get_or_none(["compute", "ssh-key", "get", key_id])


def _refuse_secret_files(repo: Path, sha: str) -> None:
    listing = _git(repo, "ls-tree", "-r", "--name-only", sha).splitlines()
    found = [path for path in listing if _is_secret_env(path)]
    if found:
        raise RigError(
            "the committed tree holds secret env file(s), refusing to ship it: "
            + ", ".join(found)
        )


def _is_secret_env(path: str) -> bool:
    name = PurePosixPath(path).name
    return name != ".env.example" and (name == ".env" or name.startswith(".env."))


def _resolve_commit(repo: Path, branch: str) -> str:
    if branch.startswith("-"):
        raise RigError(f"--branch {branch!r} is not a branch name")
    try:
        sha = _git(repo, "rev-parse", "--verify", "--quiet", f"{branch}^{{commit}}")
    except RigError as exc:
        raise RigError(f"{branch!r} does not name a commit in {repo}") from exc
    return sha.strip()


def _pick_size(requested: str | None, region: str) -> Size:
    sizes = [
        Size(
            slug=str(row["slug"]),
            vcpus=int(row["vcpus"]),
            price_hourly=float(row["price_hourly"]),
            regions=frozenset(row.get("regions") or ()),
            available=bool(row.get("available", True)),
        )
        for row in _doctl(["compute", "size", "list"])
    ]
    if requested is not None:
        match = [size for size in sizes if size.slug == requested]
        if not match or region not in match[0].regions:
            raise RigError(f"size {requested} is not offered in {region}")
        return match[0]
    # A GPU is never the default: it bills several times a CPU droplet for no CPU proof.
    cpu = [
        s for s in sizes if s.available and s.vcpus >= MIN_VCPUS and "gpu" not in s.slug
    ]
    fit = [size for size in cpu if region in size.regions]
    if not fit:
        hint = ""
        if cpu:
            cheapest = min(cpu, key=lambda size: (size.price_hourly, size.slug))
            hint = (
                f"; the cheapest CPU size is {cheapest.slug} in "
                f"{', '.join(sorted(cheapest.regions))}"
            )
        raise RigError(
            f"no CPU size with >= {MIN_VCPUS} vCPUs is offered in {region}{hint}: "
            "pass --region or --size"
        )
    return min(fit, key=lambda size: (size.price_hourly, size.vcpus, size.slug))


def _try_lock() -> int | None:
    """An exclusive, non-blocking lock on ~/.cache/blastit-load/lock, or None if held."""
    path = Path.home() / ".cache" / "blastit-load" / "lock"
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    fd = os.open(path, os.O_RDWR | os.O_CREAT, 0o600)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        os.close(fd)
        return None
    return fd


def _interrupted(signum: int, _frame: object) -> None:
    raise Interrupted(signal.Signals(signum).name)


def _install_signal_handlers() -> None:
    for sig in SIGNALS:
        signal.signal(sig, _interrupted)


def _record(rig: Rig) -> None:
    """Write what this run created into its private state file."""
    if rig.key_dir is None:
        return
    state = {
        "name": rig.plan.name,
        "droplet_id": rig.droplet_id,
        "key_id": rig.key_id,
        "created_at": rig.created_at,
    }
    (rig.key_dir / "state.json").write_text(json.dumps(state, indent=2) + "\n")


def generate_key(key_dir: Path) -> Path:
    key = key_dir / "id_ed25519"
    _capture(
        [
            "ssh-keygen",
            "-q",
            "-t",
            "ed25519",
            "-N",
            "",
            "-C",
            "load-rig",
            "-f",
            str(key),
        ],
        label="ssh-keygen",
        timeout=60,
    )
    return key


def import_key(name: str, public_key: Path) -> str:
    rows = _doctl(
        ["compute", "ssh-key", "import", name, "--public-key-file", str(public_key)]
    )
    return str(_one(rows)["id"])


def _await_active(droplet_id: str) -> Json:
    """Poll the recorded droplet until the API reports it active, within a bound."""
    deadline = time.monotonic() + DROPLET_ACTIVE_SECONDS
    while True:
        droplet = _one(_doctl(["compute", "droplet", "get", droplet_id]))
        if droplet.get("status") == "active":
            return droplet
        if time.monotonic() >= deadline:
            raise RigError(
                f"droplet {droplet_id} is still {droplet.get('status')!r} after "
                f"{DROPLET_ACTIVE_SECONDS} s"
            )
        time.sleep(5)


def create_droplet(rig: Rig, key_id: str) -> str:
    """Create the one droplet of this run; returns its public IPv4 address.

    Without `--wait` doctl prints the object (with its id) at once, so the id is recorded
    before any polling. A plain API refusal means nothing was created; a timeout, a signal
    or unreadable output means it may have been, and cleanup then reports it as LEAK?.
    """
    plan = rig.plan
    rig.create_started = True
    rig.created_at = time.time()
    try:
        rows = _doctl(
            [
                "compute",
                "droplet",
                "create",
                plan.name,
                "--size",
                plan.size.slug,
                "--image",
                IMAGE,
                "--region",
                plan.region,
                "--ssh-keys",
                key_id,
                "--tag-names",
                f"{TAG},{plan.name}",
            ]
        )
    except CommandFailed:
        rig.create_started = False
        rig.created_at = None
        raise
    droplet = _one(rows)
    rig.droplet_id = str(droplet["id"])
    _record(rig)
    _log(f"droplet {rig.droplet_id} ({plan.name}, {plan.size.slug}) created; waiting")
    active = _await_active(rig.droplet_id)
    for net in active.get("networks", {}).get("v4", []):
        if net.get("type") == "public":
            return str(net["ip_address"])
    raise RigError(f"droplet {rig.droplet_id} has no public IPv4 address")


def _ssh_answers(ssh: SshTarget) -> bool:
    try:
        probe = subprocess.run(
            ssh.argv("true"),
            env=_child_env(),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=30,
            check=False,
        )
    except subprocess.TimeoutExpired:
        return False
    return probe.returncode == 0


def wait_for_ssh(ssh: SshTarget) -> None:
    deadline = time.monotonic() + SSH_READY_SECONDS
    while not _ssh_answers(ssh):
        if time.monotonic() >= deadline:
            raise RigError(f"ssh to {ssh.host} did not answer in {SSH_READY_SECONDS} s")
        time.sleep(5)


def push_tree(ssh: SshTarget, repo: Path, sha: str) -> None:
    """Stream the committed tree of `sha` to /root/src over ssh; no rsync, no temp copy."""
    archive_argv = ["git", "-C", str(repo), "archive", "--format=tar", sha]
    with subprocess.Popen(
        archive_argv, stdout=subprocess.PIPE, env=_child_env()
    ) as archive:
        if archive.stdout is None:
            raise RigError("git archive produced no stream")
        unpack = subprocess.run(
            ssh.argv("mkdir -p /root/src && tar -x -C /root/src"),
            stdin=archive.stdout,
            env=_child_env(),
            timeout=900,
            check=False,
        )
        archive.stdout.close()
        archive_rc = archive.wait(timeout=60)
    if unpack.returncode or archive_rc:
        raise RigError(
            f"copying {sha[:12]} failed (git archive {archive_rc}, ssh {unpack.returncode})"
        )


def install_toolchain(ssh: SshTarget) -> None:
    _log("installing apt packages, rustup (stable) and uv on the droplet")
    proc = subprocess.run(
        ssh.argv("bash -s"),
        input=SETUP_SCRIPT,
        text=True,
        env=_child_env(),
        timeout=TOOLCHAIN_TIMEOUT,
        check=False,
    )
    if proc.returncode != 0:
        raise RigError(
            f"toolchain setup on the droplet failed (exit {proc.returncode})"
        )


def _seconds_left(rig: Rig) -> int:
    started = rig.created_at if rig.created_at is not None else time.time()
    return int(rig.plan.cap_minutes * 60 - (time.time() - started))


def run_command(ssh: SshTarget, rig: Rig) -> int:
    plan = rig.plan
    left = _seconds_left(rig)
    if left < 1:
        raise RigError(f"the {plan.cap_minutes}-minute cap is already spent")
    command = plan.shell_text()
    remote = shlex.join(
        ["bash", "-c", RUN_SCRIPT, "load-rig", str(plan.burners), str(left), command]
    )
    _log(f"running on the droplet (cap {left} s, burners {plan.burners}): {command}")
    try:
        proc = subprocess.run(
            ssh.argv(remote),
            env=_child_env(),
            stdin=subprocess.DEVNULL,
            timeout=left + CAP_GRACE_SECONDS,
            check=False,
        )
    except subprocess.TimeoutExpired:
        _log("the local ssh child outlived the cap and was killed")
        return EXIT_CAP
    return proc.returncode


def pull_results(ssh: SshTarget, out: Path) -> None:
    """Copy run.log and the results directory back into `out`, as one tar stream."""
    out.mkdir(parents=True, exist_ok=True)
    proc = subprocess.Popen(
        ssh.argv(shlex.join(["bash", "-c", COPY_SCRIPT])),
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        env=_child_env(),
    )
    if proc.stdout is None:
        raise RigError("no stream from the droplet")
    try:
        with tarfile.open(fileobj=proc.stdout, mode="r|") as tar:
            tar.extractall(out, filter="data")
    finally:
        proc.stdout.close()
        proc.wait(timeout=120)


def _present(fetch: Callable[[], Json | None]) -> bool | None:
    """True while the API knows the object, False once gone, None when it cannot say."""
    try:
        return fetch() is not None
    except RigError as exc:
        _log(f"warning: {exc}")
        return None


def _delete_once(what: str, argv: list[str]) -> None:
    try:
        _doctl(argv, want_json=False)
    except RigError as exc:
        if isinstance(exc, CommandFailed) and exc.not_found:
            return  # a 404 on delete: someone else already removed it; the get confirms
        _log(f"warning: delete {what}: {exc}")


def _delete_recorded(
    what: str, fetch: Callable[[], Json | None], argv: list[str]
) -> bool:
    """Delete one recorded id, then confirm the API no longer returns it, with backoff."""
    for attempt in range(DELETE_RETRIES + 1):
        present = _present(fetch)
        if present is False:
            return True
        if present:
            _delete_once(what, argv)
            if _present(fetch) is False:
                return True
        if attempt < DELETE_RETRIES:
            time.sleep(2**attempt)
    _log(
        f"LEAK: {what} is not confirmed deleted; remove it by id: doctl {' '.join(argv)}"
    )
    return False


def _destroy_droplet(rig: Rig) -> bool:
    if not rig.create_started:
        return True  # the API refused the create: nothing exists
    if rig.droplet_id is None:
        _log(
            f"LEAK?: create was interrupted before its id was printed; a droplet may exist "
            f"tagged {TAG} and {rig.plan.name}: find it with `doctl compute droplet list "
            f"--tag-name {rig.plan.name}` and delete it by id"
        )
        return False
    droplet_id = rig.droplet_id
    try:
        droplet = _droplet_by_id(droplet_id)
    except RigError as exc:
        _log(f"LEAK?: cannot re-read droplet {droplet_id}: {exc}")
        return False
    if droplet is None:
        rig.billed_until = rig.billed_until or time.time()
        return True
    if not _owned(droplet, rig.plan.name):
        _log(
            f"LEAK?: droplet {droplet_id} lacks {TAG} or {rig.plan.name}; not deleting it"
        )
        return False
    gone = _delete_recorded(
        f"droplet {droplet_id}",
        functools.partial(_droplet_by_id, droplet_id),
        ["compute", "droplet", "delete", droplet_id, "--force"],
    )
    if gone:
        rig.billed_until = time.time()
    return gone


def _destroy_key(rig: Rig) -> bool:
    if not rig.key_started:
        return True
    if rig.key_id is None:
        _log(
            f"LEAK?: ssh key import was interrupted before its id was printed; find the key "
            f"named {rig.plan.name} with `doctl compute ssh-key list` and delete it by id"
        )
        return False
    key_id = rig.key_id
    try:
        key = _key_by_id(key_id)
    except RigError as exc:
        _log(f"LEAK?: cannot re-read ssh key {key_id}: {exc}")
        return False
    if key is None:
        return True
    if key.get("name") != rig.plan.name:
        _log(f"LEAK?: ssh key {key_id} is not named {rig.plan.name}; not deleting it")
        return False
    return _delete_recorded(
        f"ssh key {key_id}",
        functools.partial(_key_by_id, key_id),
        ["compute", "ssh-key", "delete", key_id, "--force"],
    )


def _guarded(step: Callable[[Rig], bool], rig: Rig, what: str) -> bool:
    """Run one cleanup step; whatever it raises, the next step still runs."""
    try:
        return step(rig)
    except Exception as exc:  # noqa: BLE001 - reported as LEAK?; the next step must still run
        _log(f"LEAK?: {what} cleanup raised {type(exc).__name__}: {exc}")
        return False


def destroy(rig: Rig) -> bool:
    """Delete this run's droplet, then its key. True when something is left behind.

    The signals are blocked first and stay blocked: a second Ctrl-C or a TERM during
    cleanup stays pending, and the process exits right after, so it cannot cut cleanup short.
    """
    signal.pthread_sigmask(signal.SIG_BLOCK, set(SIGNALS))
    try:
        droplet_gone = _guarded(_destroy_droplet, rig, "droplet")
        key_gone = _guarded(_destroy_key, rig, "ssh key")
    finally:
        if rig.key_dir is not None:
            shutil.rmtree(rig.key_dir, ignore_errors=True)
    return not (droplet_gone and key_gone)


def _execute(rig: Rig, repo: Path) -> int:
    plan = rig.plan
    if rig.key_dir is None:
        raise RigError("no private key directory")
    key = generate_key(rig.key_dir)
    rig.key_started = True
    try:
        key_id = import_key(plan.name, key.with_suffix(".pub"))
    except CommandFailed:
        rig.key_started = False  # the API refused the import: no key exists
        raise
    rig.key_id = key_id
    _record(rig)
    ip = create_droplet(rig, key_id)
    ssh = SshTarget(ip, key, rig.key_dir / "known_hosts")
    wait_for_ssh(ssh)
    push_tree(ssh, repo, plan.sha)
    install_toolchain(ssh)
    status = run_command(ssh, rig)
    try:
        pull_results(ssh, plan.out)
    except (RigError, OSError, tarfile.TarError) as exc:
        _log(f"warning: copy-back failed: {exc}")
    return status


def summary(rig: Rig, status: int) -> str:
    if rig.created_at is None:
        return f"load-rig: no droplet was created; exit={status}"
    size = rig.plan.size
    end = rig.billed_until or time.time()
    minutes = max(1, math.ceil((end - rig.created_at) / 60))
    estimate = size.price_hourly * minutes / 60
    tail = "" if rig.billed_until else " (delete not confirmed: check the account)"
    return (
        f"load-rig: size={size.slug} minutes={minutes} price_hourly=${size.price_hourly:.4f} "
        f"estimated cost=${estimate:.4f} (estimate: per-minute, rounded up){tail} exit={status}"
    )


def provision_and_run(plan: Plan, repo: Path) -> int:
    rig = Rig(plan=plan)
    status = EXIT_FAILED
    try:
        rig.key_dir = Path(tempfile.mkdtemp(prefix="load-rig-"))
        status = _execute(rig, repo)
    except Interrupted as exc:
        _log(f"{exc} received: cleaning up")
        status = EXIT_INTERRUPTED
    except (
        RigError,
        subprocess.SubprocessError,
        OSError,
        tarfile.TarError,
        KeyError,
        TypeError,
        ValueError,
    ) as exc:
        _log(f"error: {type(exc).__name__}: {exc}")
    finally:
        leaked = destroy(rig)
    print(summary(rig, status))
    return EXIT_LEAK if leaked else status


def print_plan(plan: Plan) -> None:
    size = plan.size
    lines = [
        "load-rig dry run: nothing is created, no ssh runs, no doctl mutation",
        f"  commit   {plan.sha} (from {plan.branch})",
        (
            f"  droplet  {plan.name} size {size.slug} "
            f"({size.vcpus} vCPU, ${size.price_hourly:.4f}/h)"
        ),
        f"  tags     {TAG}, {plan.name}; region {plan.region}; image {IMAGE}",
        f"  run      {plan.shell_text()}",
        f"  burners  {plan.burners} on the droplet; cap {plan.cap_minutes} min",
        f"  out      {plan.out}",
        "  steps    key import, droplet create, poll active, ssh, git archive | tar,",
        "           toolchain, run, copy back, delete own droplet by id, delete own key",
    ]
    print("\n".join(lines))


def cmd_run(args: argparse.Namespace, command: list[str]) -> int:
    repo = Path(_git(Path.cwd(), "rev-parse", "--show-toplevel").strip())
    sha = _resolve_commit(repo, args.branch)
    _refuse_secret_files(repo, sha)
    size = _pick_size(args.size, args.region)
    name = NAME_PREFIX + secrets.token_hex(4)
    out = args.out or repo / "target" / "load-rig" / name
    plan = Plan(
        branch=args.branch,
        sha=sha,
        size=size,
        region=args.region,
        name=name,
        out=out.resolve(),
        cap_minutes=args.cap_minutes,
        burners=args.burners,
        command=tuple(command),
    )
    if args.dry_run:
        print_plan(plan)
        return 0
    _require("git", "ssh", "ssh-keygen", "doctl")
    fd = _try_lock()
    if fd is None:
        raise RigError("a load-rig run or reap holds ~/.cache/blastit-load/lock")
    try:
        if _tagged_droplets():
            raise RigError(
                f"droplets already carry tag {TAG}: run `reap`, or delete them by id"
            )
        return provision_and_run(plan, repo)
    finally:
        os.close(fd)


def _created_epoch(droplet: Json) -> float:
    raw = droplet.get("created_at")
    if not raw:
        return math.inf
    try:
        return datetime.fromisoformat(str(raw)).timestamp()
    except ValueError as exc:
        raise RigError(
            f"droplet {droplet.get('id')} has an unreadable created_at"
        ) from exc


def _reap(max_age_hours: float) -> int:
    listed = _tagged_droplets()
    for droplet in listed:
        if TAG not in _tags(droplet):
            raise RigError(
                f"droplet {droplet.get('id')} is listed for tag {TAG} but its own tags "
                "do not carry it; deleted nothing"
            )
    cutoff = time.time() - max_age_hours * 3600
    stale = [droplet for droplet in listed if _created_epoch(droplet) < cutoff]
    if not stale:
        _log(f"nothing to reap: {len(listed)} tagged droplet(s), none older than limit")
        return 0
    for droplet in stale:
        _log(
            f"candidate: droplet {droplet['id']} name={droplet.get('name')} "
            f"tags={sorted(_tags(droplet))} created={droplet.get('created_at')}"
        )
    for droplet in stale:  # re-read every candidate before the first delete
        live = _droplet_by_id(str(droplet["id"]))
        if live is not None and TAG not in _tags(live):
            raise RigError(
                f"droplet {droplet['id']} lost tag {TAG} on re-read; deleted nothing"
            )
    failed = False
    for droplet in stale:
        droplet_id = str(droplet["id"])
        gone = _delete_recorded(
            f"droplet {droplet_id}",
            functools.partial(_droplet_by_id, droplet_id),
            ["compute", "droplet", "delete", droplet_id, "--force"],
        )
        if gone:
            _log(f"reaped droplet {droplet_id}")
        failed = failed or not gone
    return EXIT_LEAK if failed else 0


def cmd_reap(max_age_hours: float) -> int:
    fd = _try_lock()
    if fd is None:
        _log("a run holds the lock: reap skipped")
        return 0
    try:
        return _reap(max_age_hours)
    finally:
        os.close(fd)


def _positive_int(text: str) -> int:
    value = int(text)
    if value < 1:
        raise argparse.ArgumentTypeError("must be at least 1")
    return value


def _burners(text: str) -> int:
    value = int(text)
    if not 0 <= value <= MAX_BURNERS:
        raise argparse.ArgumentTypeError(f"must be 0..{MAX_BURNERS}")
    return value


def _positive_float(text: str) -> float:
    value = float(text)
    if value <= 0:
        raise argparse.ArgumentTypeError("must be above 0")
    return value


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="load_rig.py",
        description="Load and flake proofs on a short-lived droplet, never on this host.",
    )
    verbs = parser.add_subparsers(dest="verb", required=True)
    run = verbs.add_parser(
        "run",
        help="run CMD on one droplet, then delete it: one argument after `--` is shell text, several are argv",
    )
    run.add_argument("--branch", required=True, help="branch, tag or sha to ship")
    run.add_argument(
        "--size", help="size slug (default: cheapest CPU size with >= 16 vCPUs)"
    )
    run.add_argument(
        "--region", default=DEFAULT_REGION, help=f"default {DEFAULT_REGION}"
    )
    run.add_argument("--cap-minutes", type=_positive_int, default=DEFAULT_CAP_MINUTES)
    run.add_argument("--burners", type=_burners, default=0, help="`yes` on the droplet")
    run.add_argument("--out", type=Path, help="copy-back directory")
    run.add_argument(
        "--dry-run", action="store_true", help="print the plan, touch nothing"
    )
    reap = verbs.add_parser(
        "reap", help="delete blastit-load droplets older than the limit"
    )
    reap.add_argument(
        "--max-age-hours", type=_positive_float, default=DEFAULT_MAX_AGE_HOURS
    )
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    raw = list(sys.argv[1:] if argv is None else argv)
    cut = raw.index("--") if "--" in raw else len(raw)
    own, command = raw[:cut], raw[cut + 1 :]
    parser = build_parser()
    args = parser.parse_args(own)
    if args.verb == "run" and not command:
        parser.error("run needs a command after `--`")
    if args.verb == "reap" and command:
        parser.error("reap takes no command")
    _install_signal_handlers()
    try:
        if args.verb == "run":
            return cmd_run(args, command)
        return cmd_reap(args.max_age_hours)
    except RigError as exc:
        _log(f"error: {exc}")
        return EXIT_FAILED
    except Interrupted as exc:
        _log(f"{exc} received")
        return EXIT_INTERRUPTED


if __name__ == "__main__":
    sys.exit(main())
