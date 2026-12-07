#!/usr/bin/env bash
# one save: restore src/main.js from pristine
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
cp "$B/pristine/vanilla/src/main.js" "$B/vanilla/src/main.js"
