#!/usr/bin/env bash
# go.sh BINDIR TEMPLATE TAG PORT PATH [METHOD] [FMT]
# Boots `blastit dev` (BINDIR = bin | bin-before) on a fresh copy of TEMPLATE, makes one
# curl request, then (GET only) one headless-Chrome screenshot and one DOM dump, and stops
# the whole session by PID. Captures go to proto-b/captures, screenshots to proto-b/shots.
set -u
SC=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad
P=$SC/proto-b
BINDIR=$1; TPL=$2; TAG=$3; PORT=$4; URLPATH=$5; METHOD=${6:-GET}; FMT=${7:-pretty}
APP=$P/work/$TAG
rm -rf "$APP"; mkdir -p "$APP"; cp -a "$TPL"/. "$APP"/
LOG=$P/captures/term-$TAG.txt
: > "$LOG"
export BLASTIT_PYTHON=$SC/matrix-a/python/venv/bin/python
ENVS=(NO_COLOR=1)
[ "$FMT" = json ] && ENVS+=(BLASTIT_LOG_FORMAT=json)
(cd "$APP" && exec env "${ENVS[@]}" setsid "$P/$BINDIR/blastit" dev --port "$PORT") </dev/null >>"$LOG" 2>&1 &
PID=$!
echo "$PID" > "$P/pids/$TAG.pid"
for i in $(seq 1 300); do (exec 3<>/dev/tcp/127.0.0.1/$PORT) 2>/dev/null && break; sleep 0.2; done
URL="http://127.0.0.1:$PORT$URLPATH"
curl -s -i -X "$METHOD" --max-time 150 -w '\n[curl status=%{http_code} ct=%{content_type} t=%{time_total}s]\n' "$URL" > "$P/captures/curl-$TAG.txt"
if [ "$METHOD" = GET ]; then
  timeout ${CT:-90} /usr/bin/google-chrome --headless=new --no-sandbox --disable-gpu --user-data-dir="$P/chrome/$TAG" --window-size=1000,800 --screenshot="$P/shots/$TAG.png" "$URL" >/dev/null 2>&1
  timeout ${CT:-90} /usr/bin/google-chrome --headless=new --no-sandbox --disable-gpu --user-data-dir="$P/chrome/$TAG" --dump-dom "$URL" > "$P/captures/dom-$TAG.html" 2>/dev/null
fi
sleep 1
pids=$(ps -e -o pid=,sid= | awk -v s="$PID" '$2==s{print $1}')
[ -n "$pids" ] && kill -TERM $pids 2>/dev/null
sleep 2
pids=$(ps -e -o pid=,sid= | awk -v s="$PID" '$2==s{print $1}')
[ -n "$pids" ] && kill -KILL $pids 2>/dev/null
wait "$PID" 2>/dev/null
sed 's/\x1b\[[0-9;]*[a-zA-Z]//g' "$LOG" > "$P/captures/term-$TAG.clean.txt"
echo "done tag=$TAG"
head -n 12 "$P/captures/curl-$TAG.txt" | cut -c1-160
