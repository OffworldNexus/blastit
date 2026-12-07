#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 1: console.error() in a load, page still renders
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
export function load() {
	console.error('handled error, logged by the app');
	return { ok: true };
}
TS
"$B/tools/case.sh" sveltekit k-c1-console-error "$FMT" / "$BR"
