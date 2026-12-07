#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=no; [ "$FMT" = pretty ] && BR=yes
"$B/tools/reset.sh" vanilla plain >/dev/null
# class 2: vite.config.js has a syntax error (plain Vite path, no entrypoint)
cat > "$B/vanilla/vite.config.js" <<'JS'
export default {
JS
"$B/tools/case.sh" vanilla v-c2-viteconfig-syntax "$FMT" / "$BR"
