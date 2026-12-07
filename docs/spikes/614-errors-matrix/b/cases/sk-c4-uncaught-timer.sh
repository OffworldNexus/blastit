#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 4: a timer scheduled at module top level (outside any request) throws after 1.5 s
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
setTimeout(() => { throw new Error('boom from a timer outside any request'); }, 1500);
export function load() { return {}; }
TS
EXTRA_CURLS=1 "$B/tools/case.sh" sveltekit k-c4-uncaught-timer "$FMT" / "$BR"
