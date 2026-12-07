#!/usr/bin/env bash
# one save: prepend a syntax error to src/main.js (a client module the page imports)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
{ echo 'const broken = ;'; cat "$B/pristine/vanilla/src/main.js"; } > "$B/vanilla/src/main.js"
