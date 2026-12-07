#!/usr/bin/env bash
# Node (raw handler.mjs) cases for the #614 matrix. Usage: run.sh CASE [CASE...]  (or: run.sh all)
. /tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-a/lib.sh
NT=$S/node/tpl/app
CAPDIR=$S/node/captures
mkdir -p "$CAPDIR"
APP=$S/node/work/app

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

# bootrun CAP PORT LOG FMT : boot a broken APP (already prepared by caller), record what happens, stop
bootrun() {
  local cap=$1 port=$2 log=$3 fmt=$4
  boot "$APP" "$port" "$fmt" "$log"
  wait_up "$port"; echo "### wait_up rc=$? (0 ready, 1 blastit exited, 2 timeout)" >>"$cap"
  hit "$port" "$cap" GET /ok
  snap "$cap" "end"
  stop "$cap"
}

# brokensave CAP PORT LOG FMT BREAK_SED_EXPR: serve good app, save a broken file, request, save fix, request
brokensave() {
  local cap=$1 port=$2 log=$3 fmt=$4 expr=$5
  fresh "$NT" "$APP"
  boot "$APP" "$port" "$fmt" "$log"
  wait_up "$port"; echo "### wait_up rc=$? (0 ready)" >>"$cap"
  hit "$port" "$cap" GET /ok; mark "$cap" "baseline served"
  echo "### SAVE 1 (break): sed -i '$expr' handler.mjs" >>"$cap"
  sed -i "$expr" "$APP/handler.mjs"
  sleep 4; mark "$cap" "after break save"
  hit "$port" "$cap" GET /ok; snap "$cap" "after broken save"
  echo "### SAVE 2 (fix): sed -i '1d' handler.mjs" >>"$cap"
  sed -i '1d' "$APP/handler.mjs"
  sleep 4; mark "$cap" "after fix save"
  hit "$port" "$cap" GET /ok; snap "$cap" "after fix save"
  stop "$cap"
}

# ---------------- class 1: request-time ----------------
c1_sync_throw()      { reqrun "$1" "$2" "$3" "$4" /sync-throw; }
c1_rejected_promise(){ reqrun "$1" "$2" "$3" "$4" /reject; }
c1_async_swallowed() { reqrun "$1" "$2" "$3" "$4" /async-throw; }
c1_handled_logged()  { reqrun "$1" "$2" "$3" "$4" /logged; }
c1_timer_throw()     { reqrun "$1" "$2" "$3" "$4" /timer-throw; }
c1_timer_reject()    { reqrun "$1" "$2" "$3" "$4" /timer-reject; }
c1_after_headers()   { reqrun "$1" "$2" "$3" "$4" /after-headers; }

# ---------------- class 4: view process failures ----------------
c4_segv()        { reqrun "$1" "$2" "$3" "$4" /segv; }
c4_segv_loop()   { reqrun "$1" "$2" "$3" "$4" /segv /segv /segv /segv; }
c4_abort()       { reqrun "$1" "$2" "$3" "$4" /abort; }
c4_exit1()       { reqrun "$1" "$2" "$3" "$4" /exit1; }
c4_exit0()       { reqrun "$1" "$2" "$3" "$4" /exit0; }
c4_seccomp_spawn(){ reqrun "$1" "$2" "$3" "$4" /spawn; }
c4_seccomp_net() { reqrun "$1" "$2" "$3" "$4" /net; }
c4_hang() {
  local cap=$1 port=$2 log=$3 fmt=$4
  fresh "$NT" "$APP"
  boot "$APP" "$port" "$fmt" "$log"
  wait_up "$port"; echo "### wait_up rc=$?" >>"$cap"
  hit "$port" "$cap" GET /hang --max-time 45
  snap "$cap" "after hang"
  hit "$port" "$cap" GET /ok
  stop "$cap"
}

c4_hang_120() {
  local cap=$1 port=$2 log=$3 fmt=$4
  fresh "$NT" "$APP"
  boot "$APP" "$port" "$fmt" "$log"
  wait_up "$port"; echo "### wait_up rc=$?" >>"$cap"
  echo "### client waits up to 130 s to see the timeout the docs promise for a Node dev request (BLASTIT_PROBE_TIMEOUT_MS 120 s)" >>"$cap"
  hit "$port" "$cap" GET /hang --max-time 130
  snap "$cap" "after hang"
  hit "$port" "$cap" GET /ok
  stop "$cap"
}

# ---------------- class 5 extra: watcher off ----------------
c5_no_reload() {
  local cap=$1 port=$2 log=$3 fmt=$4
  EXTRA_ARGS=--no-reload brokensave "$cap" "$port" "$log" "$fmt" "1i export function (((" ; EXTRA_ARGS=
}

