#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 6: an outbound fetch from a load to a closed local port 8999 (not on fetch's bad-port list) (no egress grant)
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
export async function load() { const r = await fetch('http://127.0.0.1:8999/'); return { status: r.status }; }
TS
"$B/tools/case.sh" sveltekit k-c6-egress "$FMT" / "$BR"
