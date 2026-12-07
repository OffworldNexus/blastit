#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 2: a server-only module has a syntax error, present at first boot (first request loads it)
mkdir -p "$B/sveltekit/src/lib/server"
cat > "$B/sveltekit/src/lib/server/bad.ts" <<'TS'
export const value = ;
TS
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
import { value } from '#lib/server/bad';
export function load() { return { value }; }
TS
"$B/tools/case.sh" sveltekit k-c2-server-syntax-first "$FMT" / "$BR"
