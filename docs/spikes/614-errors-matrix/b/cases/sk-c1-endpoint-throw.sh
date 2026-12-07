#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 1: a +server.ts GET throws
mkdir -p "$B/sveltekit/src/routes/api/boom"
cat > "$B/sveltekit/src/routes/api/boom/+server.ts" <<'TS'
export function GET() {
	throw new Error('boom in +server.ts GET');
}
TS
"$B/tools/case.sh" sveltekit k-c1-endpoint-throw "$FMT" /api/boom no
