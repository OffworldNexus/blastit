#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
mkdir -p "$B/sveltekit/src/lib/server"
printf "export const value = 'ok';\n" > "$B/sveltekit/src/lib/server/ok.ts"
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
import { value } from '#lib/server/ok';
export function load() { return { value }; }
TS
cat > "$B/sveltekit/src/routes/+page.svelte" <<'SV'
<script lang="ts">
	let { data } = $props();
</script>
<h1>Value: {data.value}</h1>
SV
# class 2: a server module is broken by one save while the view serves; then fixed by a second save (browser reloads after each save)
RELOAD=1 "$B/tools/recover.sh" sveltekit k-c2-server-broken-save / "$B/cases/steps/sk-break-ok.sh" "$B/cases/steps/sk-fix-ok.sh"