# ---------------- class 2: boot / import ----------------
c2_syntax_first()    { fresh "$NT" "$APP"; sed -i '1i export function (((' "$APP/handler.mjs"; bootrun "$1" "$2" "$3" "$4"; }
c2_missing_first()   { fresh "$NT" "$APP"; sed -i "1i import 'nope';" "$APP/handler.mjs"; bootrun "$1" "$2" "$3" "$4"; }
c2_toplevel_first()  { fresh "$NT" "$APP"; sed -i '1i throw new Error("top-level boom SECRET-XYZ-123");' "$APP/handler.mjs"; bootrun "$1" "$2" "$3" "$4"; }
c2_bad_export_first(){ fresh "$NT" "$APP"; sed -i 's/^export function handler/export const handler = 5; function unused/' "$APP/handler.mjs"; bootrun "$1" "$2" "$3" "$4"; }
c2_broken_syntax()   { brokensave "$1" "$2" "$3" "$4" "1i export function (((" ; }
c2_broken_missing()  { brokensave "$1" "$2" "$3" "$4" "1i import 'nope';" ; }
c2_broken_toplevel() { brokensave "$1" "$2" "$3" "$4" '1i throw new Error("top-level boom SECRET-XYZ-123");' ; }

# ---------------- class 5: reload / watcher ----------------
c5_save_inflight() {
  local cap=$1 port=$2 log=$3 fmt=$4
  fresh "$NT" "$APP"
  boot "$APP" "$port" "$fmt" "$log"
  wait_up "$port"; echo "### wait_up rc=$?" >>"$cap"
  echo "### START in-flight GET /slow (4 s), then SAVE handler.mjs at t=1s" >>"$cap"
  curl -si --max-time 20 "http://127.0.0.1:$port/slow" >"$S/tmp/slow.out" 2>&1 &
  local cpid=$!
  sleep 1; mark "$cap" "save during in-flight"
  echo "// save during in-flight request" >>"$APP/handler.mjs"
  wait "$cpid"; echo "### in-flight curl rc=$?; response:" >>"$cap"; tr -d '\r' <"$S/tmp/slow.out" >>"$cap"; echo >>"$cap"
  sleep 2; snap "$cap" "after in-flight save"
  hit "$port" "$cap" GET /ok
  stop "$cap"
}

# ---------------- class 6: manifest and infrastructure ----------------
cm_bf_bad_syntax() { fresh "$NT" "$APP"; printf 'app "node"\n\nentrypoint node "handler.mjs"\n\nview app GET "/*" {\n' >"$APP/Blastfile"; bootrun "$1" "$2" "$3" "$4"; }
cm_bf_unknown()    { fresh "$NT" "$APP"; printf 'app "node"\n\nentrypoint node "handler.mjs"\n\nfrobnicate on\n\nview app GET "/*" {\n}\n' >"$APP/Blastfile"; bootrun "$1" "$2" "$3" "$4"; }
cm_bf_missing_entry(){ fresh "$NT" "$APP"; sed -i 's/handler.mjs/nope.mjs/' "$APP/Blastfile"; bootrun "$1" "$2" "$3" "$4"; }
cm_bf_no_entry()   { fresh "$NT" "$APP"; printf 'app "node"\n\nview app GET "/*" {\n}\n' >"$APP/Blastfile"; bootrun "$1" "$2" "$3" "$4"; }
cm_port_in_use() {
  local cap=$1 port=$2 log=$3 fmt=$4
  fresh "$NT" "$APP"
  node -e "require('net').createServer().listen($port,'127.0.0.1');setInterval(()=>{},1e6)" &
  local hpid=$!
  sleep 1
  echo "### busy listener pid=$hpid (started by us) on 127.0.0.1:$port" >>"$cap"
  bootrun "$cap" "$port" "$log" "$fmt"
  kill -TERM "$hpid" 2>/dev/null; wait "$hpid" 2>/dev/null
  echo "### busy listener stopped by pid" >>"$cap"
}
cm_ts_type_error() { fresh "$NT" "$APP"; printf 'export function handler(req, res) { const x: number = "s"; res.end(String(x)); }\n' >"$APP/handler.ts"; sed -i 's/handler.mjs/handler.ts/' "$APP/Blastfile"; reqrun "$1" "$2" "$3" "$4" /ok; }

run_case() {
  local name=$1 fn="c_$1"
  echo "# case $name"
  local f
  case $name in
    c1_*|c2_*|c4_*|c5_*|cm_*) ;;
  esac
  f=$(declare -F "${name%%_*}_${name#*_}" >/dev/null && echo "${name%%_*}_${name#*_}")
  run_both "$CAPDIR/$(echo "$name" | sed -E 's/^(c[0-9]|cm)_/\1-/').txt" "$name"
}

for c in "$@"; do
  [[ $c == all ]] && continue
  run_both "$CAPDIR/$(echo "$c" | sed -E 's/^(c[0-9]|cm)_/\1-/').txt" "$c"
  echo "done $c"
done
