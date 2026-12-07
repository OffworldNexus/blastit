#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=no; [ "$FMT" = pretty ] && BR=yes
"$B/tools/reset.sh" vanilla plain >/dev/null
# class 2: vite.config.js throws at top level
cat > "$B/vanilla/vite.config.js" <<'JS'
throw new Error('boom at vite.config top level')
export default {}
JS
"$B/tools/case.sh" vanilla v-c2-viteconfig-throw "$FMT" / "$BR"
