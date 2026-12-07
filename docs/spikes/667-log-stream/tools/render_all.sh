#!/usr/bin/env bash
# Record the stand-in renderer's output (the proposal) as casts at 80 and 120 columns,
# plus an ASCII/NO_COLOR variant at 80, and render every cast (today + proposal) to PNG.
set -u
L=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/1834de47-b4f8-4bae-bc69-557bd4b0d98f/scratchpad/ls667
C=$L/casts
echo '{"steps": [], "tail": 0.5}' >"$C/replay.json"
for fw in "$@"; do
  for w in 80 120; do
    uv run --no-project python "$L/tools/rec.py" "$C/$fw-proposal-$w.cast" "$w" 60 "$C/replay.json" -- \
      sh -c "uv run --no-project python $L/tools/logview.py --width $w --root $L/apps/$fw < $C/$fw.events.jsonl"
    (cd "$C" && uv run "$L/tools/cast2png.py" "$fw-proposal-$w.cast" "$fw-proposal-$w" >/dev/null 2>&1)
  done
  uv run --no-project python "$L/tools/rec.py" "$C/$fw-proposal-80-ascii.cast" 80 60 "$C/replay.json" -- \
    sh -c "NO_COLOR=1 uv run --no-project python $L/tools/logview.py --width 80 --ascii --root $L/apps/$fw < $C/$fw.events.jsonl"
  (cd "$C" && uv run "$L/tools/cast2png.py" "$fw-proposal-80-ascii.cast" "$fw-proposal-80-ascii" >/dev/null 2>&1)
  [ -f "$C/$fw-today.cast" ] && (cd "$C" && uv run "$L/tools/cast2png.py" "$fw-today.cast" "$fw-today" >/dev/null 2>&1)
  echo "$fw done"
done
