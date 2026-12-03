---
description: Tell the conductor that the owner answered kind:human issues or reviewed PRs (and resume)
agent: conductor
---

The owner has answered questions or reviewed PRs. Extra message (may be empty): $ARGUMENTS

!`gh issue list --label kind:human --state open --json number,title,comments --jq '.[] | "#\(.number) \(.title) (\(.comments | length) comments, last by \(.comments[-1].author.login // "nobody"))"'`

!`gh pr list --state open --json number,title,reviewDecision,isDraft --jq '.[] | "PR #\(.number) \(.title) draft=\(.isDraft) review=\(.reviewDecision)"'`

1. Load skills `dx-first`, `issue-tracker` and `dispatch`.
2. For each answered `kind:human` issue: apply the answer (relabel what it blocked `status:ready`, or dispatch `planner`/`strategist` if it changes the plan), comment `Applied in #<n>.`, close it.
3. For each PR with review comments or `CHANGES_REQUESTED`: spawn its epic's `lead` to address them on the same branch.
4. Turn autopilot on (`echo on > .opencode/state/AUTOPILOT`) and resume your Main loop.
