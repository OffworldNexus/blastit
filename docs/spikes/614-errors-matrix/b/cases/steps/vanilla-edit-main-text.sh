#!/usr/bin/env bash
# one save: change visible text in src/main.js (a module Vite loaded: expect HMR, same process)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
sed 's/Get started/Get started EDITED/' "$B/pristine/vanilla/src/main.js" > "$B/vanilla/src/main.js"
