#!/usr/bin/env bash
# class 5 control: a module Vite loaded changes; expect HMR in the same process (the happy path for comparison)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/tools/reset.sh" vanilla plain >/dev/null
"$B/tools/recover.sh" vanilla v-c5-edit-module / "$B/cases/steps/vanilla-edit-main-text.sh"
