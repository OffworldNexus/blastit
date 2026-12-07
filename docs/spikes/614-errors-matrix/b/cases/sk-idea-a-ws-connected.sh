#!/usr/bin/env bash
# idea (a), WS channel: page loaded fine (HMR socket open); a save breaks the load; the page itself re-requests "/" (poke)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/cases/sk-idea-a-setup.sh" ws ok
POKE=/ "$B/tools/recover.sh" sveltekit ia-ws-connected / "$B/cases/steps/sk-break-load.sh" "$B/cases/steps/sk-fix-load.sh"
