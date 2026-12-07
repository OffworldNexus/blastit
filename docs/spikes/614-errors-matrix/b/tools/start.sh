#!/usr/bin/env bash
# usage: start.sh <project-dir> <tag> <pretty|json> [port]
# Starts ONE blastit dev in its own session (pgid == pid), records it in pids/<tag>.pid.
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
dir=$1; tag=$2; fmt=$3; port=${4:-8190}
mkdir -p "$B/pids" "$B/captures"
log="$B/captures/terminal-$tag-$fmt.txt"
: > "$log"
cd "$dir"
if [ "$fmt" = json ]; then export BLASTIT_LOG_FORMAT=json; else unset BLASTIT_LOG_FORMAT || true; fi
export NO_COLOR=1
extra=${BLASTIT_ARGS:-}
# shellcheck disable=SC2086
setsid "$B/bin/blastit" dev --port "$port" $extra < /dev/null >> "$log" 2>&1 &
pid=$!
echo "$pid" > "$B/pids/$tag.pid"
echo "started tag=$tag pid=$pid pgid=$pid port=$port log=$log"
