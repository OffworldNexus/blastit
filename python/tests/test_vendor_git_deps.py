"""`scripts/vendor_git_deps.py`: the git packages `Cargo.lock` pins, written for the image (#341).

Real git throughout: an upstream repository with a real commit, a real `Cargo.lock`
text, and cargo's checkout layout made by a real `git clone`. Nothing is mocked.
Legs: cargo's own checkout on this host answers from the locked commit's tracked
files even when the checkout is dirty (the URL is `.invalid`, so a fetch would
fail); one bounded fetch of the locked commit answers when there is no checkout; a
locked commit that cannot be had is refused by name, leaving no output behind; and
the token reaches github.com through the environment only, never argv or a message.
"""

from __future__ import annotations

import hashlib
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path
from types import ModuleType

SCRIPT = Path(__file__).resolve().parents[2] / "scripts" / "vendor_git_deps.py"
GIT_IDENTITY = {
    "GIT_AUTHOR_NAME": "vendor-test",
    "GIT_AUTHOR_EMAIL": "vendor-test@example.invalid",
    "GIT_COMMITTER_NAME": "vendor-test",
    "GIT_COMMITTER_EMAIL": "vendor-test@example.invalid",
}
UNREACHABLE_URL = "https://github.invalid/OffworldNexus/pregresql"
GITHUB_URL = "https://github.com/OffworldNexus/pregresql"
FIXTURE_TOKEN = "ghp_fixturetoken0123456789"


def _load() -> ModuleType:
    spec = importlib.util.spec_from_file_location("vendor_git_deps", SCRIPT)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    # `dataclasses` resolves string annotations through `sys.modules`, so the
    # module must be registered before it executes.
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


MODULE = _load()


def _git(cwd: Path, *args: str) -> str:
    result = subprocess.run(
        ["git", *args],
        cwd=cwd,
        env=dict(os.environ, **GIT_IDENTITY),
        check=True,
        capture_output=True,
        text=True,
    )
    return result.stdout.strip()


def _upstream(root: Path) -> str:
    """A real repository holding one `pregresql` crate at `root/pregresql`; its commit."""
    repo = root / "pregresql"
    (repo / "src").mkdir(parents=True)
    (repo / "Cargo.toml").write_text(
        '[package]\nname = "pregresql"\nversion = "0.1.0"\nedition = "2021"\n',
        encoding="utf-8",
    )
    (repo / "src" / "lib.rs").write_text("pub fn hello() {}\n", encoding="utf-8")
    _git(repo, "init", "-q")
    _git(repo, "add", "-A")
    _git(repo, "commit", "-q", "-m", "upstream")
    return _git(repo, "rev-parse", "HEAD")


def _lock(url: str, sha: str) -> str:
    """A `Cargo.lock` with one registry package (skipped) and one git package."""
    return (
        "version = 4\n\n"
        '[[package]]\nname = "serde"\nversion = "1.0.0"\n'
        'source = "registry+https://github.com/rust-lang/crates.io-index"\n\n'
        '[[package]]\nname = "pregresql"\nversion = "0.1.0"\n'
        f'source = "git+{url}?rev={sha}#{sha}"\n'
    )


def _package(url: str, sha: str):
    return MODULE.parse_package(
        {"name": "pregresql", "source": f"git+{url}?rev={sha}#{sha}"}
    )


