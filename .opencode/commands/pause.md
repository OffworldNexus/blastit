---
description: Pause the autonomous Blastit loop (autopilot off) after the current step
agent: conductor
---

The owner asks to pause.

1. Run `echo off > .opencode/state/AUTOPILOT`.
2. Let running subagents finish, without starting new work.
3. Reply with a 5-line status summary (epics in flight, their PRs, what waits on the owner), then end your turn.
