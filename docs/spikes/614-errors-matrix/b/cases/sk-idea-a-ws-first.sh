#!/usr/bin/env bash
# idea (a), WS channel: the error is present at the FIRST load, before any HMR socket exists
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/cases/sk-idea-a-setup.sh" ws broken
"$B/tools/case.sh" sveltekit ia-ws-first "$FMT" / "$BR"
