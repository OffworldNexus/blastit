#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 3: a component script has a syntax error (client and SSR both compile it)
cat > "$B/sveltekit/src/routes/+page.svelte" <<'SV'
<script lang="ts">
	let x = ;
</script>
<h1>Broken</h1>
SV
"$B/tools/case.sh" sveltekit k-c3-client-syntax "$FMT" / "$BR"
