---
name: Git workflow
description: Blastit git conventions. One branch, one worktree and one reviewable PR per epic (or standalone task/bug), named after its issue; the owner's checkout stays untouched on develop; only release/<version> PRs change the version; commit format; what agents may never do.
---

# Git workflow

```mermaid
flowchart LR
  E["epic #103 (status:ready)"] -->|lead| W["git worktree .worktrees/103-split-large-files<br/>branch 103-split-large-files from origin/develop"]
  W -->|one commit per task| P["draft PR: Closes #103"]
  P -->|epic gate: make check| R["PR ready for review<br/>#103 status:review"]
  R -->|owner merges| D[develop]
  D -->|milestone / sub-release done| V["release/0.2.2 PR: version + dated CHANGELOG"]
  V -->|owner merges| PUB["publish-pypi.yml: tag, PyPI, GitHub Release, packages"]
```

## Places

- **The owner's checkout** (`/home/remy/offworld-nexus/blastit`) stays on `develop` and belongs to
  the owner. Agents never commit, switch branches or leave files there.
- **One worktree per branch**, at `.worktrees/<branch>` inside the owner's checkout (gitignored).
  `lead` creates it when an epic starts and removes it after the PR is merged:

  ```bash
  git fetch origin --prune
  git worktree add -b 103-split-large-files .worktrees/103-split-large-files origin/develop
  # ... after the owner merged the PR:
  git worktree remove .worktrees/103-split-large-files && git branch -D 103-split-large-files
  ```

## Branches and PRs

- **Branch name:** `<issue number>-<short slug>` of the epic (or of a standalone task/bug), e.g.
  `103-split-large-files`, `109-php86-sury-pins`. Never `release/...` for feature work.
- **One PR per epic**, base `develop`, title = the epic's title, body starts with `Closes #<epic>`
  and lists the task issues it delivers. Open it as a **draft** after the first task's commit is
  pushed, so the owner can follow along; mark it ready (`gh pr ready`) only after the epic gate.
  A PR should be reviewable in one sitting: if an epic grows past ~1 500 changed lines of
  non-generated code, the planner splits it into two epics.
- **Feature PRs never change** `[workspace.package] version` in `Cargo.toml` and never date a
  `CHANGELOG.md` heading. They add their user-visible lines under `## Unreleased` at the top of
  `CHANGELOG.md`.
- **Release PRs** are the only PRs on `release/<version>` branches (the publish workflow requires
  that name). They contain only the version bump (`Cargo.toml`, `Cargo.lock`,
  `e2e/php-sapi/seccomp-exec/Cargo.lock`) and the dated
  `CHANGELOG.md` heading that renames `## Unreleased`. Merging one publishes the release.
- Agents **never** push to `develop`, force-push, delete remote branches, push tags, run `git tag`,
  or run `gh pr merge` directly (all denied in `.opencode/opencode.jsonc`).
- **Merging:** the `conductor` merges feature PRs with `.opencode/bin/merge-pr <n>` as soon as CI is
  green; the script refuses drafts, red or pending checks, conflicts, a "changes requested" review
  and `release/*` heads. Release PRs publish to PyPI and the package repositories: the owner merges
  them. PRs never wait for a human review to merge; the owner reviews `develop` and can revert.
- **Never rewrite history:** no `git reset --hard`, `git rebase`, `git commit --amend`,
  `git checkout --`, `git clean`, `git stash`. If `develop` moved, `git merge origin/develop` into
  the branch.

## Commits

- **Who commits and pushes:** `lead` (its epic branch), `architect`/`strategist` (their design
  branch), `conductor` (release PRs, or a push a lead was denied). Workers never run `git add`,
  `git commit`, `git push` or PR mutations (denied in their agent files).
- **How:** message written to a file, `git -C <worktree> commit -F <file>`; push as its own call
  (`git -C <worktree> push -u origin <branch>`, never a bare `git push`, which is denied because it
  targets whatever branch is checked out).
- **What to stage:** explicit paths from the task's `## Paths` (plus `docs/knowledge/LESSONS.md` or
  `docs/research/INDEX.md` if updated). Check `git status --short` first; never `git add -A`.
- **Gates:** per task `make fast-check` (plus `make docs-check` when `docs/` or `README.md`
  changed) and `uv run --no-project tools/guard.py`; per epic **one** full `make check`.
- **Message format:**

  ```text
  blastit-events: split the json codec from the event model (#104)

  <2-4 lines: what changed and why it matters for DX / security>

  Reviewed-by: review-arch, review-ux
  ```

- **Index lock:** if `.git/index.lock` exists because another process is mid-operation, wait 5
  seconds and retry (up to 5 times). Never delete it while a `git` process runs.
