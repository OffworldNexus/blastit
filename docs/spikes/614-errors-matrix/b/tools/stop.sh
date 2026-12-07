#!/usr/bin/env bash
# usage: stop.sh <tag>   kills ONLY the process group recorded for <tag> (never by name).
set -u
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
tag=$1
pid=$(cat "$B/pids/$tag.pid")
echo "stopping tag=$tag pgid=$pid"
kill -TERM -- "-$pid" 2>/dev/null || echo "group $pid already gone"
for i in $(seq 1 50); do
  if ! kill -0 -- "-$pid" 2>/dev/null; then echo "stopped cleanly after ${i}x100ms"; exit 0; fi
  sleep 0.1
done
kill -KILL -- "-$pid" 2>/dev/null && echo "force-killed group $pid"
exit 0
