"""The Vite canary (`#613`): the version it tests, and the issue a red canary opens.

`.github/workflows/vite-matrix.yml` runs the six `v8_` app legs of `make vite-matrix`
with `BLASTIT_VITE_CANARY=<version>`, which installs that Vite over each app's lock for
one run. The canary runs on a schedule and on demand, never on a pull request, so a red
canary says that the next Vite broke Blastit and blocks nothing.

One issue per version. A red canary leg comments on the open issue whose title is
exactly `Vite canary red: vite@<channel> <version>`, or opens that issue when there is
none. A green canary leg does nothing: a human closes the issue once the version is
supported or the failure is fixed. A closed issue does not match, so a later red run
for the same version opens a new one.

Usage (stdlib only):

    scripts/vite_canary.py resolve latest          # the `latest` dist-tag
    scripts/vite_canary.py resolve prerelease      # the newest pre-release of that major
    scripts/vite_canary.py report --channel latest --version 8.4.2 \\
        --log vite-canary.log --run-url <url> [--dry-run]

`resolve` prints one version on stdout. A `prerelease` that is not newer than `latest`
prints nothing, and a `::notice::` on stderr says so. The pre-release must be of the
same major as `latest`: Blastit refuses a Vite major it does not support, so a canary
on one would only report that refusal. `report` needs `gh` and `GH_TOKEN`; `--dry-run`
prints the title and body and calls nothing.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

EXIT_FAILURE = 1
CHANNELS = ("latest", "prerelease")
PACKAGE = "vite"
TITLE_PREFIX = "Vite canary red: vite@"
ISSUE_LABELS = ("kind:bug", "status:triage", "area:core")
SUPPORT_URL = (
    "https://github.com/OffworldNexus/blastit/blob/develop/"
    "docs/frameworks/vite/index.md#requirements"
)
TAIL_LINES = 60
ANSI = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)")
FAILED = re.compile(r"^test (\S+) \.\.\. FAILED$", re.MULTILINE)
STDOUT_BLOCK = re.compile(r"^---- (\S+) stdout ----$")
REFUSAL = re.compile(r"vite (\S+) is installed; blastit dev supports")
SEMVER = re.compile(r"(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?")


class CanaryError(RuntimeError):
    """A registry or `gh` call failed, or answered with something unexpected."""


def _split(version: str) -> tuple[int, int, int, str | None] | None:
    """`(major, minor, patch, prerelease)` of a whole semver string, or None."""
    match = SEMVER.fullmatch(version)
    if match is None:
        return None
    major, minor, patch, prerelease = match.groups()
    return int(major), int(minor), int(patch), prerelease


def _prerelease_key(prerelease: str) -> tuple[tuple[int, int, str], ...]:
    """Semver order: numeric identifiers compare as numbers and sort below the rest."""
    return tuple(
        (0, int(part), "") if part.isdigit() else (1, 0, part)
        for part in prerelease.split(".")
    )


def newest_prerelease(versions: list[str], latest: str) -> str | None:
    """The highest pre-release of `latest`'s major that is newer than `latest`."""
    parts = _split(latest)
    if parts is None:
        raise CanaryError(f"the latest dist-tag is not a semver version: {latest!r}")
    major, minor, patch, _ = parts
    candidates = []
    for version in versions:
        found = _split(version)
        if found is None or found[3] is None or found[0] != major:
            continue
        core = found[:3]
        if core <= (major, minor, patch):
            continue
        candidates.append((core, _prerelease_key(found[3]), version))
    return max(candidates)[2] if candidates else None


def _npm_view(field: str) -> Any:
    try:
        result = subprocess.run(
            ["npm", "view", PACKAGE, field, "--json"],
            capture_output=True,
            text=True,
            check=False,
        )
    except OSError as error:
        raise CanaryError(f"cannot run npm: {error}") from error
    if result.returncode != 0:
        raise CanaryError(f"npm view {PACKAGE} {field} failed: {result.stderr.strip()}")
    try:
        return json.loads(result.stdout)
    except json.JSONDecodeError as error:
        raise CanaryError(
            f"npm view {PACKAGE} {field} printed no JSON: {error}"
        ) from error


