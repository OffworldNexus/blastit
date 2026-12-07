#!/usr/bin/env bash
# one save: +page.server.ts load works again (idea a)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
printf '%s\n' "export function load() { return { value: 'ok' }; }" > "$B/sveltekit/src/routes/+page.server.ts"
