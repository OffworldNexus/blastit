# one save: visible text change in +page.svelte (a Svelte module Vite loaded: expect HMR, same process)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
printf "<h1>Edited heading</h1>\n" > "$B/sveltekit/src/routes/+page.svelte"
