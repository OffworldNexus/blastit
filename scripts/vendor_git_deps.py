#!/usr/bin/env python3
# /// script
# requires-python = ">=3.12"
# dependencies = []
# ///
"""Write the git dependencies `Cargo.lock` pins, so the php-sapi image never clones them (#341).

`e2e/php-sapi/Dockerfile` runs `cargo build --locked` inside `docker build`, and
cargo clones each git dependency from GitHub at that point: unauthenticated, with
no retry, so two of the last hundred php-sapi runs died in that clone (a 403, an
SSL error). This script does the network on the host, before `docker build`:

    scripts/vendor_git_deps.py          # writes e2e/php-sapi/vendor-git/
    scripts/vendor_git_deps.py --lock Cargo.lock --out DIR --cargo-home ~/.cargo

For each `source = "git+<url>?rev=<ref>#<sha>"` package it writes `<out>/<name>/`
(the tracked files at that commit, no `.git`) with the `.cargo-checksum.json` that
`cargo vendor` writes for a git package, and `<out>/config.toml`: the `[source]`
replacement that points each git source at `<out>`. The image copies that file to
`/src/.cargo/config.toml`, so its cargo reads the vendored copy. Registry crates
still come from crates.io, unchanged.

The files come from, in order:

1. the locked commit of cargo's own checkout on this host,
   `<cargo-home>/git/checkouts/<repo>-*/<sha[:7]>/`, read from git's object store
   (a temporary index plus `checkout-index`), never from the working tree: local
   edits and untracked files in that checkout do not leak. No network at all.
2. otherwise, or when that export fails, ONE bounded fetch of exactly the locked
   commit (`git fetch --depth 1 <url> <sha>`, up to `ATTEMPTS` tries of
   `FETCH_TIMEOUT` seconds each). `GITHUB_TOKEN`, when set, is sent to github.com
   only, as an HTTP header passed through the environment, never on argv.

Either way the commit must be the lock's sha, or the script refuses. Stdlib only.
Exit 0 on success; exit 1 with one message that names the url and the sha.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import tomllib
from dataclasses import dataclass
from pathlib import Path
from urllib.parse import parse_qsl, urlsplit

REPO = Path(__file__).resolve().parent.parent
DEFAULT_LOCK = REPO / "Cargo.lock"
DEFAULT_OUT = REPO / "e2e" / "php-sapi" / "vendor-git"
REPLACEMENT = "vendored-git"
CHECKSUM_FILE = ".cargo-checksum.json"
SKIP_DIRS = frozenset({".git", "target"})
REF_KEYS = frozenset({"rev", "branch", "tag"})
SHA = re.compile(r"[0-9a-f]{40}")
ATTEMPTS = 3
PAUSE = 5.0  # seconds between two fetch attempts
FETCH_TIMEOUT = 120  # seconds for one fetch attempt


class VendorError(Exception):
    """A git package that cannot be written; the message says what to do."""


@dataclass(frozen=True)
class GitPackage:
    name: str
    url: str
    ref_key: str
    ref: str
    sha: str
    source: str  # the lock's string, `#sha` included

    @property
    def config_key(self) -> str:
        """The source key cargo matches: the lock's string without `#sha`."""
        return self.source.partition("#")[0]


def parse_package(package: dict) -> GitPackage:
    """One `[[package]]` whose `source` is `git+<url>?<rev|branch|tag>=<ref>#<sha>`."""
    name = str(package.get("name", "?"))
    source = str(package["source"])
    body, _, sha = source.removeprefix("git+").partition("#")
    url, _, query = body.partition("?")
    refs = parse_qsl(query, keep_blank_values=True)
    if not SHA.fullmatch(sha) or len(refs) != 1 or refs[0][0] not in REF_KEYS:
        raise VendorError(
            f"{name}: cannot read the git source {source!r}; expected "
            "git+<url>?rev=<sha>#<sha> (branch= and tag= are read the same way)"
        )
    ref_key, ref = refs[0]
    return GitPackage(name, url, ref_key, ref, sha, source)


