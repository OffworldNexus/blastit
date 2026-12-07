#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 5: a vite.config.ts save (the view restarts on the same URL), browser open, one save per step
"$B/tools/recover.sh" sveltekit k-c5-config-restart / "$B/cases/steps/sk-config-touch.sh" "$B/cases/steps/sk-config-touch.sh"