def resolve(channel: str) -> str | None:
    tags = _npm_view("dist-tags")
    if isinstance(tags, list) and len(tags) == 1:
        tags = tags[0]  # npm wraps a single answer in a one-element list
    latest = tags.get("latest") if isinstance(tags, dict) else None
    if not isinstance(latest, str) or _split(latest) is None:
        raise CanaryError(f"npm dist-tags name no semver latest: {tags!r}")
    if channel == "latest":
        return latest
    versions = _npm_view("versions")
    listed = [versions] if isinstance(versions, str) else versions
    if not isinstance(listed, list):
        raise CanaryError(f"npm view {PACKAGE} versions is not a list: {versions!r}")
    newest = newest_prerelease([v for v in listed if isinstance(v, str)], latest)
    if newest is None:
        sys.stderr.write(
            "::notice::no newer pre-release of vite: latest is "
            f"{latest}, and no pre-release of its major is newer, so the "
            "prerelease canary has nothing to test\n"
        )
    return newest


def _plain(text: str) -> str:
    """The log with terminal escapes (CSI colours, OSC hyperlinks) removed."""
    return ANSI.sub("", text)


def _fence(text: str) -> str:
    """A backtick fence that no backtick run in `text` can close."""
    longest = max((len(run) for run in re.findall(r"`+", text)), default=0)
    return "`" * max(3, longest + 1)


def _failing_legs(text: str) -> str:
    legs = list(dict.fromkeys(FAILED.findall(text)))
    if not legs:
        return "none named in the log (see the run)"
    return ", ".join(f"`{leg}`" for leg in legs)


def _first_failure(text: str) -> str | None:
    """The `panicked at` line and the line after it, from the first failed leg's stdout."""
    lines = text.splitlines()
    start = next((i for i, line in enumerate(lines) if STDOUT_BLOCK.match(line)), None)
    if start is None:
        return None
    end = next(
        (
            i
            for i in range(start + 1, len(lines))
            if STDOUT_BLOCK.match(lines[i]) or lines[i] == "failures:"
        ),
        len(lines),
    )
    for index in range(start + 1, end):
        if "panicked at" in lines[index]:
            following = lines[index + 1].strip() if index + 1 < len(lines) else ""
            return " ".join(part for part in (lines[index].strip(), following) if part)
    return None


def _cause(text: str) -> str | None:
    """Named first on the issue when Blastit refused the Vite major it found."""
    match = REFUSAL.search(text)
    if match is None:
        return None
    return (
        f"Cause: Vite {match.group(1)} is outside the supported majors (6, 7, 8): "
        "blastit refused it, which is the support policy working; decide whether "
        "to support this major."
    )


def _render(text: str, channel: str, version: str, run_url: str, heading: str) -> str:
    tail = "\n".join(text.splitlines()[-TAIL_LINES:])
    fence = _fence(tail)
    lines = [heading, ""]
    cause = _cause(text)
    if cause is not None:
        lines += [cause, ""]
    lines += [
        f"- Version under test: `{version}` (`vite@{channel}`)",
        f"- Failing legs: {_failing_legs(text)}",
        "- First failure: "
        + (_first_failure(text) or "none found in the log (see the run)"),
        f"- Reproduce: `BLASTIT_VITE_CANARY={version} make vite-matrix VITE_MATRIX_FILTER=v8_`",
        f"- Run: {run_url}",
        "",
        f"Last {TAIL_LINES} lines of the log:",
        "",
        f"{fence}text",
        tail,
        fence,
        "",
        "Not blocking: the canary never runs on a pull request.",
        f"Support policy: {SUPPORT_URL}",
    ]
    return "\n".join(lines)


