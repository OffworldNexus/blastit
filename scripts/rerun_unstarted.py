#!/usr/bin/env python3
"""Rerun the jobs GitHub never started, and nothing else (bug #195).

A job can be handed to no runner at all: GitHub gives up on acquiring a hosted
runner after 15-19 minutes and records the job as `cancelled`, with no `runner_id`,
no `runner_name` and no steps. The recorded case is run 47375067320, attempt 1,
where that job sat inside a run concluded `failure` (every other job passed).
That is an infrastructure failure, not a test failure, so
`.github/workflows/rerun-unstarted.yml` asks GitHub to rerun the failed jobs of
that attempt. `gh run rerun --failed` reruns *every* failed job and every
cancelled one, so the workflow may only ask when no other job needs a decision of
its own. A job that was assigned a runner or ran a step has a real result, and it
keeps the whole run as it is. A run cancelled as a whole is never reached: the
workflow only runs for a run concluded `failure`.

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
# Conclusions a job that never reached a runner can carry: a job GitHub gave up on
# is `cancelled`, and a job that failed before it got a runner is `failure`.
NEVER_STARTED = frozenset({"failure", "cancelled", "timed_out"})
# Conclusions that name a real failure, as opposed to a cancellation.
REAL_FAILURE = frozenset({"failure", "timed_out"})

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
    """A job GitHub never handed to a runner (bug #195).

    The recorded signature is `conclusion` `cancelled`, `runner_id` 0,
    `runner_name` "" and `steps` [] (run 47375067320, attempt 1). The same shape
    with `failure` is a job that failed before it got a runner. A job counts only
    when it has no runner id, no runner name and no step at all: any one of them
    means a runner was assigned or work ran, and the result is then real.
    """
    return (
        job.get("conclusion") in NEVER_STARTED
        and not _has_runner(job)
        and not job.get("steps")
    )


def blocks(job: dict[str, Any]) -> bool:
    """Whether this job keeps the rerun from happening (`#195`).

    Every job that is not benign and is not never-started blocks: a real failure,
    a cancellation after the job got a runner or a step, and any conclusion this
    script does not know (`startup_failure`, `action_required`). A rerun would
    not fix their cause, and `--failed` would rerun them with the rest.
    """
    return job.get("conclusion") not in BENIGN and not is_unstarted(job)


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
            f"conclusion {job.get('conclusion')}, runner_id {_runner_id(job)}, "
            f"runner {_runner(job)}, {steps})"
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
    return bool(job.get("runner_id")) or bool(job.get("runner_name"))


def _label(job: dict[str, Any]) -> str:
    if is_unstarted(job):
        return "never started"
    if job.get("conclusion") in REAL_FAILURE:
        return "real failure"
    return "blocks rerun"


def _runner(job: dict[str, Any]) -> str:
    return str(job.get("runner_name") or "never assigned")


def _runner_id(job: dict[str, Any]) -> str:
    runner_id = job.get("runner_id")
    return "none" if runner_id is None else str(runner_id)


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
            "stdout: rerun=true or rerun=false. stderr: the per-job log. A job never "
            "started when its conclusion is failure, cancelled or timed_out with no "
            "runner_id, runner_name or steps; any other non-success job blocks the "
            "rerun. Exit 0 for a decision, 2 for input that is not a jobs-API document."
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
