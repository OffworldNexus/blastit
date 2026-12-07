#!/usr/bin/env bash
# one save: +page.server.ts load now throws (idea a)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
printf '%s\n' "export function load() { throw new Error('boom in +page.server.ts load (relay test)'); }" > "$B/sveltekit/src/routes/+page.server.ts"
