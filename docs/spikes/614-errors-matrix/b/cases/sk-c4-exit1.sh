#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 4: process.exit(1) inside a load; five requests to count the restarts
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
export function load() { process.exit(1); }
TS
EXTRA_CURLS=4 "$B/tools/case.sh" sveltekit k-c4-exit1 "$FMT" / no
