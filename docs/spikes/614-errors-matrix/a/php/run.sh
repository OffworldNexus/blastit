#!/usr/bin/env bash
# PHP cases for the #614 matrix. Usage: bash php/run.sh CASE...
. /tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-a/lib.sh
NT=$S/php/tpl/app
CAPDIR=$S/php/captures
mkdir -p "$CAPDIR"
APP=$S/php/work/app
ENTRY=public/index.php

# reqrun CAP PORT LOG FMT PATH...: boot, one request per PATH (each followed by /ok), stop
reqrun() {
  local cap=$1 port=$2 log=$3 fmt=$4; shift 4
  fresh "$NT" "$APP"
  boot "$APP" "$port" "$fmt" "$log"
  wait_up "$port"; echo "### wait_up rc=$? (0 ready, 1 blastit exited, 2 timeout)" >>"$cap"
  mark "$cap" "ready"
  local p
  for p in "$@"; do
    hit "$port" "$cap" GET "$p"
    sleep 1
    snap "$cap" "after GET $p"
    mark "$cap" "after $p"
    hit "$port" "$cap" GET /ok
  done
  snap "$cap" "end"
  stop "$cap"
}

bootrun() {
  local cap=$1 port=$2 log=$3 fmt=$4
  boot "$APP" "$port" "$fmt" "$log"
  wait_up "$port"; echo "### wait_up rc=$? (0 ready, 1 blastit exited, 2 timeout)" >>"$cap"
  hit "$port" "$cap" GET /ok
  snap "$cap" "end"
  stop "$cap"
}

# brokensave: the break inserts after line 1 (<?php); the fix deletes line 2
brokensave() {
  local cap=$1 port=$2 log=$3 fmt=$4 expr=$5
  fresh "$NT" "$APP"
  boot "$APP" "$port" "$fmt" "$log"
  wait_up "$port"; echo "### wait_up rc=$? (0 ready)" >>"$cap"
  hit "$port" "$cap" GET /ok; mark "$cap" "baseline served"
  echo "### SAVE 1 (break): sed -i '$expr' $ENTRY" >>"$cap"
  sed -i "$expr" "$APP/$ENTRY"
  sleep 4; mark "$cap" "after break save"
  hit "$port" "$cap" GET /ok; snap "$cap" "after broken save"
  echo "### SAVE 2 (fix): sed -i '2d' $ENTRY" >>"$cap"
  sed -i '2d' "$APP/$ENTRY"
  sleep 4; mark "$cap" "after fix save"
  hit "$port" "$cap" GET /ok; snap "$cap" "after fix save"
  stop "$cap"
}

# ---------------- class 1: request-time ----------------
c1_sync_throw()      { reqrun "$1" "$2" "$3" "$4" /sync-throw; }
c1_undef_fn()        { reqrun "$1" "$2" "$3" "$4" /undef-fn; }
c1_warn_undef_var()  { reqrun "$1" "$2" "$3" "$4" /warn-undef-var; }
c1_notice_undef_key(){ reqrun "$1" "$2" "$3" "$4" /notice-undef-key; }
c1_deprecated()      { reqrun "$1" "$2" "$3" "$4" /deprecated; }
c1_logged()          { reqrun "$1" "$2" "$3" "$4" /logged; }
c1_caught()          { reqrun "$1" "$2" "$3" "$4" /caught; }
c1_after_headers()   { reqrun "$1" "$2" "$3" "$4" /after-headers; }

# ---------------- class 4: view process failures ----------------
c4_memory()        { reqrun "$1" "$2" "$3" "$4" /memory; }
c4_segv()          { reqrun "$1" "$2" "$3" "$4" /segv; }
c4_segv_loop()     { reqrun "$1" "$2" "$3" "$4" /segv /segv /segv /segv; }
c4_exit1()         { reqrun "$1" "$2" "$3" "$4" /exit1; }
c4_seccomp_spawn() { reqrun "$1" "$2" "$3" "$4" /spawn; }
c4_seccomp_mount() { reqrun "$1" "$2" "$3" "$4" /mount; }
c4_seccomp_net()   { reqrun "$1" "$2" "$3" "$4" /net; }
c4_hang_120() {
  local cap=$1 port=$2 log=$3 fmt=$4
  fresh "$NT" "$APP"
  boot "$APP" "$port" "$fmt" "$log"
  wait_up "$port"; echo "### wait_up rc=$?" >>"$cap"
  echo "### client waits up to 130 s to see the timeout" >>"$cap"
  hit "$port" "$cap" GET /hang --max-time 130
  snap "$cap" "after hang"
  hit "$port" "$cap" GET /ok
  stop "$cap"
}

