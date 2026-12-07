#!/usr/bin/env bash
# Python cases for the #614 matrix. Usage: RT=raw|flask|django bash python/run.sh CASE...
. /tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-a/lib.sh
export BLASTIT_PYTHON=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-a/python/venv/bin/python
RT=${RT:?set RT=raw|flask|django}
NT=$S/python/tpl/$RT
CAPDIR=$S/python/$RT/captures
mkdir -p "$CAPDIR"
APP=$S/python/$RT/work/app
case $RT in
  raw|flask) BREAK=app.py ;;
  django)    BREAK=myshop/views.py ;;
esac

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

# bootrun CAP PORT LOG FMT : boot the APP as prepared by the caller, record, stop
bootrun() {
  local cap=$1 port=$2 log=$3 fmt=$4
  boot "$APP" "$port" "$fmt" "$log"
  wait_up "$port"; echo "### wait_up rc=$? (0 ready, 1 blastit exited, 2 timeout)" >>"$cap"
  hit "$port" "$cap" GET /ok
  snap "$cap" "end"
  stop "$cap"
}

# brokensave CAP PORT LOG FMT FILE SED_EXPR: serve, save broken FILE, request, save fix, request
brokensave() {
  local cap=$1 port=$2 log=$3 fmt=$4 file=$5 expr=$6
  fresh "$NT" "$APP"
  boot "$APP" "$port" "$fmt" "$log"
  wait_up "$port"; echo "### wait_up rc=$? (0 ready)" >>"$cap"
  hit "$port" "$cap" GET /ok; mark "$cap" "baseline served"
  echo "### SAVE 1 (break): sed -i '$expr' $file" >>"$cap"
  sed -i "$expr" "$APP/$file"
  sleep 4; mark "$cap" "after break save"
  hit "$port" "$cap" GET /ok; snap "$cap" "after broken save"
  echo "### SAVE 2 (fix): sed -i '1d' $file" >>"$cap"
  sed -i '1d' "$APP/$file"
  sleep 4; mark "$cap" "after fix save"
  hit "$port" "$cap" GET /ok; snap "$cap" "after fix save"
  stop "$cap"
}

# ---------------- class 1: request-time ----------------
c1_sync_raise()      { reqrun "$1" "$2" "$3" "$4" /sync-raise; }
c1_logged()          { reqrun "$1" "$2" "$3" "$4" /logged; }
c1_gen_raise_first() { reqrun "$1" "$2" "$3" "$4" /gen-raise-first; }
c1_gen_mid()         { reqrun "$1" "$2" "$3" "$4" /gen-mid; }
# framework's own page with the debug switch on (flask: APP_DEBUG, django: DJ_DEBUG)
c1_debug_on_sync() {
  if [[ $RT == flask ]]; then export APP_DEBUG=1; else export DJ_DEBUG=1; fi
  reqrun "$1" "$2" "$3" "$4" /sync-raise
  unset APP_DEBUG DJ_DEBUG
}

# ---------------- class 4: view process failures ----------------
c4_segv()          { reqrun "$1" "$2" "$3" "$4" /segv; }
c4_segv_loop()     { reqrun "$1" "$2" "$3" "$4" /segv /segv /segv /segv; }
c4_exit1()         { reqrun "$1" "$2" "$3" "$4" /exit1; }
c4_exit0()         { reqrun "$1" "$2" "$3" "$4" /exit0; }
c4_seccomp_mount() { reqrun "$1" "$2" "$3" "$4" /mount; }
c4_seccomp_spawn() { reqrun "$1" "$2" "$3" "$4" /spawn; }
c4_seccomp_net()   { reqrun "$1" "$2" "$3" "$4" /net; }
c4_hang_120() {
  local cap=$1 port=$2 log=$3 fmt=$4
  fresh "$NT" "$APP"
  boot "$APP" "$port" "$fmt" "$log"
  wait_up "$port"; echo "### wait_up rc=$?" >>"$cap"
  echo "### client waits up to 130 s to see the timeout (BLASTIT_PROBE_TIMEOUT_MS 120 s applies to dev requests)" >>"$cap"
  hit "$port" "$cap" GET /hang --max-time 130
  snap "$cap" "after hang"
  hit "$port" "$cap" GET /ok
  stop "$cap"
}

# ---------------- class 2: boot / import ----------------
c2_syntax_first()   { fresh "$NT" "$APP"; sed -i "1i def (((" "$APP/$BREAK"; bootrun "$1" "$2" "$3" "$4"; }
c2_missing_first()  { fresh "$NT" "$APP"; sed -i "1i import nope_missing_mod_xyz" "$APP/$BREAK"; bootrun "$1" "$2" "$3" "$4"; }
c2_toplevel_first() { fresh "$NT" "$APP"; sed -i '1i raise RuntimeError("top-level boom SECRET-XYZ-123")' "$APP/$BREAK"; bootrun "$1" "$2" "$3" "$4"; }
c2_settings_missing_first() { fresh "$NT" "$APP"; sed -i '/^SECRET_KEY/d' "$APP/myshop/settings.py"; bootrun "$1" "$2" "$3" "$4"; }
c2_settings_import_first()  { fresh "$NT" "$APP"; sed -i '1i import nope_settings_mod_xyz' "$APP/myshop/settings.py"; bootrun "$1" "$2" "$3" "$4"; }
c2_broken_syntax()   { brokensave "$1" "$2" "$3" "$4" "$BREAK" "1i def ((("; }
c2_broken_missing()  { brokensave "$1" "$2" "$3" "$4" "$BREAK" "1i import nope_missing_mod_xyz"; }
c2_broken_toplevel() { brokensave "$1" "$2" "$3" "$4" "$BREAK" '1i raise RuntimeError("top-level boom SECRET-XYZ-123")'; }

# ---------------- class 5: reload / watcher ----------------
c5_save_inflight() {
  local cap=$1 port=$2 log=$3 fmt=$4
  fresh "$NT" "$APP"
  boot "$APP" "$port" "$fmt" "$log"
  wait_up "$port"; echo "### wait_up rc=$?" >>"$cap"
  echo "### START in-flight GET /slow (4 s); SAVE $BREAK at t=1 s (appends a comment)" >>"$cap"
  curl -si --max-time 20 "http://127.0.0.1:$port/slow" >"$S/tmp/slow.out" 2>&1 &
  local cpid=$!
  sleep 1; mark "$cap" "save during in-flight"
  echo "# save during in-flight request" >>"$APP/$BREAK"
  wait "$cpid"; echo "### in-flight curl rc=$?; response:" >>"$cap"; tr -d '\r' <"$S/tmp/slow.out" >>"$cap"; echo >>"$cap"
  sleep 2; snap "$cap" "after in-flight save"
  hit "$port" "$cap" GET /ok
  stop "$cap"
}

# ---------------- class 6: manifest and infrastructure ----------------
m_bf_syntax()     { fresh "$NT" "$APP"; printf 'view broken GET "/*" {\n' >>"$APP/Blastfile"; bootrun "$1" "$2" "$3" "$4"; }
m_bf_unknown()    { fresh "$NT" "$APP"; sed -i '1a frobnicate on' "$APP/Blastfile"; bootrun "$1" "$2" "$3" "$4"; }
m_missing_entry(){ fresh "$NT" "$APP"; sed -i 's/"app:application"/"nope:application"/; s/"app:app"/"nope:app"/; s/"myshop.wsgi:application"/"nope.wsgi:application"/' "$APP/Blastfile"; bootrun "$1" "$2" "$3" "$4"; }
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
  echo "done $RT $c"
done
