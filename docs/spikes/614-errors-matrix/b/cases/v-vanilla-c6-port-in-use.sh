#!/usr/bin/env bash
# class 6: the port is already held by another process (a TCP listener this script starts and later kills by PID)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}
"$B/tools/reset.sh" vanilla plain >/dev/null
node -e "require('net').createServer().listen(8191,'127.0.0.1')" &
hold=$!; echo "$hold" > "$B/pids/holder-8191.pid"; sleep 1
"$B/tools/start.sh" "$B/vanilla" v-c6-port-in-use "$FMT" 8191 >/dev/null
sleep 5
echo "[exit state] blastit alive? $(kill -0 "$(cat "$B/pids/v-c6-port-in-use.pid")" 2>/dev/null && echo yes || echo no)"
"$B/tools/stop.sh" v-c6-port-in-use || true
kill "$hold" 2>/dev/null || true
echo "## terminal"; sed 's/\x1b\[[0-9;]*m//g' "$B/captures/terminal-v-c6-port-in-use-$FMT.txt"
