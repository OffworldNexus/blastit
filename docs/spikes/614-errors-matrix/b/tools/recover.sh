#!/usr/bin/env bash
# usage: recover.sh <scaffold> <case> <path> <step1.sh> [step2.sh ...]   (pretty format only)
# Starts ONE blastit dev, opens ONE Chrome page, takes snapshot "before", then runs each
# step script in order (each applies one edit = one save) and takes "afterN" in the SAME page.
set -u
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
PORT=${PORT:-8190}
sc=$1; case=$2; path=$3; shift 3
tag="$sc-$case"; name="$sc-$case"
url="http://127.0.0.1:$PORT$path"
sig=$B/signal/$tag; mkdir -p "$sig"; rm -f "$sig"/s*
rm -f "$B/shots/$name-before.png"; for k in $(seq 1 9); do rm -f "$B/shots/$name-after$k.png"; done
files=""; for k in $(seq 1 $(($#))); do files="$files${files:+,}$sig/s$k"; done
"$B/tools/start.sh" "$B/$sc" "$tag" pretty "$PORT" >/dev/null
for i in $(seq 1 300); do if (exec 3<>/dev/tcp/127.0.0.1/$PORT) 2>/dev/null; then break; fi; sleep 0.2; done
node "$B/tools/cdp-run.mjs" --url "$url" --name "$name" --ready-ms 6000 --after-ms 7000 --await-file "$files" --timeout-ms 120000 ${RELOAD:+--reload true} ${POKE:+--poke $POKE} > "$B/captures/cdp-$tag-pretty.out" 2>&1 &
cdp=$!
for i in $(seq 1 400); do [ -f "$B/shots/$name-before.png" ] && break; sleep 0.2; done
if [ -f "$B/shots/$name-before.png" ]; then echo "## before-shot seen"; else echo "## BEFORE-SHOT NOT SEEN (cdp output: $(head -c 300 "$B/captures/cdp-$tag-pretty.out"))"; fi
k=0
for step in "$@"; do
  k=$((k+1))
  bash "$step" || echo "step $step failed"
  touch "$sig/s$k"
  for i in $(seq 1 300); do [ -f "$B/shots/$name-after$k.png" ] && break; sleep 0.2; done
  echo "## step $k applied: $(basename "$step")  after$k-shot=$( [ -f "$B/shots/$name-after$k.png" ] && echo yes || echo NO)"
  sleep 2
done
wait $cdp
node -e '
  const fs=require("fs"); const j=JSON.parse(fs.readFileSync(process.argv[1],"utf8"));
  for (const s of j.snapshots) {
    console.log("[browser "+s.label+"] title="+JSON.stringify(s.title)+" overlay="+s.overlayPresent);
    console.log("  docHTTP="+JSON.stringify((s.docResponses||[]).slice(-2)));
    console.log("  body="+JSON.stringify((s.bodyText||"").slice(0,300)));
    if (s.overlayText) console.log("  overlay="+JSON.stringify(s.overlayText.slice(0,600)));
    console.log("  console.error/warn="+(s.consoleErrors||[]).length+" exceptions="+(s.exceptions||[]).length+" shot="+s.screenshot);
    for (const e of (s.consoleErrors||[]).filter(e=>!/favicon|Failed to load resource/.test(e.text)).slice(0,4)) console.log("    console."+e.type+": "+e.text.slice(0,300).replace(/\n/g," | "));
    for (const e of (s.exceptions||[]).slice(0,3)) console.log("    exception: "+String(e.desc||e.text).slice(0,300).replace(/\n/g," | "));
  }' "$B/captures/browser-$name.json" 2>&1 || { echo "cdp parse failed"; head -20 "$B/captures/cdp-$tag-pretty.out"; }
"$B/tools/tree.sh" "$tag" before-stop | cut -c1-200
"$B/tools/stop.sh" "$tag"
term=$B/captures/terminal-$tag-pretty.txt
echo "## terminal ($(wc -l < "$term") lines) $term"
sed 's/\x1b\[[0-9;]*m//g' "$term" | tail -n +5 | head -c 7000
