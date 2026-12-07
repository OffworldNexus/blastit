#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 5: ten saves within a second to a page component
"$B/tools/recover.sh" sveltekit k-c5-rapid-saves / "$B/cases/steps/sk-rapid-page.sh"
