#!/usr/bin/env bash
# usage: reset.sh <scaffold> <plain|vite>
# Restores the scaffold's source paths from pristine/<scaffold> (node_modules kept) and writes the Blastfile.
#   plain = `view site "/*" {` + `}`            (the vanilla/no-entrypoint form)
#   vite  = `entrypoint vite` + the same view    (the docs' SvelteKit/React Router form)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
sc=$1; variant=${2:-plain}
case "$sc" in
  vanilla) paths="index.html package.json public src" ;;
  sveltekit) paths="package.json tsconfig.json vite.config.ts src static" ;;
  rr) paths="package.json tsconfig.json vite.config.ts react-router.config.ts app public" ;;
  *) echo "unknown scaffold $sc"; exit 2 ;;
esac
for p in $paths; do
  rm -rf "$B/$sc/$p"
  cp -a "$B/pristine/$sc/$p" "$B/$sc/"
done
if [ "$sc" = vanilla ]; then rm -f "$B/vanilla/vite.config.js" "$B/vanilla/vite.config.ts"; fi
if [ "$variant" = vite ]; then
  printf 'entrypoint vite\n\nview site "/*" {\n}\n' > "$B/$sc/Blastfile"
else
  printf 'view site "/*" {\n}\n' > "$B/$sc/Blastfile"
fi
echo "reset $sc ($variant)"
