#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=no; [ "$FMT" = pretty ] && BR=yes
"$B/tools/reset.sh" vanilla plain >/dev/null
# class 6: Blastfile with an unknown directive
printf 'frobnicate on\n\nview site "/*" {\n}\n' > "$B/vanilla/Blastfile"
"$B/tools/case.sh" vanilla v-c6-unknown-directive "$FMT" / no
