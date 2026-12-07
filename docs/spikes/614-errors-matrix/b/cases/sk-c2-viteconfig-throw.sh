#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 2: vite.config.ts throws at top level
printf "throw new Error('boom at vite.config.ts top level');\nexport default {};\n" > "$B/sveltekit/vite.config.ts"
"$B/tools/case.sh" sveltekit k-c2-viteconfig-throw "$FMT" / "$BR"
