#!/usr/bin/env bash
# Blastfile-level (class 6) cases shared by every runtime: they fail before any view is spawned.
# usage: manifest.sh RUNTIME(python|php) CASE...
. /tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-a/lib.sh
RT=$1; shift
TPL=$S/$RT/tpl
if [[ $RT == python ]]; then TPL=$S/python/tpl/raw; fi
if [[ $RT == php ]]; then TPL=$S/php/tpl/app; fi
CAPDIR=$S/$RT/captures; mkdir -p "$CAPDIR"
APP=$S/$RT/work/manifest
ENTRY_LINE=$(grep -E '^entrypoint' "$TPL/Blastfile")

m_bf_syntax()        { fresh "$TPL" "$APP"; printf 'app "x"\n\n%s\n\nview app GET "/*" {\n' "$ENTRY_LINE" >"$APP/Blastfile"; bootrun_m "$@"; }
m_bf_unknown()       { fresh "$TPL" "$APP"; printf 'app "x"\n\nfrobnicate on\n\n%s\n\nview app GET "/*" {\n}\n' "$ENTRY_LINE" >"$APP/Blastfile"; bootrun_m "$@"; }
m_missing_entry()   { fresh "$TPL" "$APP"; sed -i 's/app:application/nope:application/; s/public\/index.php/public\/nope.php/' "$APP/Blastfile"; bootrun_m "$@"; }
m_port_in_use()     { fresh "$TPL" "$APP"; port_in_use_case "$@"; }

bootrun_m() {
  local cap=$1 port=$2 log=$3 fmt=$4
  boot "$APP" "$port" "$fmt" "$log"
  wait_up "$port"; echo "### wait_up rc=$? (0 ready, 1 blastit exited, 2 timeout)" >>"$cap"
  hit "$port" "$cap" GET /ok
  snap "$cap" "end"
  stop "$cap"
}

port_in_use_case() {
  local cap=$1 port=$2 log=$3 fmt=$4
  node -e "require('net').createServer().listen($port,'127.0.0.1');setInterval(()=>{},1e6)" &
  local hpid=$!
  sleep 1
  echo "### busy listener pid=$hpid (started by us) on 127.0.0.1:$port" >>"$cap"
  bootrun_m "$cap" "$port" "$log" "$fmt"
  kill -TERM "$hpid" 2>/dev/null; wait "$hpid" 2>/dev/null
  echo "### busy listener stopped by pid" >>"$cap"
}

source_run() { :; }

run_one() {
  local name=$1
  local fn=m_$name
  run_both "$CAPDIR/cm-$name.txt" "$(echo "$2")"
}

for c in "$@"; do
  case $c in
    bf_syntax)      run_both "$CAPDIR/cm-bf_syntax.txt" m_bf_syntax ;;
    bf_unknown)     run_both "$CAPDIR/cm-bf_unknown.txt" m_bf_unknown ;;
    missing_entry)  run_both "$CAPDIR/cm-missing_entry.txt" m_missing_entry ;;
    port_in_use)    run_both "$CAPDIR/cm-port_in_use.txt" m_port_in_use ;;
  esac
  echo "done $RT $c"
done
