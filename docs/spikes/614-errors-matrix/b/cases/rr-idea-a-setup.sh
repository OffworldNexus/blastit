#!/usr/bin/env bash
# usage (called by the RR idea-a case): writes the relay experiment into the React Router scratch app.
#   $1 = ws | hot    (which Vite channel carries the error)
#   $2 = ok | broken (loader works, or throws at first boot)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
variant=$1; state=$2
"$B/tools/reset.sh" rr vite >/dev/null
if [ "$variant" = hot ]; then
  send='server.environments.client.hot.send({ type: "error", err })'
else
  send='server.ws.send({ type: "error", err })'
fi
sed "s|__SEND__;|$send;|" "$B/cases/ideas/rr-relay.vite.config.ts.tpl" > "$B/rr/vite.config.ts"
cp "$B/cases/ideas/rr-entry.server.tsx.tpl" "$B/rr/app/entry.server.tsx"
cat "$B/cases/ideas/rr-entry-handleerror.tsx.txt" >> "$B/rr/app/entry.server.tsx"
if [ "$state" = broken ]; then
  cp "$B/cases/ideas/rr-home-broken.tsx" "$B/rr/app/routes/home.tsx"
else
  cp "$B/cases/ideas/rr-home-ok.tsx" "$B/rr/app/routes/home.tsx"
fi
