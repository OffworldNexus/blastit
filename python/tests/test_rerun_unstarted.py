"""`scripts/rerun_unstarted.py`: rerun a never-started job, never a real failure (#195).

The payloads are shaped like `gh api repos/<repo>/actions/runs/<id>/attempts/<n>/jobs`
as GitHub records it. A job that ran has a runner name and its steps (a passing job
included); a job GitHub never assigned to a runner has `runner_name: null` and
`steps: []`. The script is loaded from `scripts/` by path, so the suite needs no
package install.
"""

from __future__ import annotations

import importlib.util
import io
import json
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from types import ModuleType
from typing import Any

SCRIPT = Path(__file__).resolve().parents[2] / "scripts" / "rerun_unstarted.py"
RUNNER = "GitHub Actions 1000002"


def _load() -> ModuleType:
    spec = importlib.util.spec_from_file_location("rerun_unstarted", SCRIPT)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    # `dataclasses` resolves string annotations through `sys.modules`, so the
    # module must be registered before it executes.
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


MODULE = _load()


def _job(
    name: str,
    *,
    conclusion: str = "success",
    runner: str | None = RUNNER,
    steps: int = 3,
    job_id: int = 1,
) -> dict[str, Any]:
    """One job in the jobs-API shape. Passing jobs ran on a runner, with steps.

    The last of `steps` carries the job's conclusion when it is not `success`, so
    a failed or cancelled job reads the way GitHub records it.
    """
    return {
        "id": job_id,
        "run_id": 987654321,
        "run_attempt": 1,
        "name": name,
        "status": "completed",
        "conclusion": conclusion,
        "runner_id": 1000002 if runner else None,
        "runner_name": runner,
        "runner_group_id": 2 if runner else None,
        "runner_group_name": "GitHub Actions" if runner else None,
        "labels": ["ubuntu-latest"],
        "steps": [
            {
                "name": f"step {number}",
                "status": "completed",
                "conclusion": (
                    conclusion
                    if number == steps and conclusion != "success"
                    else "success"
                ),
                "number": number,
            }
            for number in range(1, steps + 1)
        ],
    }


def _never_started(name: str = "aarch64-apple-darwin", job_id: int = 3) -> dict:
    """The #195 shape: `failure`, no runner, no steps, after 15-19 minutes."""
    return _job(name, conclusion="failure", runner=None, steps=0, job_id=job_id)


def _ran_and_failed(name: str = "test", job_id: int = 2) -> dict:
    return _job(name, conclusion="failure", steps=4, job_id=job_id)


def _page(*jobs: dict[str, Any]) -> str:
    return json.dumps({"total_count": len(jobs), "jobs": list(jobs)}, indent=2)


