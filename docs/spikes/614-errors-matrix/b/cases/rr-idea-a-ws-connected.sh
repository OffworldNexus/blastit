#!/usr/bin/env bash
# idea (a) on React Router, WS channel: page loaded (socket open); save breaks the loader; the page re-requests "/" (poke); then fix (poke)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/cases/rr-idea-a-setup.sh" ws ok
POKE=/ "$B/tools/recover.sh" rr ia-ws-connected / "$B/cases/steps/rr-break-loader.sh" "$B/cases/steps/rr-fix-loader.sh"
