#!/usr/bin/env bash
# one save: a comment appended to rr/vite.config.ts (the view restarts on the same URL)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
echo "// save $(date +%s%N)" >> "$B/rr/vite.config.ts"
