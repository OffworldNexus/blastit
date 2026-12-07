#!/usr/bin/env bash
set -u
P=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/proto-b
BIN=$1; PFX=${BIN}; GO=$P/tools/go.sh; port=${PORT0:-21500}
run() { local tag=$1 tpl=$2 path=$3
  "$GO" "$BIN" "$tpl" "$PFX-$tag" "$port" "$path" GET pretty >/dev/null 2>&1; port=$((port + 1))
  echo "== $PFX-$tag: $(head -n1 "$P/captures/curl-$PFX-$tag.txt" | tr -d '\r') | $(grep -i '^content-type' "$P/captures/curl-$PFX-$tag.txt" | tr -d '\r')"
}
CT=200 run node-hang "$P/apps/node" /hang
run node-after-headers "$P/apps/node" /after-headers
run php-syntax-first "$P/apps/php-syntax" /
echo "batch-c done ($BIN)"
