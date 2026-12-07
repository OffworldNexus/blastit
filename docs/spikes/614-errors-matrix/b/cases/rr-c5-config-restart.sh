#!/usr/bin/env bash
# class 5: a vite.config.ts save (the view restarts on the same URL), browser open, one save per step
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/tools/reset.sh" rr vite >/dev/null
"$B/tools/recover.sh" rr c5-config-restart / "$B/cases/steps/rr-config-touch.sh" "$B/cases/steps/rr-config-touch.sh"