def git_packages(lock: Path) -> list[GitPackage]:
    """The packages of `lock` that come from a git source, in lock order."""
    try:
        data = tomllib.loads(lock.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError) as error:
        raise VendorError(f"cannot read {lock}: {error}") from error
    return [
        parse_package(package)
        for package in data.get("package", [])
        if str(package.get("source", "")).startswith("git+")
    ]


def git(
    *args: str, env: dict[str, str] | None = None, timeout: float = 60
) -> subprocess.CompletedProcess[str]:
    """One `git` call; a non-zero exit or a timeout is a result, not an exception."""
    try:
        return subprocess.run(
            ["git", *args],
            check=False,
            capture_output=True,
            text=True,
            env=env,
            timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        return subprocess.CompletedProcess(
            ["git", *args], 124, "", f"no answer within {timeout:g}s"
        )


def git_head(checkout: Path) -> str | None:
    """The commit a git checkout is at; `None` for a directory that is not one."""
    if not (checkout / ".git").exists():
        return None
    head = git("-C", str(checkout), "rev-parse", "HEAD")
    return head.stdout.strip() if head.returncode == 0 else None


def default_cargo_home() -> Path:
    return Path(os.environ.get("CARGO_HOME") or (Path.home() / ".cargo"))


def cached_checkout(cargo_home: Path, package: GitPackage) -> Path | None:
    """Cargo's own checkout whose HEAD is the locked commit on this host, if any."""
    repo = urlsplit(package.url).path.rstrip("/").rsplit("/", 1)[-1]
    repo = repo.removesuffix(".git")
    for root in sorted((cargo_home / "git" / "checkouts").glob(f"{repo}-*")):
        candidate = root / package.sha[:7]
        if candidate.is_dir() and git_head(candidate) == package.sha:
            return candidate
    return None


def export_commit(checkout: Path, sha: str, dest: Path, scratch: Path) -> bool:
    """Write the tracked files of commit `sha` to `dest`, from git's object store.

    A temporary index is read from `sha` and written out with `checkout-index`, so
    the working tree (untracked files, local edits) is never read. `False` when git
    cannot do that; the caller then fetches the commit instead.
    """
    env = dict(os.environ, GIT_INDEX_FILE=str(scratch / "export.index"))
    dest.mkdir()
    read = git("-C", str(checkout), "read-tree", sha, env=env)
    if read.returncode != 0:
        return False
    written = git(
        "-C",
        str(checkout),
        "checkout-index",
        "--all",
        f"--prefix={dest}/",
        env=env,
    )
    return written.returncode == 0


def exported_cache(
    cargo_home: Path, package: GitPackage, scratch: Path
) -> tuple[Path, str] | None:
    """The locked commit's tracked files from cargo's checkout, or `None` to fetch."""
    cached = cached_checkout(cargo_home, package)
    if cached is None:
        return None
    tree = scratch / "cached-tree"
    if not export_commit(cached, package.sha, tree, scratch):
        return None
    return tree, f"from cargo's checkout {cached} (tracked files of the locked commit)"


def basic_credential(token: str) -> str:
    """The Basic credential GitHub accepts for a token (`x-access-token:<token>`)."""
    return base64.b64encode(f"x-access-token:{token}".encode()).decode()


def redact(text: str, token: str | None) -> str:
    """`text` with the token and its credential replaced; they never reach a message."""
    if not token:
        return text
    for secret in (token, basic_credential(token)):
        text = text.replace(secret, "***")
    return text


def auth_env(url: str, token: str | None) -> dict[str, str]:
    """The git environment that carries `token`: github.com only, and never argv.

    `GIT_CONFIG_*` is git's environment-borne config (2.31+). The header is scoped to
    `https://github.com/`, so no other host, and no `file://` URL, ever receives it.
    """
    if not token or urlsplit(url).hostname != "github.com":
        return {}
    return {
        "GIT_CONFIG_COUNT": "1",
        "GIT_CONFIG_KEY_0": "http.https://github.com/.extraheader",
        "GIT_CONFIG_VALUE_0": f"AUTHORIZATION: basic {basic_credential(token)}",
    }


def fetch_args(into: Path, package: GitPackage) -> list[str]:
    """The arguments of the one bounded fetch: the locked sha, and no token."""
    return [
        "-C",
        str(into),
        "fetch",
        "--quiet",
        "--depth",
        "1",
        package.url,
        package.sha,
    ]


def fetch_once(package: GitPackage, token: str | None, into: Path) -> str | None:
    """One bounded `git fetch` of the locked commit; `None`, or what went wrong."""
    env = dict(os.environ, GIT_TERMINAL_PROMPT="0", **auth_env(package.url, token))
    fetched = git(*fetch_args(into, package), env=env, timeout=FETCH_TIMEOUT)
    if fetched.returncode == 0:
        return None
    return redact(fetched.stderr, token).strip() or f"git exited {fetched.returncode}"


def last_line(text: str) -> str:
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    return lines[-1] if lines else "no output"


def fetch_checkout(
    package: GitPackage, token: str | None, into: Path, pause: float
) -> None:
    """Fetch exactly the locked commit into the empty directory `into`, then check it out."""
    init = git("init", "--quiet", str(into))
    if init.returncode != 0:
        raise VendorError(f"git init {into} failed: {last_line(init.stderr)}")
    for attempt in range(1, ATTEMPTS + 1):
        problem = fetch_once(package, token, into)
        if problem is None:
            break
        if attempt < ATTEMPTS:
            time.sleep(pause)
    else:
        raise VendorError(
            f"cannot fetch {package.url} at {package.sha} ({ATTEMPTS} attempts, "
            f"{FETCH_TIMEOUT}s each; last: {last_line(problem or '')}). Either leave "
            f"cargo's checkout in place (git/checkouts/<repo>-*/{package.sha[:7]}; "
            "one `cargo build` on this host does) or set GITHUB_TOKEN to a token "
            "that can read it"
        )
    checked_out = git("-C", str(into), "checkout", "--quiet", "--detach", "FETCH_HEAD")
    if checked_out.returncode != 0 or git_head(into) != package.sha:
        raise VendorError(
            f"fetched {package.url} but the checkout is not {package.sha}: "
            f"{last_line(checked_out.stderr)}"
        )


def manifest_name(directory: Path) -> str | None:
    """The `[package] name` of the `Cargo.toml` in `directory`, if it has one."""
    try:
        data = tomllib.loads((directory / "Cargo.toml").read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError):
        return None
    package = data.get("package")
    return package.get("name") if isinstance(package, dict) else None


def package_dir(tree: Path, package: GitPackage) -> Path:
    """The directory of `package` in `tree`: its root, or a workspace member."""
    for directory, subdirs, _ in os.walk(tree):
        subdirs[:] = sorted(name for name in subdirs if name not in SKIP_DIRS)
        if manifest_name(Path(directory)) == package.name:
            return Path(directory)
    raise VendorError(
        f"{package.url} at {package.sha} has no package named {package.name!r}"
    )


def write_checksum(package_root: Path) -> None:
    """`.cargo-checksum.json` as `cargo vendor` writes it: sha256 per file, `package: null`."""
    files = {}
    for path in sorted(package_root.rglob("*")):
        if path.is_file():
            digest = hashlib.sha256(path.read_bytes()).hexdigest()
            files[path.relative_to(package_root).as_posix()] = digest
    checksum = {"files": files, "package": None}
    (package_root / CHECKSUM_FILE).write_text(
        json.dumps(checksum, sort_keys=True, separators=(",", ":")), encoding="utf-8"
    )


def materialise(
    package: GitPackage,
    out: Path,
    cargo_home: Path,
    token: str | None,
    pause: float,
) -> str:
    """Write `<out>/<name>/` from cargo's checkout or one fetch; says where it came from."""
    with tempfile.TemporaryDirectory(prefix="vendor-git-") as scratch_name:
        scratch = Path(scratch_name)
        exported = exported_cache(cargo_home, package, scratch)
        if exported is not None:
            tree, origin = exported
        else:
            checkout = scratch / "checkout"
            checkout.mkdir()
            fetch_checkout(package, token, checkout, pause)
            tree = checkout
            origin = f"fetched {package.url} at {package.sha}"
        source = package_dir(tree, package)
        dest = out / package.name
        # `.cargo-ok` is cargo's own marker inside its checkouts, not source.
        shutil.copytree(
            source, dest, ignore=shutil.ignore_patterns(".git", ".cargo-ok")
        )
        write_checksum(dest)
    return origin


def config_text(packages: list[GitPackage], directory: str) -> str:
    """The `[source]` replacement `cargo vendor` prints, one entry per git source."""
    lines = [
        "# Written by scripts/vendor_git_deps.py (#341): rerun it, do not edit.",
        "# The image copies this file to /src/.cargo/config.toml, so `directory`",
        "# is relative to /src, the directory that holds `.cargo/`.",
        "",
    ]
    seen: set[str] = set()
    for package in packages:
        if package.config_key in seen:
            continue
        seen.add(package.config_key)
        lines += [
            f"[source.{json.dumps(package.config_key)}]",
            f"git = {json.dumps(package.url)}",
            f"{package.ref_key} = {json.dumps(package.ref)}",
            f'replace-with = "{REPLACEMENT}"',
            "",
        ]
    if seen:
        lines += [
            f"[source.{REPLACEMENT}]",
            f"directory = {json.dumps(Path(directory).as_posix())}",
            "",
        ]
    return "\n".join(lines)


def vendor(
    lock: Path,
    out: Path,
    cargo_home: Path,
    token: str | None,
    pause: float = PAUSE,
) -> list[str]:
    """Write every git package of `lock` under `out`, plus `out/config.toml`.

    `out` is rebuilt from scratch, so a package the lock no longer names cannot
    linger, and on any failure it is removed again rather than left half written.
    Returns one line per package for the caller to print.
    """
    packages = git_packages(lock)
    names = [package.name for package in packages]
    clashes = sorted({name for name in names if names.count(name) > 1})
    if clashes:
        raise VendorError(
            f"{', '.join(clashes)}: locked from more than one git source, "
            "which this script does not vendor"
        )
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    try:
        lines = [
            f"{package.name} {materialise(package, out, cargo_home, token, pause)}"
            for package in packages
        ]
        directory = os.path.relpath(out, REPO)
        (out / "config.toml").write_text(
            config_text(packages, directory), encoding="utf-8"
        )
    except (VendorError, OSError):
        shutil.rmtree(out, ignore_errors=True)
        raise
    return lines


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Write Cargo.lock's git dependencies for the php-sapi image (#341)."
    )
    parser.add_argument(
        "--lock", type=Path, default=DEFAULT_LOCK, help="the Cargo.lock to read"
    )
    parser.add_argument(
        "--out", type=Path, default=DEFAULT_OUT, help="the directory to rebuild"
    )
    parser.add_argument(
        "--cargo-home",
        type=Path,
        default=default_cargo_home(),
        help="cargo's home; its git/checkouts are read before any fetch "
        "(default $CARGO_HOME or ~/.cargo)",
    )
    args = parser.parse_args(argv)
    try:
        lines = vendor(
            args.lock,
            args.out,
            args.cargo_home,
            os.environ.get("GITHUB_TOKEN") or None,
        )
    except (VendorError, OSError) as error:
        print(f"vendor-git: FAIL {error}", file=sys.stderr)
        return 1
    if not lines:
        print(f"vendor-git: {args.lock} has no git packages; wrote config.toml only")
    for line in lines:
        print(f"vendor-git: {line}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