def _gh(*args: str) -> str:
    try:
        result = subprocess.run(
            ["gh", *args], capture_output=True, text=True, check=False
        )
    except OSError as error:
        raise CanaryError(f"cannot run gh: {error}") from error
    if result.returncode != 0:
        raise CanaryError(f"gh {' '.join(args[:2])} failed: {result.stderr.strip()}")
    return result.stdout


def _open_issue(title: str) -> int | None:
    """The number of the open `kind:bug` issue with exactly this title, if any."""
    listed = _gh(
        "issue",
        "list",
        "--state",
        "open",
        "--label",
        "kind:bug",
        "--limit",
        "500",
        "--json",
        "number,title",
    )
    try:
        issues = json.loads(listed)
    except json.JSONDecodeError as error:
        raise CanaryError(f"gh issue list printed no JSON: {error}") from error
    for issue in issues:
        if issue["title"] == title:
            return int(issue["number"])
    return None


def report(
    channel: str, version: str, log: Path, run_url: str, *, dry_run: bool
) -> int:
    raw = log.read_text(encoding="utf-8", errors="replace") if log.exists() else ""
    text = _plain(raw)
    title = f"{TITLE_PREFIX}{channel} {version}"
    opening = (
        f"Vite canary (`vite@{channel}` = `{version}`) failed on the v8 app legs "
        "of `make vite-matrix`, on Node 24."
    )
    again = f"Still red: the canary on `vite@{channel}` = `{version}` failed again."
    if dry_run:
        print(f"title: {title}")
        print(f"labels: {', '.join(ISSUE_LABELS)}")
        print("(an open issue with exactly this title gets a comment instead)")
        print()
        print(_render(text, channel, version, run_url, opening))
        return 0
    number = _open_issue(title)
    with tempfile.TemporaryDirectory() as scratch:
        body = Path(scratch) / "body.md"
        if number is None:
            body.write_text(
                _render(text, channel, version, run_url, opening) + "\n",
                encoding="utf-8",
            )
            label_args = [arg for label in ISSUE_LABELS for arg in ("--label", label)]
            url = _gh(
                "issue",
                "create",
                "--title",
                title,
                "--body-file",
                str(body),
                *label_args,
            )
            print(url.strip())
        else:
            body.write_text(
                _render(text, channel, version, run_url, again) + "\n",
                encoding="utf-8",
            )
            _gh("issue", "comment", str(number), "--body-file", str(body))
            print(f"commented on #{number}")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Resolve the Vite canary's version and report a red canary (#613)."
    )
    commands = parser.add_subparsers(dest="command", required=True)
    resolve_cmd = commands.add_parser(
        "resolve", help="print the version a channel names"
    )
    resolve_cmd.add_argument("channel", choices=CHANNELS)
    report_cmd = commands.add_parser(
        "report", help="comment on, or open, the kind:bug issue for a red canary"
    )
    report_cmd.add_argument("--channel", required=True, choices=CHANNELS)
    report_cmd.add_argument("--version", required=True)
    report_cmd.add_argument("--log", required=True, type=Path)
    report_cmd.add_argument("--run-url", required=True)
    report_cmd.add_argument(
        "--dry-run",
        action="store_true",
        help="print the title and body; call nothing",
    )
    args = parser.parse_args(argv)
    try:
        if args.command == "resolve":
            version = resolve(args.channel)
            if version is not None:
                print(version)
            return 0
        if _split(args.version) is None:
            parser.error(f"--version is not a semver version: {args.version!r}")
        return report(
            args.channel,
            args.version,
            args.log,
            args.run_url,
            dry_run=args.dry_run,
        )
    except CanaryError as error:
        sys.stderr.write(f"vite_canary: {error}\n")
        return EXIT_FAILURE


if __name__ == "__main__":
    raise SystemExit(main())
