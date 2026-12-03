---
name: issue-tracker
description: How Blastit tracks work in GitHub issues on OffworldNexus/blastit — milestone charters, epics and tasks as native sub-issues, blocked-by dependencies, status/kind/owner/area labels, the issue body template, the human inbox, and the exact gh commands to find, start, block, comment, close and create work. Load before reading or changing any work item.
---

# GitHub issue tracker (`OffworldNexus/blastit`)

GitHub is the single source of truth for what is planned, in progress, blocked and done. There is
no local plan. The issue is the log: one short comment per state change.

## Model

| GitHub object | Meaning |
|---|---|
| Milestone `MB — Modern 12-factor backends (0.2.x)` | One roadmap step and its version range; its description holds the exit criteria. |
| Issue `kind:milestone` | The milestone's charter (goal, context, acceptance). Its sub-issues are the epics. One per milestone. |
| Issue `kind:epic` | A feature. **One branch, one worktree, one PR.** Its sub-issues are the tasks. |
| Issue `kind:task` | One vertical slice: one implementer pass, one commit on the epic branch. May have sub-issues if split. |
| Issue `kind:bug` | Something shipped is broken. Treated like a task; a standalone bug gets its own branch and PR. |
| Issue `kind:human` | A question, decision or review for the owner (the human inbox). |
| "Blocked by" relationship | A real dependency. Work is actionable only when every blocker is closed. |
| Closed `completed` | Done. Closed `not planned` | Superseded or dropped — always with a comment saying why or by what. |

## Labels

- **Status** (exactly one on every open epic/task/bug): `status:triage` (proposed, not yet accepted),
  `status:ready`, `status:active` (a branch exists), `status:review` (PR ready for the owner),
  `status:blocked` (comment says on what).
- **Kind:** `kind:milestone`, `kind:epic`, `kind:task`, `kind:bug`, `kind:human`.
- **Owner** (who does it): `owner:implementer`, `owner:writer`, `owner:researcher`,
  `owner:architect` (expensive tier), `owner:human` (only the owner can do it).
- **Area:** `area:core`, `area:manifest`, `area:proxies`, `area:ingress`, `area:packaging`, `area:docs`, `area:harness`.
- **Human inbox:** `human:decision`, `human:input`, `human:review` — always with `kind:human`, `owner:human`.

Anything without `owner:human` is agent work. Agents never pick up an issue that has `owner:human`,
`status:triage` or no status label (an issue the owner filed by hand waits for the planner to triage it).

## Body template (epic, task, bug)

```markdown
## Goal
One or two sentences of user-visible outcome.

## Context
- `crates/blastit-manifest/src/blastfile/parser.rs` — extend `parse_view`, do not fork it
- Spec/ADR: docs/decisions/ADR-0012-blastfile.md §3

## Paths
`crates/blastit-events/src/**`, `crates/blastit-events/tests/**`

## Acceptance
- [ ] <observable behaviour + the exact command that proves it>
- [ ] `make fast-check` green (task) / `make check` green (epic gate)
```

Dependencies are **not** written in the body: use the native relationship (below).

## Commands

Run `gh` from any checkout of the repo; add `-R OffworldNexus/blastit` outside one.

```bash
# What is actionable (open, ready, not the owner's), oldest first, within a milestone
gh issue list --milestone "MB — Modern 12-factor backends (0.2.x)" --label status:ready \
  --json number,title,labels --limit 50 --search "sort:created-asc -label:owner:human"
# Bugs first, anywhere
gh issue list --label kind:bug --label status:ready --json number,title
# A tree: an issue's sub-issues, and what blocks it
gh api repos/OffworldNexus/blastit/issues/103/sub_issues --jq '.[] | "\(.number) \(.state) \(.title)"'
gh api repos/OffworldNexus/blastit/issues/105/dependencies/blocked_by --jq '.[] | "\(.number) \(.state)"'
# Stuck: blocked, or active without activity for 2 days
gh issue list --label status:blocked --json number,title,updatedAt
gh issue list --label status:active --search "updated:<$(date -d '2 days ago' +%F)" --json number,title

# Start / review / block
gh issue edit 104 --remove-label status:ready --add-label status:active
gh issue comment 104 --body "Started on branch \`103-split-large-files\` at $(git rev-parse --short HEAD)."
gh issue edit 104 --remove-label status:active --add-label status:blocked
gh issue comment 104 --body "Blocked: <exact cause>. Unblocks when <condition>."

# Done (task: after its commit is pushed to the epic branch)
gh issue comment 104 --body "Done in <sha>: <≤ 5 lines>. \`make fast-check\` green."
gh issue close 104 --reason completed
# Superseded
gh issue close 99 --reason "not planned" --comment "Superseded by #120: <why>."

# Create a task under an epic (planner)
gh issue create --parent 103 --milestone "MB — Modern 12-factor backends (0.2.x)" \
  --label kind:task,status:ready,area:core,owner:implementer \
  --title "blastit-events: split the json codec from the event model" --body-file - <<'EOF'
...
EOF
# Declare a dependency: #105 is blocked by #104 (needs #104's database id)
gh api -X POST repos/OffworldNexus/blastit/issues/105/dependencies/blocked_by \
  -F issue_id="$(gh api repos/OffworldNexus/blastit/issues/104 --jq .id)"

# Ask the owner (conductor or lead); link it as a blocker of the waiting issue
gh issue create --label kind:human,owner:human,human:decision --assignee @me \
  --title "Q: <short question>" --body "<context, options A/B with a recommendation, what waits on it>"
# The owner's inbox
gh issue list --label kind:human --state open --json number,title,labels,comments
```

## Escalations

There is no spend cap. Calling an expensive agent (`strategist`, `architect`, `expert`) is recorded
as one comment on the issue it is for: `Escalated to <agent>: <reason>.` Keep it rare: gates, core
architecture, or a cheap attempt that failed twice on the same genuine defect.

## Rules

- Only `conductor`, `lead`, `planner` and `strategist` write to GitHub issues. Workers
  (`implementer`, `writer`, `researcher`, reviewers, `architect`, `expert`) report to their parent.
- Comments are short: what changed, the commit, the check that proves it. No pasted diffs or logs.
- Out-of-scope discoveries become a **new issue** with `status:triage` (never silently fixed, never lost).
- An owner answer is a comment on the `kind:human` issue. Conductor applies it, comments
  `Applied in #<n>.`, and closes it.
- Never put secrets, customer data or external client/private project names in issues.
