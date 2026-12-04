#!/usr/bin/env python3
"""Rerun the jobs GitHub never started, and nothing else (bug #195).

A hosted runner is sometimes never acquired: the job is reported `failure` with
no `runner_name` and no steps, and GitHub only gives up after 15-19 minutes. That
is an infrastructure failure, not a test failure, so
`.github/workflows/rerun-unstarted.yml` asks GitHub to rerun the failed jobs of
that attempt. `gh run rerun --failed` reruns *every* failed job (and every
cancelled one), so the workflow may only ask when no other job needs a rerun
decision of its own. A job that ran steps and failed is a real failure, and this
script says no.

Usage (stdlib only):

    gh api repos/<repo>/actions/runs/<id>/attempts/<n>/jobs --paginate > jobs.json
    scripts/rerun_unstarted.py jobs.json --attempt <n>   # the log goes to stderr
    gh api ... --paginate | scripts/rerun_unstarted.py --attempt <n>

Stdout is exactly one line, `rerun=true` or `rerun=false`, so a workflow appends
it to `$GITHUB_OUTPUT`. Exit 0 for every decision; exit 2 for input that is not a
jobs-API document, with nothing written to stdout.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

EXIT_BAD_INPUT = 2

# The workflow asks for a rerun only while `run_attempt` is below this; a verdict
# on the last attempt stands (`decide`).
MAX_ATTEMPT = 3

# Conclusions that never need a decision of their own.
BENIGN = frozenset({"success", "skipped", "neutral"})
# A failed job ran until it failed, or timed out: always a real failure.
FAILED = frozenset({"failure", "timed_out"})

_WHITESPACE = re.compile(r"\s*")


class InputError(ValueError):
    """The text is not a jobs-API document (`{"jobs": [...]}` pages)."""


@dataclass(frozen=True)
class Decision:
    rerun: bool
    reason: str
    unstarted: list[str] = field(default_factory=list)
    blocking: list[str] = field(default_factory=list)


def is_unstarted(job: dict[str, Any]) -> bool:
    """A failed job GitHub never handed to a runner (bug #195).

    The runner was never acquired, so the job has no runner name and no steps.
    Both must hold: a job that acquired a runner and then failed in setup still
    ran, and a job with steps has run.
    """
    return (
        job.get("conclusion") == "failure"
        and not _has_runner(job)
        and not job.get("steps")
    )


def blocks(job: dict[str, Any]) -> bool:
    """Whether this job keeps the rerun from happening (`#195`).

    `gh run rerun --failed` would rerun it too, so it must be a real failure, a
    cancellation that ran, or a conclusion this script does not know. A job that
    was cancelled before it got a runner never ran, and does not block.
    """
    conclusion = job.get("conclusion")
    if conclusion in BENIGN or is_unstarted(job):
        return False
    if conclusion == "cancelled":
        return _has_runner(job) or bool(job.get("steps"))
    # A failure or timeout that ran, and any other conclusion (`startup_failure`,
    # `action_required`, ...): their cause is not a runner that was never
    # acquired, so they stay red and never trigger a rerun on their own.
    return True


def decide(jobs: list[dict[str, Any]], attempt: int = 1) -> Decision:
    """Rerun only when a job never started and no other job blocks the rerun."""
    unstarted = [_name(job) for job in jobs if is_unstarted(job)]
    blocking = [_name(job) for job in jobs if blocks(job)]
    if attempt >= MAX_ATTEMPT:
        return Decision(
            rerun=False,
            reason=(
                f"attempt cap reached (attempt {attempt} of at most {MAX_ATTEMPT}): "
                "the last attempt's verdict stands"
            ),
            unstarted=unstarted,
            blocking=blocking,
        )
    if not unstarted:
        reason = "no job never started: nothing to rerun"
        if blocking:
            reason += f" (real failure: {', '.join(blocking)})"
        return Decision(
            rerun=False, reason=reason, unstarted=unstarted, blocking=blocking
        )
    if blocking:
        return Decision(
            rerun=False,
            reason=(
                f"not rerunning ({', '.join(unstarted)}, never started) because "
                "`gh run rerun --failed` would also rerun the real failure: "
                f"{', '.join(blocking)}"
            ),
            unstarted=unstarted,
            blocking=blocking,
        )
    return Decision(
        rerun=True,
        reason=(
            "every failed job never started on a runner "
            f"({', '.join(unstarted)}): rerunning the failed jobs"
        ),
        unstarted=unstarted,
    )


def describe(jobs: list[dict[str, Any]], decision: Decision) -> list[str]:
    """The human log: every job that matters, why it counts, and the verdict."""
    lines = [f"rerun-unstarted: {_count(len(jobs), 'job')} in this attempt"]
    for job in jobs:
        if not (is_unstarted(job) or blocks(job)):
            continue
        steps = _count(len(job.get("steps") or []), "step")
        lines.append(
            f"  {_label(job):<14} {_name(job)} (id {job.get('id')}, "
            f"conclusion {job.get('conclusion')}, runner {_runner(job)}, {steps})"
        )
    verdict = "rerun=true" if decision.rerun else "rerun=false"
    lines.append(f"rerun-unstarted: {verdict}: {decision.reason}")
    return lines


def load_jobs(text: str) -> list[dict[str, Any]]:
    """Every job of every `{"jobs": [...]}` page in `text`.

    `gh api --paginate` writes one such object per page, back to back with no
    separator, so the pages are read one `raw_decode` at a time.
    """
    decoder = json.JSONDecoder()
    jobs: list[dict[str, Any]] = []
    pages = 0
    position = _skip_space(text, 0)
    while position < len(text):
        try:
            page, position = decoder.raw_decode(text, position)
        except json.JSONDecodeError as error:
            raise InputError(
                f"not JSON at character {error.pos}: {error.msg}"
            ) from error
        page_jobs = page.get("jobs") if isinstance(page, dict) else None
        if not isinstance(page_jobs, list) or not all(
            isinstance(job, dict) for job in page_jobs
        ):
            raise InputError('a page is not a jobs-API object ({"jobs": [...]})')
        jobs.extend(page_jobs)
        pages += 1
        position = _skip_space(text, position)
    if not pages:
        raise InputError("no JSON object in the input")
    return jobs


def _has_runner(job: dict[str, Any]) -> bool:
    return bool(job.get("runner_name"))


def _label(job: dict[str, Any]) -> str:
    if is_unstarted(job):
        return "never started"
    if job.get("conclusion") in FAILED:
        return "real failure"
    return "blocks rerun"


def _runner(job: dict[str, Any]) -> str:
    return str(job.get("runner_name") or "never assigned")


def _count(number: int, noun: str) -> str:
    return f"{number} {noun}" if number == 1 else f"{number} {noun}s"


def _skip_space(text: str, position: int) -> int:
    return _WHITESPACE.match(text, position).end()


def _name(job: dict[str, Any]) -> str:
    return str(job.get("name") or f"job {job.get('id', '?')}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Decide whether a run attempt's never-started jobs earn a rerun (bug #195).",
        epilog=(
            "stdout: rerun=true or rerun=false. stderr: the per-job log. "
            "Exit 0 for a decision, 2 for input that is not a jobs-API document."
        ),
    )
    parser.add_argument(
        "jobs",
        nargs="?",
        default="-",
        help="jobs-API JSON (`gh api .../jobs --paginate`); '-' or omitted reads stdin",
    )
    parser.add_argument(
        "--attempt",
        type=int,
        default=1,
        help=f"the run attempt these jobs belong to (the cap is attempt {MAX_ATTEMPT})",
    )
    args = parser.parse_args(argv)
    if args.attempt < 1:
        parser.error("--attempt must be 1 or more")
    if args.jobs == "-" and sys.stdin.isatty():
        parser.error(
            "pass the jobs file, or pipe `gh api ... --paginate` JSON on stdin"
        )
    try:
        if args.jobs == "-":
            text = sys.stdin.read()
        else:
            text = Path(args.jobs).read_text(encoding="utf-8")
        jobs = load_jobs(text)
    except (OSError, ValueError) as error:
        sys.stderr.write(f"rerun-unstarted: bad input: {error}\n")
        return EXIT_BAD_INPUT
    decision = decide(jobs, args.attempt)
    sys.stderr.write("\n".join(describe(jobs, decision)) + "\n")
    sys.stdout.write(f"rerun={'true' if decision.rerun else 'false'}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
