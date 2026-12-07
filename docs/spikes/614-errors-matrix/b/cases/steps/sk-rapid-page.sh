# ten saves to +page.svelte within about a second
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
for n in $(seq 1 10); do printf "<h1>save %s</h1>\n" "$n" > "$B/sveltekit/src/routes/+page.svelte"; done