class DecideTest(unittest.TestCase):
    def test_a_never_started_job_beside_green_siblings_is_rerun(self) -> None:
        jobs = [_job("lint", job_id=1), _job("test", job_id=2), _never_started()]
        decision = MODULE.decide(jobs)
        self.assertTrue(decision.rerun)
        self.assertEqual(decision.unstarted, ["aarch64-apple-darwin"])
        self.assertEqual(decision.blocking, [])

    def test_attempt_2_with_a_never_started_job_is_rerun(self) -> None:
        decision = MODULE.decide([_never_started()], attempt=2)
        self.assertTrue(decision.rerun)

    def test_attempt_3_is_the_cap_and_never_reruns(self) -> None:
        # Denied twin: the last attempt's verdict stands, even for an unstarted job.
        jobs = [_never_started()]
        decision = MODULE.decide(jobs, attempt=3)
        self.assertFalse(decision.rerun)
        self.assertIn("attempt cap reached (attempt 3 of at most 3)", decision.reason)
        log = "\n".join(MODULE.describe(jobs, decision))
        self.assertIn("attempt cap reached", log)
        self.assertIn("rerun=false", log)

    def test_a_failed_job_that_ran_steps_is_never_rerun(self) -> None:
        # Denied twin: a real failure must stay red, so nothing is rerun.
        jobs = [_job("lint", job_id=1), _ran_and_failed()]
        decision = MODULE.decide(jobs)
        self.assertFalse(decision.rerun)
        self.assertEqual(decision.unstarted, [])
        self.assertEqual(decision.blocking, ["test"])
        self.assertIn("nothing to rerun", decision.reason)
        self.assertIn("test", decision.reason)

    def test_an_unstarted_job_beside_a_real_failure_is_held_back_and_named(
        self,
    ) -> None:
        # `--failed` reruns every failed job, so the real failure blocks the rerun
        # of the unstarted one too, and the reason names both.
        jobs = [_ran_and_failed(), _never_started()]
        decision = MODULE.decide(jobs)
        self.assertFalse(decision.rerun)
        self.assertEqual(decision.unstarted, ["aarch64-apple-darwin"])
        self.assertEqual(decision.blocking, ["test"])
        self.assertIn(
            "not rerunning (aarch64-apple-darwin, never started) because "
            "`gh run rerun --failed` would also rerun the real failure: test",
            decision.reason,
        )
        log = "\n".join(MODULE.describe(jobs, decision))
        self.assertIn("real failure", log)
        self.assertIn("rerun=false", log)

    def test_success_skipped_neutral_and_pre_runner_cancelled_never_rerun(self) -> None:
        cases = (
            [_job("lint"), _job("test", job_id=2)],
            [
                _job("lint"),
                _job("darwin", conclusion="skipped", runner=None, steps=0, job_id=3),
            ],
            [_job("lint"), _job("docs", conclusion="neutral", job_id=3)],
            [
                # Cancelled before any runner: it never ran, so it neither blocks
                # nor counts as unstarted.
                _job("lint", conclusion="cancelled", runner=None, steps=0),
                _job("darwin", conclusion="cancelled", runner=None, steps=0, job_id=3),
            ],
        )
        for jobs in cases:
            with self.subTest(conclusions=[job["conclusion"] for job in jobs]):
                decision = MODULE.decide(jobs)
                self.assertFalse(decision.rerun)
                self.assertEqual(decision.unstarted, [])
                self.assertEqual(decision.blocking, [])

    def test_a_cancelled_job_that_ran_steps_blocks_an_unstarted_rerun(self) -> None:
        jobs = [
            _never_started(),
            _job("integration", conclusion="cancelled", steps=2, job_id=4),
        ]
        decision = MODULE.decide(jobs)
        self.assertFalse(decision.rerun)
        self.assertEqual(decision.unstarted, ["aarch64-apple-darwin"])
        self.assertEqual(decision.blocking, ["integration"])

    def test_startup_failure_and_action_required_never_trigger_a_rerun(self) -> None:
        for conclusion in ("startup_failure", "action_required"):
            odd = _job("reuse", conclusion=conclusion, runner=None, steps=0, job_id=5)
            with self.subTest(conclusion=conclusion):
                alone = MODULE.decide([odd])
                self.assertFalse(alone.rerun)
                self.assertEqual(alone.unstarted, [])
                # Beside an unstarted job it blocks too: `--failed` would rerun it,
                # and nothing here says a rerun would fix its cause.
                beside = MODULE.decide([_never_started(), odd])
                self.assertFalse(beside.rerun)
                self.assertEqual(beside.blocking, ["reuse"])

    def test_a_failed_job_with_no_steps_key_and_no_runner_is_unstarted(self) -> None:
        job = _never_started()
        del job["steps"]
        job["runner_name"] = None
        self.assertTrue(MODULE.is_unstarted(job))
        self.assertTrue(MODULE.decide([_job("lint"), job]).rerun)

    def test_timed_out_job_is_a_real_failure_even_without_steps(self) -> None:
        decision = MODULE.decide(
            [_job("darwin", conclusion="timed_out", runner=None, steps=0, job_id=3)]
        )
        self.assertFalse(decision.rerun)
        self.assertEqual(decision.blocking, ["darwin"])

    def test_unstarted_needs_failure_no_runner_and_no_steps(self) -> None:
        # A failure with a runner but no steps (setup died) ran on a machine, and
        # a failure with steps but no runner name is not the #195 shape either.
        with_runner = _job("setup", conclusion="failure", steps=0, job_id=4)
        with_steps = _job("odd", conclusion="failure", runner=None, steps=1, job_id=5)
        self.assertFalse(MODULE.is_unstarted(with_runner))
        self.assertFalse(MODULE.is_unstarted(with_steps))
        self.assertTrue(MODULE.is_unstarted(_never_started()))

    def test_no_failed_job_means_nothing_to_rerun(self) -> None:
        decision = MODULE.decide([])
        self.assertFalse(decision.rerun)
        self.assertIn("nothing to rerun", decision.reason)

    def test_the_log_says_never_assigned_and_pluralises_counts(self) -> None:
        jobs = [_job("lint", job_id=1), _never_started(), _ran_and_failed()]
        text = "\n".join(MODULE.describe(jobs, MODULE.decide(jobs)))
        self.assertIn("3 jobs in this attempt", text)
        self.assertIn("runner never assigned, 0 steps)", text)
        self.assertIn("runner GitHub Actions 1000002, 4 steps)", text)
        self.assertIn(
            "1 job in this attempt",
            "\n".join(MODULE.describe([_job("x")], MODULE.decide([_job("x")]))),
        )
        one_step = _job("one", conclusion="failure", steps=1, job_id=6)
        self.assertIn(
            "1 step)", "\n".join(MODULE.describe([one_step], MODULE.decide([one_step])))
        )


