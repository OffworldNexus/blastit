---
name: Dispatch
description: How Blastit orchestrators spawn subagents. Covers the routing table, crisp standalone briefs naming the issue, the 1-Cargo-writer rule, fast-check vs check gate split, and the escalation ladder.
---

# Dispatch protocol

## Routing table

| Agent | Tier | Responsibility | Can spawn |
|---|---|---|---|
| `conductor` | cheap (Haiku) | Top-level loop over GitHub milestones and epics; starts one `lead` per epic; opens release PRs; talks to the owner. Never edits code/docs. | `lead`, `planner`, `strategist`, `architect`, `expert`, `researcher`, `review-arch`, `review-ux`, `writer`, `implementer` |
| `lead` | cheap (Haiku) | Owns one epic (`EPIC=#<n>`): its worktree, branch and PR. Runs 1 sequential Cargo writer, parallel `review-arch` + `review-ux`, noise filtering, one commit per task, `make check` once at the epic gate. | `implementer`, `writer`, `review-arch`, `review-ux`, `planner`, `researcher`, `visual-checker`, `expert`, `architect`, `strategist` |
| `planner` | cheap (Haiku) | Turns a milestone or epic into **3–4 coarse vertical slices** as sub-issues; triages `status:triage` issues. | `explore` |
| `implementer` | cheap (Haiku) | Implements Rust/Python features, refactors, and lab-first socket/frame tests (`make fast-check`). Never commits. | `explore` |
| `writer` | cheap (Haiku) | Lean (`75–95` lines), visual (Mermaid + admonitions), command-first user docs & DX specs (`make docs-check`). Never touches `crates/`. | — |
| `review-arch` | cheap (Haiku) | Architecture, Constructor IoC, deduplication, security & lab-test review of `git diff <base>`. Read-only. | — |
| `review-ux` | cheap (Haiku) | CLI terminal craft, visual Mermaid docs & `Blastfile` DX purity review of `git diff <base>`. Read-only. | — |
| `researcher` | cheap (Haiku) | Protocols, frameworks, WASM codecs & licenses, CVEs -> `docs/research/`. | `researcher`, `explore` |
| `visual-checker` | cheap (Haiku) | Opens the built Zensical site in a browser; Mermaid, light/dark/mobile screenshots. Read-only. | — |
| `architect` | **expensive** (Opus) | Core DX blueprints, `Blastfile`/CLI UX surfaces, security/runtime architecture. | `review-arch`, `review-ux`, `researcher`, `explore` |
| `strategist` | **expensive** (Opus) | Owns the milestones' exit criteria and `docs/VISION.md`; milestone gates, design acceptance, replans. | `planner`, `researcher`, `review-arch`, `review-ux`, `writer`, `implementer`, `visual-checker`, `explore` |
| `expert` | **expensive** (Opus) | Last resort when cheap attempts fail on a hard bug or cross-cutting surgery. | `explore`, `researcher` |

**Priority:** the DX gate lead (`lead` with `EPIC=` the `DX gate` issue; docs lead + `implementer`) runs before any hardening or security lead and outranks it (`dx-first` §5, conductor Boot step 9).

## Brief template (parent -> child)

Children start with **zero context**; do not ask leaf agents to load skills. Keep briefs <= 35
lines, paste the issue's Goal/Paths/Acceptance (workers do not call `gh`), and name exact files:

```text
ROLE: You are `<agent>` for Blastit issue #<n> "<title>".
WORKTREE: <absolute path of the epic worktree>; work only there.
GOAL / ACCEPTANCE: <pasted from the issue>
TARGETS: <exact file paths to read/edit>; also read docs/knowledge/LESSONS.md.
ATTEMPT: <n>. <If a fix pass: list ONLY the filtered genuine [BLOCKER]/[MAJOR] defects.>
SCOPE: Only touch <paths from the issue>.
VERIFY: run <make fast-check | make docs-check | acceptance cmd> ONCE at the end.
DO NOT: git add/commit/push, gh, read .env, or edit files after the final check.
REPORT: reply with the report block below. On any red check or test, fill FLAKE_EVIDENCE (the parent posts it; you do not call gh).
```

## Report template (child -> parent)

```text
STATUS: done | needs_split | blocked | failed
ISSUE: #<n>
SUMMARY: <2-4 lines>
EVIDENCE: <one line per verification command: PASS/FAIL + command + tail>
FLAKE_EVIDENCE: <only on a red check or test: the first failing assertion, then the last 20 stderr lines, verbatim, then the output of uptime>
FILES: <changed paths, comma-separated>
FOLLOWUPS: <out-of-scope findings, one line each, or "none">
RELEASE_READY: <optional: version, when a milestone gate passed>
BLOCKER: <only if blocked/failed: exact cause and what unblocks it>
SPLIT: <only if needs_split: 3-4 coarse vertical slices, one line each>
```

The parent turns `SUMMARY` + `EVIDENCE` into the issue comment and each `FOLLOWUPS` line into a new
`status:triage` issue.

## Concurrency & gates

- **1 sequential Cargo writer per worktree:** at most one `implementer`/`expert` at a time, so
  `Cargo.lock` and `target/` never collide. Different epics run in different worktrees, so up to four leads
  may run in parallel, but never two Docker/e2e-heavy gates at once on this machine.
  CPU-burner measurement runs (`yes`/busy loops for flake proofs) are serialised, at most one at a time,
  because they make every other lead's timing tests fail (see #401).
- **Parallel read-only reviews:** `review-arch` and `review-ux` together, against `<base sha>`.
- **Gate split:** tasks run `make fast-check` (or `make docs-check`); `make check` runs once per epic.
- **Load and flake proofs run on the rig:** CPU burners, `yes`, busy loops and 100-run loops never run
  on the local host; use `make load-rig BRANCH=<b> CMD='…'` (`tools/load_rig.py`). Locally, one cargo job
  at a time. Burners are the lead's to stop; the rig stops its own.
- **Cargo is serialised per worktree by `make`:** every cargo command of a worktree goes through
  `scripts/cargo-job.sh` (flock, tests included). It does not cover a build followed by a later recipe that
  reads `target/debug/blastit` (`rs-no-python`, `universal-smoke`, `test-critical`); a bare `cargo` bypasses it.
- **Evidence for a vanished `target/debug` (#489):** a `TRIPWIRE: target/debug` or `target/debug/blastit
  vanished` line, or `<worktree>/.cargo-job.log`, is what to post on #489.

## Escalation ladder

| Trigger | Action |
|---|---|
| Review finds a genuine `[BLOCKER]`/`[MAJOR]` | Filter noise (paperwork nits, regex-guard requests, `MINOR` style churn); dispatch **one** consolidated fix pass to the cheap owner. |
| The fix pass fails, or the same genuine bug repeats | Comment `Escalated to expert: <reason>.` on the task, dispatch `expert`. |
| `expert` fails | Label the task `status:blocked`, comment the cause, report up; `conductor` asks `strategist` to replan the epic. |
| `needs_split` | Keep the task; `planner` adds 3–4 sub-issues under it, and the lead works those instead. |
| Core architecture / major UX surface (`owner:architect`) | `architect`, then `strategist` acceptance. |
| Milestone gate | `strategist`, always. |
