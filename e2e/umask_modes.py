"""Proves the shims `make php-sapi py-sapi` stages do not depend on the umask (#218).

    uv run --no-project e2e/umask_modes.py

Production refuses a shim, or a directory above it, that group or other can
write (`crates/blastit/src/host/facts.rs`). A CI runner or a developer host with
`umask 0002` used to build 775 shims and then be refused at boot. This builds the
real shims with `make php-sapi py-sapi` twice, once under `umask 0002` and once
under `umask 0022`, into scratch output trees, and requires:

* the same mode for every directory and file in each output tree, in both
  builds, and
* no path in either tree group- or other-writable.

Real `make`, real compilers, real files: nothing is mocked. A family (PHP,
CPython) with no shim on this host is reported as a SKIP naming what to install,
never a silent pass, the way `run_apps.py` does.
"""

from __future__ import annotations

import os
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
UMASKS = (0o002, 0o022)
FAMILIES = ("php", "py")
GROUP_OTHER_WRITE = stat.S_IWGRP | stat.S_IWOTH
SKIP_HINT = (
    "php: apt install php8.4-dev libphp8.4-embed; "
    "py: uv python install 3.13 or PY_SAPI_PYTHON_313=<path>"
)
FIX_HINT = (
    "pin the recipe's outputs with `install -d -m 0755` / `install -m 0755` "
    "and `umask 022` (see Makefile php-sapi, py-sapi)"
)


def build(umask: int, php_out: Path, py_out: Path) -> subprocess.CompletedProcess[str]:
    """Runs the real shim targets with the caller's umask set to `umask`."""
    languages = ROOT / "packaging" / "languages.sh"
    minors = subprocess.run(
        ["bash", str(languages), "--py-minors"],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.split()
    command = [
        "make",
        "-C",
        str(ROOT),
        "php-sapi",
        "py-sapi",
        f"PHP_SAPI_OUT={php_out}",
        f"PY_SAPI_OUT={py_out}",
        # One CPython minor is enough to prove the recipe, and keeps the two
        # builds (each with its own cargo target) quick.
        f"PY_MINORS={minors[0]}" if minors else "PY_MINORS=",
    ]
    return subprocess.run(
        command,
        capture_output=True,
        text=True,
        preexec_fn=lambda: os.umask(umask),
        check=False,
    )


def modes(tree: Path) -> dict[str, int]:
    """Mode of the output directory and of every file and subdirectory under it,
    keyed by path relative to `tree` (`.` is the directory itself)."""
    if not tree.is_dir():
        return {}
    found = {".": stat.S_IMODE(tree.lstat().st_mode)}
    for entry in sorted(tree.rglob("*")):
        found[entry.relative_to(tree).as_posix()] = stat.S_IMODE(entry.lstat().st_mode)
    return found


def shim_names(found: dict[str, int]) -> list[str]:
    """The `libblastit_*.so` entries of one output tree."""
    return [
        name
        for name in found
        if name.startswith("libblastit_") and name.endswith(".so")
    ]


def main() -> int:
    work = Path(tempfile.mkdtemp(prefix="blastit-umask-", dir=os.environ.get("TMPDIR")))
    try:
        trees: dict[int, dict[str, dict[str, int]]] = {}
        for umask in UMASKS:
            base = work / f"{umask:04o}"
            done = build(umask, base / "php-sapi", base / "py-sapi")
            if done.returncode != 0:
                print(
                    done.stdout[-2000:], done.stderr[-2000:], sep="\n", file=sys.stderr
                )
                print(
                    f"umask-modes: FAIL make php-sapi py-sapi under umask {umask:04o}"
                )
                return 1
            trees[umask] = {
                "php": modes(base / "php-sapi"),
                "py": modes(base / "py-sapi"),
            }

        failed = False
        counts: dict[str, int] = {}
        for family in FAMILIES:
            first, second = (trees[umask][family] for umask in UMASKS)
            first_shims, second_shims = len(shim_names(first)), len(shim_names(second))
            if first_shims != second_shims:
                failed = True
                print(
                    f"umask-modes: FAIL {family}: {first_shims} shim(s) under umask "
                    f"0002 but {second_shims} under umask 0022, so the build depends "
                    "on the umask"
                )
                continue
            if first_shims == 0:
                print(f"umask-modes: SKIP {family}: no shim built ({SKIP_HINT})")
                continue
            counts[family] = first_shims
            if first != second:
                failed = True
                print(
                    f"umask-modes: FAIL {family}: modes differ between umasks; {FIX_HINT}"
                )
                for name in sorted(set(first) | set(second)):
                    print(
                        f"  {name}: umask 0002 -> {first.get(name, 0):o}, "
                        f"umask 0022 -> {second.get(name, 0):o}"
                    )
            for umask, found in zip(UMASKS, (first, second)):
                for name, mode in sorted(found.items()):
                    if mode & GROUP_OTHER_WRITE:
                        failed = True
                        print(
                            f"umask-modes: FAIL {family}/{name} is {mode:o} under umask "
                            f"{umask:04o}: group/other-writable; {FIX_HINT}"
                        )
        if failed:
            return 1
        if not counts:
            print("umask-modes: SKIP every family: no shim could be built on this host")
            return 0
        print(
            f"umask-modes: ok php {counts.get('php', 0)}, py {counts.get('py', 0)} "
            "shim(s) have identical, non-group-writable modes under umask 0002 and 0022"
        )
        return 0
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
