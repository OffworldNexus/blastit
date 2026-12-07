#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" vanilla plain >/dev/null
# class 3: CSS imports a missing stylesheet
{ echo "@import \"./nope.css\";"; cat "$B/pristine/vanilla/src/style.css"; } > "$B/vanilla/src/style.css"
"$B/tools/case.sh" vanilla v-c3-css-missing "$FMT" / "$BR"
