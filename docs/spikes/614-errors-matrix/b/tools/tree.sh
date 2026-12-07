#!/usr/bin/env bash
# usage: tree.sh <tag> <label>   prints ps of every descendant of the blastit pid recorded for <tag>
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
tag=$1; label=${2:-}
root=$(cat "$B/pids/$tag.pid" 2>/dev/null || echo 0)
echo "## process tree [$label] tag=$tag root=$root at $(date +%H:%M:%S)"
ps -eo pid=,ppid=,pgid=,stat=,etime=,args= | awk -v root="$root" '
  { pid=$1; pp[pid]=$2; line[pid]=$0; cmd[pid]=$0 }
  END {
    for (p in line) {
      q=p; ok=0; n=0
      while (q in pp && n<200) { if (q==root) {ok=1; break}; q=pp[q]; n++ }
      if (q==root) ok=1
      if (ok) print substr(line[p],1,220)
    }
  }' | sort -n
