#!/usr/bin/env bash
# class 5: the Blastfile's view is restarted when vite.config.js changes (same URL, same browser page)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/tools/reset.sh" vanilla plain >/dev/null
echo 'export default {}' > "$B/vanilla/vite.config.js"
"$B/tools/recover.sh" vanilla v-c5-config-restart / "$B/cases/steps/vanilla-config-touch.sh" "$B/cases/steps/vanilla-config-touch.sh"
