#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 1: hooks.server.ts handle() throws for every request
cat > "$B/sveltekit/src/hooks.server.ts" <<'TS'
export function handle() {
	throw new Error('boom in hooks.server.ts handle');
}
TS
"$B/tools/case.sh" sveltekit k-c1-hooks-throw "$FMT" / "$BR"
