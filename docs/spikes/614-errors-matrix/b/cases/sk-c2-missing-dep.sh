#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 2: a server load imports a package that is not installed
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
import 'nope-pkg';
export function load() { return {}; }
TS
"$B/tools/case.sh" sveltekit k-c2-missing-dep "$FMT" / "$BR"
