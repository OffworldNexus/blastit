---
description: Compact this session now (summary of older turns, recent ~15k tokens kept)
subagent: false
---

!`sid="${OPENCODE_SESSION_ID:-$(opencode api session.list --param limit=50 2>/dev/null | jq -r --arg d "$PWD" '[.data[] | select(.parentID == null and .location.directory == $d)] | sort_by(.time.updated) | last | .id // empty')}"; if [ -z "$sid" ]; then echo "compact: could not determine the current session id"; else opencode api post "/api/session/$sid/compact" --data '{}' >/dev/null 2>&1 && echo "compact: requested for $sid; it runs at the next safe point" || echo "compact: request for $sid failed"; fi`

Reply with one short line acknowledging the compaction request above, then stop. Do not start any other work.
