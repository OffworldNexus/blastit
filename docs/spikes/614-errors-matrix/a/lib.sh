#!/usr/bin/env bash
# Shared harness for the #614 exception matrix. Sourced by each case script.
# Every blastit is started by us in its own session (setsid) and stopped by PID/session only.
S=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-a
BIN=/home/remy/offworld-nexus/blastit/.worktrees/614-errors-matrix/target/debug/blastit
export BLASTIT_PYTHON=${BLASTIT_PYTHON:-/usr/bin/python3.13}
mkdir -p "$S/tmp"; touch "$S/tmp/body" "$S/tmp/hdr" "$S/tmp/curlerr"
[[ -f $S/tmp/portctr ]] || echo 20000 >"$S/tmp/portctr"

# next_port: a port nothing listens on, handed out once (ports 20000+ are outside the busy ranges seen on this host)
next_port() {
  local p; p=$(cat "$S/tmp/portctr")
  while ss -ltn | awk '{print $4}' | grep -qE "[:.]$p\$"; do p=$((p+1)); done
  echo $((p+1)) >"$S/tmp/portctr"
  echo "$p"
}

# boot APPDIR PORT FMT(pretty|json) LOGFILE  -> sets BPID (blastit pid == its session/pgid), LOG
boot() {
  local dir=$1 port=$2 fmt=$3 log=$4
  local envs=(NO_COLOR=1)
  [[ $fmt == json ]] && envs+=(BLASTIT_LOG_FORMAT=json)
  LOG=$log
  (cd "$dir" && exec env "${envs[@]}" setsid "$BIN" dev --port "$port" ${EXTRA_ARGS:-}) >"$log" 2>&1 &
  BPID=$!
}

alive() { # is BPID running (not zombie)
  local s; s=$(ps -o stat= -p "$BPID" 2>/dev/null)
  [[ -n $s && $s != Z* ]]
}

# wait_up PORT : 0 when any HTTP answer on "/", 1 when blastit exited, 2 on timeout
wait_up() {
  local i
  for i in $(seq 1 240); do
    alive || return 1
    if curl -s -o /dev/null --max-time 2 "http://127.0.0.1:$1/"; then return 0; fi
    sleep 0.5
  done
  return 2
}

# hit PORT CAPFILE METHOD PATH [curl args...]: status line, content-type, headers, first 1000 bytes
hit() {
  local port=$1 cap=$2 m=$3 p=$4; shift 4
  local out rc
  out=$(curl -s -o "$S/tmp/body" -D "$S/tmp/hdr" -w '%{http_code} ct=%{content_type} t=%{time_total}s' \
        --max-time 12 -X "$m" "$@" "http://127.0.0.1:$port$p" 2>"$S/tmp/curlerr"); rc=$?
  {
    echo "### CLIENT $(date +%T) $m $p -> status=${out%% *} curl_rc=$rc ($out)"
    echo "--- headers:"; tr -d '\r' <"$S/tmp/hdr" | head -30
    echo "--- body (first 1000 bytes):"; head -c 1000 "$S/tmp/body"; echo
    [[ -s $S/tmp/curlerr ]] && { echo "--- curl stderr:"; cat "$S/tmp/curlerr"; }
  } >>"$cap"
  echo "status=${out%% *} curl_rc=$rc"
}

# mark CAPFILE LABEL : terminal line count at this point (so later steps can be sliced out of the log)
mark() { echo "### MARK [$2] terminal lines so far: $(wc -l <"$LOG")" >>"$1"; }

# snap CAPFILE LABEL : process tree of blastit's session
snap() {
  local cap=$1 label=$2
  {
    echo "### PROCESS TREE $(date +%T) [$label] blastit pid=$BPID terminal lines so far: $(wc -l <"$LOG")"
    ps -e -o pid,ppid,sid,stat,etime,args --forest | awk -v s="$BPID" 'NR==1 || $3==s'
  } >>"$cap"
}

# stop CAPFILE: TERM then KILL every process in blastit's session, by PID only
stop() {
  local cap=$1 pids
  pids=$(ps -e -o pid=,sid= | awk -v s="$BPID" '$2==s{print $1}')
  echo "### STOP blastit pid=$BPID session pids: $(echo $pids)" >>"$cap"
  [[ -n $pids ]] && kill -TERM $pids 2>/dev/null
  sleep 2
  pids=$(ps -e -o pid=,sid= | awk -v s="$BPID" '$2==s{print $1}')
  [[ -n $pids ]] && kill -KILL $pids 2>/dev/null
  wait "$BPID" 2>/dev/null; echo "### blastit exit code=$?" >>"$cap"
}

# run_both CAPFILE CASEFN : runs CASEFN once per format; CASEFN CAP PORT LOG FMT
# and appends each terminal log (ANSI stripped, verbatim) to CAPFILE after the run.
run_both() {
  local cap=$1 fn=$2 fmt port
  : >"$cap"
  for fmt in pretty json; do
    port=$(next_port)
    {
      echo "=================== FORMAT=$fmt port=$port ==================="
    } >>"$cap"
    "$fn" "$cap" "$port" "$S/tmp/$(basename "${cap%.txt}").$fmt.log" "$fmt"
    {
      echo "### TERMINAL ($fmt, NO_COLOR=1$([[ $fmt == json ]] && echo ', BLASTIT_LOG_FORMAT=json')) verbatim, ANSI stripped:"
      sed 's/\x1b\[[0-9;]*[a-zA-Z]//g' "$S/tmp/$(basename "${cap%.txt}").$fmt.log"
      echo "### END TERMINAL ($fmt)"
    } >>"$cap"
  done
}

# fresh SRC DST : replace DST with a pristine copy of a template dir
fresh() { rm -rf "$2"; mkdir -p "$2"; cp -r "$1"/. "$2"/; }
