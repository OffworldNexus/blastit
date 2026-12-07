#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 3: a TypeScript type error in a server module (Vite transpiles TS and does not type-check)
mkdir -p "$B/sveltekit/src/lib"
printf "export const n: number = 'not a number';\n" > "$B/sveltekit/src/lib/types-bad.ts"
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
import { n } from '#lib/types-bad';
export function load() { return { n }; }
TS
"$B/tools/case.sh" sveltekit k-c3-ts-type-error "$FMT" / "$BR"
