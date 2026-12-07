#!/usr/bin/env bash
# class 5: blastit dev --no-reload (the watcher is off); one save to a module
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/tools/reset.sh" vanilla plain >/dev/null
BLASTIT_ARGS=--no-reload "$B/tools/recover.sh" vanilla v-c5-no-reload / "$B/cases/steps/vanilla-edit-main-text.sh"
