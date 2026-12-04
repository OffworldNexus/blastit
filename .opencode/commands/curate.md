---
description: Run the curator now (dead code, factorisation, tech-debt hunt) instead of waiting for the conductor's trigger
agent: conductor
---

Run a curator pass now. Extra instructions from the owner (may be empty): $ARGUMENTS

1. If a `curator-*` PR is already open (`gh pr list --search "head:curator-" --state open`), say so and stop.
2. Spawn `curator` with that brief: the date, and the owner's extra instructions verbatim.
3. Write today's date to `.opencode/state/curator-last` and resume your Main loop; the curator's report wakes you.
