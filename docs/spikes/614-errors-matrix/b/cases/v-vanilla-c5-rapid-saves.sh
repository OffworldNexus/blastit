#!/usr/bin/env bash
# class 5: ten saves in about a second, browser open
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/tools/reset.sh" vanilla plain >/dev/null
"$B/tools/recover.sh" vanilla v-c5-rapid-saves / "$B/cases/steps/vanilla-rapid-main.sh"
