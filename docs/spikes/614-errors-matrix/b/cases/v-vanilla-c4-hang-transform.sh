#!/usr/bin/env bash
# class 4: a plugin's transformIndexHtml never resolves; how long does the request hang and what does the client get
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}
"$B/tools/reset.sh" vanilla plain >/dev/null
cat > "$B/vanilla/vite.config.js" <<'JS'
export default {
  plugins: [{ name: "hang-index", transformIndexHtml() { return new Promise(() => {}) } }],
}
JS
"$B/tools/case.sh" vanilla v-c4-hang-transform "$FMT" / no
