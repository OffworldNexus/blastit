#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=no; [ "$FMT" = pretty ] && BR=yes
"$B/tools/reset.sh" vanilla plain >/dev/null
# class 4: a timer throws outside any request, scheduled from the Vite config
cat > "$B/vanilla/vite.config.js" <<'JS'
export default {
  plugins: [{ name: "timer-throw", configureServer() { setTimeout(() => { throw new Error("boom from a timer, no request") }, 1500) } }],
}
JS
"$B/tools/case.sh" vanilla v-c4-timer-throw "$FMT" / "$BR"
