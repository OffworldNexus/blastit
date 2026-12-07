#!/usr/bin/env bash
# batch-b.sh BINDIR : the framework cases (SvelteKit load throw, React Router loader throw, Vite plain-server 500).
set -u
P=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/proto-b
BIN=$1; PFX=${BIN}; GO=$P/tools/go.sh; port=${PORT0:-21300}
run() { local tag=$1 tpl=$2 path=$3
  "$GO" "$BIN" "$tpl" "$PFX-$tag" "$port" "$path" GET pretty >/dev/null 2>&1; port=$((port + 1))
  echo "== $PFX-$tag: $(head -n1 "$P/captures/curl-$PFX-$tag.txt" | tr -d '\r') | $(grep -i '^content-type' "$P/captures/curl-$PFX-$tag.txt" | tr -d '\r')"
}
run sk-load "$P/tpl/sk-load" /
run rr-loader "$P/tpl/rr-loader" /
run vite-plain "$P/tpl/vite-plain" /boom
echo "batch-b done ($BIN)"
