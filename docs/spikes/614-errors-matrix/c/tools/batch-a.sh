#!/usr/bin/env bash
# batch-a.sh BINDIR : every Python / PHP / Node case on one binary (bin = after, bin-before = before).
set -u
P=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/proto-b
BIN=$1; PFX=${BIN}
GO=$P/tools/go.sh
port=${PORT0:-21100}
run() { # run TAG TPL PATH [METHOD]
  local tag=$1 tpl=$2 path=$3 method=${4:-GET}
  "$GO" "$BIN" "$tpl" "$PFX-$tag" "$port" "$path" "$method" pretty >/dev/null 2>&1
  port=$((port + 1))
  echo "== $PFX-$tag: $(head -n1 "$P/captures/curl-$PFX-$tag.txt" | tr -d '\r') | $(grep -i '^content-type' "$P/captures/curl-$PFX-$tag.txt" | tr -d '\r')"
}
run py-raw-sync        "$P/apps/py-raw"              /sync-raise
run py-raw-logged      "$P/apps/py-raw"              /logged
run py-raw-exit1       "$P/apps/py-raw"              /exit1
run py-raw-segv        "$P/apps/py-raw"              /segv
run py-raw-hang        "$P/apps/py-raw"              /hang
APP_DEBUG= run py-flask-sync "$P/apps/py-flask"      /sync-raise
export APP_DEBUG=1; run py-flask-sync-debug "$P/apps/py-flask" /sync-raise; unset APP_DEBUG
export DJ_DEBUG=0; run py-dj0-sync-customh500 "$P/apps/py-django" /sync-raise
run py-dj0-sync-defaulth500 "$P/apps/py-django-nohandler" /sync-raise
export DJ_DEBUG=1; run py-dj1-sync "$P/apps/py-django" /sync-raise; unset DJ_DEBUG
run php-sync-throw     "$P/apps/php"                 /sync-throw
run php-exit1          "$P/apps/php"                 /exit1
run node-sync-throw    "$P/apps/node"                /sync-throw
run node-reject        "$P/apps/node"                /reject
run node-hang          "$P/apps/node"                /hang
run node-segv          "$P/apps/node"                /segv
echo "batch-a done ($BIN) next port $port"
