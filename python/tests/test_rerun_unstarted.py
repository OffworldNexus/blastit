"""`scripts/rerun_unstarted.py`: rerun a never-started job, never a real failure (#195).

The never-started job is the recorded one from run 47375067320, attempt 1: a job
`cancelled` with `runner_id` 0, `runner_name` "" and `steps` [], inside a run that
concluded `failure`. The payloads are otherwise shaped like
`gh api repos/<repo>/actions/runs/<id>/attempts/<n>/jobs`: a job that ran has a
runner id, a runner name and its steps. The script is loaded from `scripts/` by
path, so the suite needs no package install.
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
RUN_ID = 47375067320
RECORDED_NAME = "§7.4 blastit-lsp (aarch64-apple-darwin) drives a real session"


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


def _recorded_never_started() -> dict[str, Any]:
    """The job from run 47375067320, attempt 1 (the macOS arm64 leg).

    Recorded from the jobs API as the conductor read it.
    """
    return {
        "id": 145188240697,
        "run_id": RUN_ID,
        "run_attempt": 1,
        "name": RECORDED_NAME,
        "status": "completed",
        "conclusion": "cancelled",
        "started_at": "2026-12-04T16:22:20Z",
        "completed_at": "2026-12-04T16:38:46Z",
        "labels": ["macos-latest"],
        "runner_id": 0,
        "runner_name": "",
        "runner_group_name": "",
        "steps": [],
    }


def _job(
    name: str,
    *,
    conclusion: str = "success",
    runner: str | None = RUNNER,
    steps: int = 3,
    job_id: int = 1,
) -> dict[str, Any]:
    """One job in the jobs-API shape. `runner=None` is a job never assigned one.

    The last of `steps` carries the job's conclusion when it is not `success`, so
    a failed or cancelled job reads the way GitHub records it.
    """
    assigned = runner is not None
    return {
        "id": job_id,
        "run_id": RUN_ID,
        "run_attempt": 1,
        "name": name,
        "status": "completed",
        "conclusion": conclusion,
        "started_at": "2026-12-04T16:02:10Z",
        "completed_at": "2026-12-04T16:14:52Z",
        "labels": ["ubuntu-latest"],
        "runner_id": 1000002 if assigned else 0,
        "runner_name": runner or "",
        "runner_group_name": "GitHub Actions" if assigned else "",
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


def _green_run() -> list[dict[str, Any]]:
    """Thirteen passing jobs, each on a runner with its steps: the rest of run 47375067320."""
    return [_job(f"ci job {number:02d}", job_id=number) for number in range(1, 14)]


def _ran_and_failed(name: str = "test", job_id: int = 2) -> dict[str, Any]:
    """A real failure: assigned a runner, one failed step at the end."""
    return _job(name, conclusion="failure", steps=4, job_id=job_id)


def _page(*jobs: dict[str, Any]) -> str:
    return json.dumps({"total_count": len(jobs), "jobs": list(jobs)}, indent=2)


class DecideTest(unittest.TestCase):
    def test_the_recorded_run_reruns_its_never_started_job(self) -> None:
        jobs = [*_green_run(), _recorded_never_started()]
        decision = MODULE.decide(jobs)
        self.assertTrue(decision.rerun)
        self.assertEqual(decision.unstarted, [RECORDED_NAME])
        self.assertEqual(decision.blocking, [])
        self.assertIn("rerunning the failed jobs", decision.reason)

    def test_the_recorded_job_has_no_runner_id_name_or_steps(self) -> None:
        recorded = _recorded_never_started()
        self.assertEqual(recorded["conclusion"], "cancelled")
        self.assertEqual(recorded["runner_id"], 0)
        self.assertEqual(recorded["runner_name"], "")
        self.assertEqual(recorded["steps"], [])
        self.assertTrue(MODULE.is_unstarted(recorded))
        self.assertFalse(MODULE.blocks(recorded))

    def test_attempt_2_reruns_and_attempt_3_hits_the_cap(self) -> None:
        jobs = [*_green_run(), _recorded_never_started()]
        self.assertTrue(MODULE.decide(jobs, attempt=2).rerun)
        capped = MODULE.decide(jobs, attempt=3)
        self.assertFalse(capped.rerun)
        self.assertIn("attempt cap reached (attempt 3 of at most 3)", capped.reason)
        self.assertIn("attempt cap reached", "\n".join(MODULE.describe(jobs, capped)))

    def test_a_failed_job_with_a_runner_and_a_failed_step_is_never_rerun(self) -> None:
        # Denied twin: a real failure must stay red, so nothing is rerun.
        jobs = [_job("lint", job_id=1), _ran_and_failed()]
        decision = MODULE.decide(jobs)
        self.assertFalse(decision.rerun)
        self.assertEqual(decision.unstarted, [])
        self.assertEqual(decision.blocking, ["test"])
        self.assertIn("nothing to rerun", decision.reason)
        self.assertIn("test", decision.reason)

    def test_the_recorded_job_is_held_back_beside_a_real_failure_and_named(
        self,
    ) -> None:
        jobs = [_ran_and_failed(), _recorded_never_started()]
        decision = MODULE.decide(jobs)
        self.assertFalse(decision.rerun)
        self.assertEqual(decision.unstarted, [RECORDED_NAME])
        self.assertEqual(decision.blocking, ["test"])
        self.assertIn(
            f"not rerunning ({RECORDED_NAME}, never started) because "
            "`gh run rerun --failed` would also rerun the real failure: test",
            decision.reason,
        )
        log = "\n".join(MODULE.describe(jobs, decision))
        self.assertIn("real failure", log)
        self.assertIn("rerun=false", log)

    def test_a_cancelled_job_with_steps_blocks_the_recorded_job(self) -> None:
        # A user cancel after the job started: its steps are real, so no rerun.
        jobs = [
            _recorded_never_started(),
            _job("integration", conclusion="cancelled", steps=2, job_id=4),
        ]
        decision = MODULE.decide(jobs)
        self.assertFalse(decision.rerun)
        self.assertEqual(decision.unstarted, [RECORDED_NAME])
        self.assertEqual(decision.blocking, ["integration"])

    def test_a_cancelled_job_with_a_runner_id_but_no_steps_blocks(self) -> None:
        setup = _job("setup", conclusion="cancelled", steps=0, job_id=5)
        self.assertFalse(MODULE.is_unstarted(setup))
        self.assertTrue(MODULE.blocks(setup))
        decision = MODULE.decide([_recorded_never_started(), setup])
        self.assertFalse(decision.rerun)
        self.assertEqual(decision.blocking, ["setup"])
        alone = MODULE.decide([setup])
        self.assertFalse(alone.rerun)
        self.assertEqual(alone.unstarted, [])

    def test_a_failure_with_no_runner_is_still_unstarted(self) -> None:
        # The earlier synthetic shape: failed before it got a runner.
        job = _job("darwin", conclusion="failure", runner=None, steps=0, job_id=3)
        self.assertTrue(MODULE.is_unstarted(job))
        self.assertTrue(MODULE.decide([_job("lint"), job]).rerun)

    def test_timed_out_is_a_real_failure_only_once_it_ran(self) -> None:
        ran = _job("darwin", conclusion="timed_out", steps=2, job_id=3)
        self.assertTrue(MODULE.blocks(ran))
        self.assertFalse(MODULE.decide([ran]).rerun)
        never = _job("darwin", conclusion="timed_out", runner=None, steps=0, job_id=3)
        self.assertTrue(MODULE.decide([_job("lint"), never]).rerun)

    def test_missing_or_empty_runner_and_step_fields_count_as_absent(self) -> None:
        bare = _recorded_never_started()
        for field_name in ("runner_id", "runner_name", "steps"):
            del bare[field_name]
        self.assertTrue(MODULE.is_unstarted(bare))
        # Any one runner indicator means a runner was assigned.
        self.assertFalse(
            MODULE.is_unstarted(dict(_recorded_never_started(), runner_name="x"))
        )
        self.assertFalse(
            MODULE.is_unstarted(dict(_recorded_never_started(), runner_id=7))
        )

    def test_startup_failure_and_action_required_never_trigger_a_rerun(self) -> None:
        for conclusion in ("startup_failure", "action_required"):
            odd = _job("reuse", conclusion=conclusion, runner=None, steps=0, job_id=5)
            with self.subTest(conclusion=conclusion):
                alone = MODULE.decide([odd])
                self.assertFalse(alone.rerun)
                self.assertEqual(alone.unstarted, [])
                # Beside the recorded job it blocks too: `--failed` would rerun it,
                # and nothing here says a rerun would fix its cause.
                beside = MODULE.decide([_recorded_never_started(), odd])
                self.assertFalse(beside.rerun)
                self.assertEqual(beside.blocking, ["reuse"])

    def test_a_steps_only_job_is_not_unstarted_and_blocks(self) -> None:
        # The `steps` clause: a job with no runner id and no runner name, but with a
        # step, ran that step, so it is a real result and blocks the rerun.
        for conclusion in ("failure", "cancelled"):
            odd = _job("odd", conclusion=conclusion, runner=None, steps=1, job_id=5)
            with self.subTest(conclusion=conclusion):
                self.assertFalse(MODULE.is_unstarted(odd))
                self.assertTrue(MODULE.blocks(odd))
                decision = MODULE.decide([_recorded_never_started(), odd])
                self.assertFalse(decision.rerun)
                self.assertEqual(decision.blocking, ["odd"])

    def test_a_job_with_no_conclusion_blocks_by_default(self) -> None:
        # The conservative default: a conclusion this script cannot read, whether it
        # is missing or null, never lets a rerun through.
        for missing in (True, False):
            odd = _job("odd", runner=None, steps=0, job_id=6)
            if missing:
                del odd["conclusion"]
            else:
                odd["conclusion"] = None
            with self.subTest(missing=missing):
                self.assertFalse(MODULE.is_unstarted(odd))
                self.assertTrue(MODULE.blocks(odd))
                decision = MODULE.decide([_recorded_never_started(), odd])
                self.assertFalse(decision.rerun)
                self.assertEqual(decision.blocking, ["odd"])

    def test_success_skipped_and_neutral_never_rerun(self) -> None:
        cases = (
            _green_run(),
            [
                _job("lint"),
                _job("darwin", conclusion="skipped", runner=None, steps=0, job_id=3),
            ],
            [_job("lint"), _job("docs", conclusion="neutral", job_id=3)],
        )
        for jobs in cases:
            with self.subTest(conclusions=sorted({job["conclusion"] for job in jobs})):
                decision = MODULE.decide(jobs)
                self.assertFalse(decision.rerun)
                self.assertEqual(decision.unstarted, [])
                self.assertEqual(decision.blocking, [])

    def test_no_failed_job_means_nothing_to_rerun(self) -> None:
        for jobs in ([], _green_run()):
            decision = MODULE.decide(jobs)
            self.assertFalse(decision.rerun)
            self.assertIn("nothing to rerun", decision.reason)

    def test_the_log_names_the_runner_id_and_never_assigned(self) -> None:
        jobs = [*_green_run(), _recorded_never_started()]
        text = "\n".join(MODULE.describe(jobs, MODULE.decide(jobs)))
        self.assertIn("14 jobs in this attempt", text)
        self.assertIn("never started", text)
        self.assertIn(
            "conclusion cancelled, runner_id 0, runner never assigned, 0 steps)", text
        )
        self.assertNotIn("ci job", text)

    def test_counts_are_pluralised(self) -> None:
        one = [_job("x", conclusion="failure", steps=1, job_id=6)]
        text = "\n".join(MODULE.describe(one, MODULE.decide(one)))
        self.assertIn("1 job in this attempt", text)
        self.assertIn("1 step)", text)


class PaginationTest(unittest.TestCase):
    def test_pages_written_back_to_back_are_read_as_one_attempt(self) -> None:
        # `gh api --paginate` concatenates one object per page with no separator.
        text = _page(*_green_run()[:6]) + _page(_recorded_never_started())
        jobs = MODULE.load_jobs(text)
        self.assertEqual(len(jobs), 7)
        self.assertEqual(jobs[-1]["name"], RECORDED_NAME)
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

    def test_the_recorded_run_prints_rerun_true(self) -> None:
        result = self._run_file(_page(*_green_run(), _recorded_never_started()))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "rerun=true\n")
        self.assertIn("never started", result.stderr)
        self.assertIn(RECORDED_NAME, result.stderr)
        self.assertIn("runner_id 0, runner never assigned", result.stderr)

    def test_attempt_2_on_the_command_line_is_rerun(self) -> None:
        result = self._run_file(_page(_recorded_never_started()), "--attempt", "2")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "rerun=true\n")

    def test_attempt_3_on_the_command_line_hits_the_cap(self) -> None:
        result = self._run_file(_page(_recorded_never_started()), "--attempt", "3")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "rerun=false\n")
        self.assertIn("attempt cap reached", result.stderr)

    def test_a_real_failure_beside_the_recorded_job_prints_rerun_false(self) -> None:
        result = self._run_file(_page(_ran_and_failed(), _recorded_never_started()))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "rerun=false\n")
        self.assertIn("real failure", result.stderr)
        self.assertIn("would also rerun the real failure: test", result.stderr)

    def test_garbage_is_exit_2_with_nothing_on_stdout(self) -> None:
        # Denied twin: a broken fetch must not look like a decision.
        for text in ("this is not json", '{"jobs": [1, 2]}'):
            with self.subTest(text=text):
                result = self._run_file(text)
                self.assertEqual(result.returncode, 2)
                self.assertEqual(result.stdout, "")
                self.assertIn("bad input", result.stderr)

    def test_an_attempt_below_one_is_a_usage_error(self) -> None:
        result = self._run_file(_page(_recorded_never_started()), "--attempt", "0")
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
            input=_page(_recorded_never_started()),
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "rerun=true\n")

    def test_main_returns_the_exit_code_in_process(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "jobs.json"
            path.write_text(_page(_recorded_never_started()), encoding="utf-8")
            stdout, stderr = io.StringIO(), io.StringIO()
            with redirect_stdout(stdout), redirect_stderr(stderr):
                code = MODULE.main([str(path)])
        self.assertEqual(code, 0)
        self.assertEqual(stdout.getvalue(), "rerun=true\n")


if __name__ == "__main__":
    unittest.main()
