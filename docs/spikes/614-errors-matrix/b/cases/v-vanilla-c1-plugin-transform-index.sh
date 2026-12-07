#!/usr/bin/env bash
# class 1 (request time, plain Vite middleware path, no SSR in vanilla):
# a Vite plugin throws inside transformIndexHtml, so the page served for "/" fails.
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" vanilla plain >/dev/null
cat > "$B/vanilla/vite.config.js" <<'JS'
export default {
  plugins: [{
    name: 'boom-index-html',
    transformIndexHtml() { throw new Error('boom from plugin transformIndexHtml') },
  }],
}
JS
"$B/tools/case.sh" vanilla v-c1-plugin-index "$FMT" / "$BR"
