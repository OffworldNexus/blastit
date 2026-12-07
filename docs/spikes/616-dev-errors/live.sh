#!/usr/bin/env bash
# #616 prototype run on the REAL binary: blastit dev (JSON events) | errview.py, in tmux, scripted requests,
# pane captured. Usage: live.sh RUNTIME(flask|php|node) MODE(log|panel|ui) OUTDIR [COLS ROWS]
set -u
RT=$1 MODE=$2 OUT=$3 COLS=${4:-110} ROWS=${5:-32}
HERE=$(cd "$(dirname "$0")" && pwd)
SPIKE=/home/remy/offworld-nexus/blastit/.worktrees/614-errors-matrix/docs/spikes/614-errors-matrix
WT=/home/remy/offworld-nexus/blastit/.worktrees/614-errors-matrix
BIN=$HERE/bin
mkdir -p "$BIN" "$OUT"
# the boot looks for the node shim beside its own executable (as matrix-b did)
[ -x "$BIN/blastit" ] || { cp "$WT/target/debug/blastit" "$BIN/blastit"; cp "$WT/target/node-shim/libblastit_node-x86_64-gnu.node" "$BIN/"; }
export BLASTIT_PYTHON=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-a/python/venv/bin/python
APP=$HERE/apps/$RT-$MODE
rm -rf "$APP"; mkdir -p "$HERE/apps"
case $RT in
  flask) cp -r "$SPIKE/a/python/tpl/flask" "$APP" ;;
  php)   cp -r "$SPIKE/a/php/tpl/app" "$APP" ;;
  node)  cp -r "$SPIKE/a/node/tpl/app" "$APP" ;;
esac
chmod -R go-w "$APP"
PORT=$((21000 + RANDOM % 900))
S=e616-$RT-$MODE
tmux kill-session -t "$S" 2>/dev/null
# blastit's own stderr (banner, refusals) goes to a file: the prototype owns the screen
tmux new-session -d -s "$S" -x "$COLS" -y "$ROWS" \
  "cd '$APP' && BLASTIT_LOG_FORMAT=json PYTHONPATH= '$BIN/blastit' dev --port $PORT 2>'$OUT/$RT-$MODE.stderr' | uv run --no-project python '$HERE/errview.py' --mode $MODE --root '$APP' --url http://127.0.0.1:$PORT; sleep 600"
for i in $(seq 1 60); do curl -s -o /dev/null "http://127.0.0.1:$PORT/ok" && break; sleep 0.5; done
hit() { curl -s -o /dev/null -m 10 "http://127.0.0.1:$PORT$1"; sleep 0.6; }
snap() { tmux capture-pane -t "$S" -p >"$OUT/$RT-$MODE-$1.txt"; tmux capture-pane -t "$S" -p -e >"$OUT/$RT-$MODE-$1.ansi"; }
case $RT in
  flask) hit /ok; hit /sync-raise; hit /ok; hit /sync-raise; hit /gen-mid; hit /segv; hit /segv; hit /segv; sleep 1; snap mid; hit /ok ;;
  php)   hit /ok; hit /sync-throw; hit /warn-undef-var; hit /sync-throw; hit /exit1; sleep 1; snap mid; hit /ok ;;
  node)  hit /ok; hit /sync-throw; hit /reject; hit /ok; hit /segv; hit /segv; sleep 1; snap mid; hit /ok ;;
esac
sleep 1; snap end
tmux kill-session -t "$S"
