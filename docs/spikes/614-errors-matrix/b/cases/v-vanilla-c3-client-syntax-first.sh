#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" vanilla plain >/dev/null
# class 3: client module with a syntax error, present at first boot (overlay expected)
{ echo "const broken = ;"; cat "$B/pristine/vanilla/src/main.js"; } > "$B/vanilla/src/main.js"
"$B/tools/case.sh" vanilla v-c3-client-syntax-first "$FMT" / "$BR"