class VendorGitDepsTest(unittest.TestCase):
    def assert_vendored(self, out: Path, url: str, sha: str) -> None:
        package = out / "pregresql"
        self.assertEqual(
            (package / "src" / "lib.rs").read_text(encoding="utf-8"),
            "pub fn hello() {}\n",
        )
        self.assertFalse((package / ".git").exists())

        checksum = json.loads(
            (package / ".cargo-checksum.json").read_text(encoding="utf-8")
        )
        self.assertIsNone(checksum["package"])
        self.assertNotIn(".cargo-checksum.json", checksum["files"])
        manifest = hashlib.sha256((package / "Cargo.toml").read_bytes()).hexdigest()
        self.assertEqual(checksum["files"]["Cargo.toml"], manifest)

        config = tomllib.loads((out / "config.toml").read_text(encoding="utf-8"))
        self.assertEqual(
            config["source"][f"git+{url}?rev={sha}"],
            {"git": url, "rev": sha, "replace-with": "vendored-git"},
        )
        self.assertIn("directory", config["source"]["vendored-git"])

    def test_cargo_checkout_answers_from_the_commit_not_the_working_tree(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            sha = _upstream(root)
            # cargo's layout: git/checkouts/<repo>-<hash>/<short sha>/, a real clone
            cargo_home = root / "cargo-home"
            checkout = (
                cargo_home / "git" / "checkouts" / "pregresql-0123456789abcdef"
            ) / sha[:7]
            checkout.parent.mkdir(parents=True)
            _git(root, "clone", "-q", str(root / "pregresql"), str(checkout))
            # The checkout is not pristine: an untracked file and a local edit to a
            # tracked file. Neither may reach the vendored copy.
            (checkout / "untracked.txt").write_text("not committed\n", encoding="utf-8")
            (checkout / "src" / "lib.rs").write_text(
                "pub fn local_edit() {}\n", encoding="utf-8"
            )
            lock = root / "Cargo.lock"
            lock.write_text(_lock(UNREACHABLE_URL, sha), encoding="utf-8")
            out = root / "out"

            lines = MODULE.vendor(lock, out, cargo_home, None, pause=0)

            self.assertEqual(len(lines), 1)
            self.assertIn("from cargo's checkout", lines[0])
            self.assert_vendored(out, UNREACHABLE_URL, sha)
            self.assertFalse((out / "pregresql" / "untracked.txt").exists())
            checksum = json.loads(
                (out / "pregresql" / ".cargo-checksum.json").read_text(encoding="utf-8")
            )
            self.assertNotIn("untracked.txt", checksum["files"])

    def test_without_a_checkout_one_bounded_fetch_of_the_locked_commit(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            sha = _upstream(root)
            url = (root / "pregresql").as_uri()
            lock = root / "Cargo.lock"
            lock.write_text(_lock(url, sha), encoding="utf-8")
            out = root / "out"

            lines = MODULE.vendor(lock, out, root / "empty-cargo-home", None, pause=0)

            self.assertEqual(len(lines), 1)
            self.assertIn("fetched", lines[0])
            self.assert_vendored(out, url, sha)

    def test_a_commit_that_cannot_be_had_is_refused_by_name(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            _upstream(root)
            url = (root / "pregresql").as_uri()
            missing = "1" * 40
            lock = root / "Cargo.lock"
            lock.write_text(_lock(url, missing), encoding="utf-8")
            out = root / "out"

            with self.assertRaises(MODULE.VendorError) as caught:
                MODULE.vendor(lock, out, root / "empty-cargo-home", None, pause=0)

            message = str(caught.exception)
            self.assertIn(url, message)
            self.assertIn(missing, message)
            self.assertFalse(out.exists(), "a refused vendor must leave no output")


class TokenTest(unittest.TestCase):
    """The token reaches github.com through git's environment, and nowhere else."""

    def test_github_gets_the_extraheader_through_the_environment_only(self) -> None:
        env = MODULE.auth_env(GITHUB_URL, FIXTURE_TOKEN)
        self.assertEqual(env["GIT_CONFIG_COUNT"], "1")
        self.assertEqual(
            env["GIT_CONFIG_KEY_0"], "http.https://github.com/.extraheader"
        )
        self.assertEqual(
            env["GIT_CONFIG_VALUE_0"],
            f"AUTHORIZATION: basic {MODULE.basic_credential(FIXTURE_TOKEN)}",
        )

    def test_other_hosts_and_files_get_no_credential(self) -> None:
        for url in (
            "file:///srv/mirror/pregresql",
            "https://example.com/OffworldNexus/pregresql",
            "https://github.com.example.invalid/OffworldNexus/pregresql",
        ):
            self.assertEqual(MODULE.auth_env(url, FIXTURE_TOKEN), {}, url)
        self.assertEqual(MODULE.auth_env(GITHUB_URL, None), {})

    def test_no_argv_carries_the_token_or_its_credential(self) -> None:
        sha = "e" * 40
        package = _package(GITHUB_URL, sha)
        argv = " ".join(MODULE.fetch_args(Path("/scratch/checkout"), package))
        credential = MODULE.basic_credential(FIXTURE_TOKEN)
        self.assertIn(sha, argv)
        self.assertNotIn(FIXTURE_TOKEN, argv)
        self.assertNotIn(credential, argv)

    def test_a_message_never_shows_the_token_or_its_credential(self) -> None:
        credential = MODULE.basic_credential(FIXTURE_TOKEN)
        stderr = (
            f"fatal: rejected {FIXTURE_TOKEN} and AUTHORIZATION: basic {credential}"
        )
        message = MODULE.redact(stderr, FIXTURE_TOKEN)
        self.assertNotIn(FIXTURE_TOKEN, message)
        self.assertNotIn(credential, message)
        self.assertIn("***", message)


if __name__ == "__main__":
    unittest.main()
