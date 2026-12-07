#!/usr/bin/env bash
# idea (a) on React Router, WS channel: error present at the FIRST load (no socket yet)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/cases/rr-idea-a-setup.sh" ws broken
"$B/tools/case.sh" rr ia-ws-first pretty / yes
