#!/usr/bin/env bash
# usage: case.sh <scaffold> <case> <pretty|json> [path=/] [browser=yes|no]
# Assumes the case's edits are already applied. Starts ONE blastit dev (own pgid),
# waits for the port, makes one curl request (status+headers+body head), optionally
# drives headless Chrome, records the process tree before/after, stops the group.
set -u
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
PORT=${PORT:-8190}
sc=$1; case=$2; fmt=$3; path=${4:-/}; browser=${5:-yes}
dir=$B/$sc
tag="$sc-$case"          # pid file tag; log is captures/terminal-$tag-$fmt.txt
url="http://127.0.0.1:$PORT$path"
"$B/tools/start.sh" "$dir" "$tag" "$fmt" "$PORT" >/dev/null
i=0
for i in $(seq 1 300); do
  # TCP connect only: a real GET here would be an extra request in the record
  if (exec 3<>/dev/tcp/127.0.0.1/$PORT) 2>/dev/null; then break; fi
  sleep 0.2
done
echo "## boot-ready after ~$((i*200))ms (port answers)"
cap=$B/captures/curl-$tag-$fmt.txt
{
  echo "# curl -i $url (first request, as the developer sees it)"
  curl -s -i --max-time 150 -w '\n[curl-status=%{http_code} time=%{time_total}s]\n' "$url" | head -c 1600
  echo
} > "$cap"
sed -n '1,12p' "$cap" | cut -c1-300
for k in $(seq 1 ${EXTRA_CURLS:-0}); do curl -s -o /dev/null -w "[extra curl $k] status=%{http_code} time=%{time_total}s\n" --max-time 150 "$url"; done
"$B/tools/tree.sh" "$tag" boot-after-first-curl | cut -c1-200
if [ "$browser" = yes ]; then
  timeout 150 node "$B/tools/cdp-run.mjs" --url "$url" --name "$sc-$case" --ready-ms 5000 > "$B/captures/cdp-$tag-$fmt.out" 2>&1
  node -e '
    const fs=require("fs"); const j=JSON.parse(fs.readFileSync(process.argv[1],"utf8"));
    for (const s of j.snapshots) {
      console.log("[browser "+s.label+"] title="+JSON.stringify(s.title)+" overlay="+s.overlayPresent);
      console.log("  docHTTP="+JSON.stringify((s.docResponses||[]).slice(0,3)));
      console.log("  body="+JSON.stringify((s.bodyText||"").slice(0,300)));
      if (s.overlayText) console.log("  overlay="+JSON.stringify(s.overlayText.slice(0,500)));
      console.log("  console.error/warn="+(s.consoleErrors||[]).length+" exceptions="+(s.exceptions||[]).length+" shot="+s.screenshot);
      for (const e of (s.consoleErrors||[]).slice(0,4)) console.log("    console."+e.type+": "+e.text.slice(0,300).replace(/\n/g," | "));
      for (const e of (s.exceptions||[]).slice(0,3)) console.log("    exception: "+String(e.desc||e.text).slice(0,300).replace(/\n/g," | "));
    }
  ' "$B/captures/browser-$sc-$case.json" 2>&1 || { echo "cdp parse failed"; head -20 "$B/captures/cdp-$tag-$fmt.out"; }
fi
"$B/tools/tree.sh" "$tag" before-stop | cut -c1-200
"$B/tools/stop.sh" "$tag"
term=$B/captures/terminal-$tag-$fmt.txt
echo "## terminal ($(wc -l < "$term") lines) $term"
sed 's/\x1b\[[0-9;]*m//g' "$term" | head -c 6000