class PaginationTest(unittest.TestCase):
    def test_pages_written_back_to_back_are_read_as_one_attempt(self) -> None:
        # `gh api --paginate` concatenates one object per page with no separator.
        text = _page(_job("lint", job_id=1)) + _page(_never_started())
        jobs = MODULE.load_jobs(text)
        self.assertEqual(
            [job["name"] for job in jobs], ["lint", "aarch64-apple-darwin"]
        )
        self.assertTrue(MODULE.decide(jobs).rerun)

    def test_pages_separated_by_newlines_are_read_the_same(self) -> None:
        text = _page(_job("lint", job_id=1)) + "\n" + _page(_ran_and_failed())
        jobs = MODULE.load_jobs(text)
        self.assertEqual(len(jobs), 2)
        self.assertFalse(MODULE.decide(jobs).rerun)

    def test_a_document_without_a_jobs_list_is_bad_input(self) -> None:
        for text in ('{"message": "Not Found"}', '{"jobs": {}}', "[]", "", "  \n"):
            with self.subTest(text=text), self.assertRaises(MODULE.InputError):
                MODULE.load_jobs(text)


class CommandLineTest(unittest.TestCase):
    """The workflow's view: one stdout line, a log on stderr, exit 2 on garbage."""

    def _run_file(self, text: str, *extra: str) -> subprocess.CompletedProcess[str]:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "jobs.json"
            path.write_text(text, encoding="utf-8")
            return subprocess.run(
                [sys.executable, str(SCRIPT), str(path), *extra],
                capture_output=True,
                text=True,
                check=False,
            )

    def test_a_never_started_job_prints_rerun_true(self) -> None:
        result = self._run_file(_page(_job("lint", job_id=1), _never_started()))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "rerun=true\n")
        self.assertIn("never started", result.stderr)
        self.assertIn("aarch64-apple-darwin", result.stderr)
        self.assertIn("runner never assigned", result.stderr)

    def test_attempt_2_on_the_command_line_is_rerun(self) -> None:
        result = self._run_file(_page(_never_started()), "--attempt", "2")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "rerun=true\n")

    def test_attempt_3_on_the_command_line_hits_the_cap(self) -> None:
        result = self._run_file(_page(_never_started()), "--attempt", "3")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "rerun=false\n")
        self.assertIn("attempt cap reached", result.stderr)

    def test_a_real_failure_prints_rerun_false_and_names_the_job(self) -> None:
        result = self._run_file(_page(_ran_and_failed(), _never_started()))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "rerun=false\n")
        self.assertIn("real failure", result.stderr)
        self.assertIn("test", result.stderr)

    def test_garbage_is_exit_2_with_nothing_on_stdout(self) -> None:
        # Denied twin: a broken fetch must not look like a decision.
        for text in ("this is not json", '{"jobs": [1, 2]}'):
            with self.subTest(text=text):
                result = self._run_file(text)
                self.assertEqual(result.returncode, 2)
                self.assertEqual(result.stdout, "")
                self.assertIn("bad input", result.stderr)

    def test_an_attempt_below_one_is_a_usage_error(self) -> None:
        result = self._run_file(_page(_never_started()), "--attempt", "0")
        self.assertEqual(result.returncode, 2)
        self.assertEqual(result.stdout, "")

    def test_help_states_the_contract(self) -> None:
        result = subprocess.run(
            [sys.executable, str(SCRIPT), "--help"],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("stdout: rerun=true or rerun=false.", result.stdout)

    def test_stdin_is_read_when_no_path_is_given(self) -> None:
        result = subprocess.run(
            [sys.executable, str(SCRIPT), "--attempt", "1"],
            input=_page(_never_started()),
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "rerun=true\n")

    def test_main_returns_the_exit_code_in_process(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "jobs.json"
            path.write_text(_page(_never_started()), encoding="utf-8")
            stdout, stderr = io.StringIO(), io.StringIO()
            with redirect_stdout(stdout), redirect_stderr(stderr):
                code = MODULE.main([str(path)])
        self.assertEqual(code, 0)
        self.assertEqual(stdout.getvalue(), "rerun=true\n")


if __name__ == "__main__":
    unittest.main()
