#!/usr/bin/env bash
# ten saves to src/main.js within about a second (a harmless stand-in for "save while Vite is transforming")
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
for n in $(seq 1 10); do { cat "$B/pristine/vanilla/src/main.js"; echo "// rapid save $n"; } > "$B/vanilla/src/main.js"; done