# ---------------- class 2: boot / parse / import ----------------
c2_syntax_first()   { fresh "$NT" "$APP"; sed -i '1a def (((' "$APP/$ENTRY"; bootrun "$1" "$2" "$3" "$4"; }
c2_missing_first()  { fresh "$NT" "$APP"; sed -i '1a require "nope_missing_file_xyz.php";' "$APP/$ENTRY"; bootrun "$1" "$2" "$3" "$4"; }
c2_toplevel_first() { fresh "$NT" "$APP"; sed -i '1a throw new RuntimeException("top-level boom SECRET-XYZ-123");' "$APP/$ENTRY"; bootrun "$1" "$2" "$3" "$4"; }
c2_broken_syntax()   { brokensave "$1" "$2" "$3" "$4" "1a def ((("; }
c2_broken_missing()  { brokensave "$1" "$2" "$3" "$4" '1a require "nope_missing_file_xyz.php";'; }
c2_broken_toplevel() { brokensave "$1" "$2" "$3" "$4" '1a throw new RuntimeException("top-level boom SECRET-XYZ-123");'; }

# ---------------- class 5: reload / watcher ----------------
c5_save_inflight() {
  local cap=$1 port=$2 log=$3 fmt=$4
  fresh "$NT" "$APP"
  boot "$APP" "$port" "$fmt" "$log"
  wait_up "$port"; echo "### wait_up rc=$?" >>"$cap"
  echo "### START in-flight GET /slow (4 s); SAVE $ENTRY at t=1 s (appends a comment)" >>"$cap"
  curl -si --max-time 20 "http://127.0.0.1:$port/slow" >"$S/tmp/slow.out" 2>&1 &
  local cpid=$!
  sleep 1; mark "$cap" "save during in-flight"
  echo "// save during in-flight request" >>"$APP/$ENTRY"
  wait "$cpid"; echo "### in-flight curl rc=$?; response:" >>"$cap"; tr -d '\r' <"$S/tmp/slow.out" >>"$cap"; echo >>"$cap"
  sleep 2; snap "$cap" "after in-flight save"
  hit "$port" "$cap" GET /ok
  stop "$cap"
}

# ---------------- class 6: manifest and infrastructure ----------------
m_bf_syntax()     { fresh "$NT" "$APP"; printf 'view broken GET "/*" {\n' >>"$APP/Blastfile"; bootrun "$1" "$2" "$3" "$4"; }
m_bf_unknown()    { fresh "$NT" "$APP"; sed -i '1a frobnicate on' "$APP/Blastfile"; bootrun "$1" "$2" "$3" "$4"; }
m_missing_entry() { fresh "$NT" "$APP"; sed -i 's/public\/index.php/public\/nope.php/' "$APP/Blastfile"; bootrun "$1" "$2" "$3" "$4"; }
m_port_in_use() {
  local cap=$1 port=$2 log=$3 fmt=$4
  fresh "$NT" "$APP"
  node -e "require('net').createServer().listen($port,'127.0.0.1');setInterval(()=>{},1e6)" &
  local hpid=$!
  sleep 1
  echo "### busy listener pid=$hpid (started by us) on 127.0.0.1:$port; this curl reaches that listener, not blastit" >>"$cap"
  bootrun "$cap" "$port" "$log" "$fmt"
  kill -TERM "$hpid" 2>/dev/null; wait "$hpid" 2>/dev/null
  echo "### busy listener stopped by pid" >>"$cap"
}

for c in "$@"; do
  run_both "$CAPDIR/$(echo "$c" | sed -E 's/^(c[0-9]|m)_/\1-/').txt" "$c"
  echo "done php $c"
done
