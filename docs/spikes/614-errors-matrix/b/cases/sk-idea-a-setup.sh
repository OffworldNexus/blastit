#!/usr/bin/env bash
# usage (called by the idea-a cases): writes the relay experiment into the sveltekit scratch app.
#   $1 = ws | hot    (which Vite channel carries the error)
#   $2 = ok | broken (+page.server.ts load works, or throws at first boot)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
variant=$1; state=$2
"$B/tools/reset.sh" sveltekit vite >/dev/null
if [ "$variant" = hot ]; then
  send='server.environments.client.hot.send({ type: "error", err })'
else
  send='server.ws.send({ type: "error", err })'
fi
sed "s|__SEND__;|$send;|" "$B/cases/ideas/sk-relay.vite.config.ts.tpl" > "$B/sveltekit/vite.config.ts"
cp "$B/cases/ideas/sk-relay.hooks.server.ts.tpl" "$B/sveltekit/src/hooks.server.ts"
printf '%s\n' '<script lang="ts">' '	let { data } = $props();' '</script>' '<h1>Value: {data.value}</h1>' > "$B/sveltekit/src/routes/+page.svelte"
if [ "$state" = broken ]; then
  printf '%s\n' "export function load() { throw new Error('boom in +page.server.ts load (relay test)'); }" > "$B/sveltekit/src/routes/+page.server.ts"
else
  printf '%s\n' "export function load() { return { value: 'ok' }; }" > "$B/sveltekit/src/routes/+page.server.ts"
fi
