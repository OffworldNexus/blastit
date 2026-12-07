#!/usr/bin/env bash
# idea (a), environments.client.hot channel: same as the WS connected case, relayed through server.environments.client.hot.send
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/cases/sk-idea-a-setup.sh" hot ok
POKE=/ "$B/tools/recover.sh" sveltekit ia-hot-connected / "$B/cases/steps/sk-break-load.sh" "$B/cases/steps/sk-fix-load.sh"
