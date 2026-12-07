#!/usr/bin/env bash
# Capture one framework on the REAL binary: a pretty-mode cast (today's output) and the JSON
# event stream (input of the stand-in renderer). Usage: cap.sh NAME APPDIR PATH...
set -u
NAME=$1 APP=$2; shift 2
L=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/1834de47-b4f8-4bae-bc69-557bd4b0d98f/scratchpad/ls667
BIN=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/1834de47-b4f8-4bae-bc69-557bd4b0d98f/scratchpad/proto/bin/blastit
OUT=$L/casts; mkdir -p "$OUT"
export BLASTIT_PYTHON=$L/venv/bin/python
PORT=$((22000 + RANDOM % 900))
steps=""
for p in "$@"; do steps="$steps[0.9, \"curl -s -o /dev/null http://127.0.0.1:$PORT$p\"],"; done
printf '{"wait_url": "http://127.0.0.1:%s/ok", "boot_timeout": 120, "steps": [%s[0.5, "true"]], "tail": 2}' "$PORT" "$steps" >"$OUT/$NAME.scenario.json"
cd "$APP" || exit 1
chmod -R go-w . 2>/dev/null
uv run --no-project python "$L/tools/rec.py" "$OUT/$NAME-today.cast" 120 40 "$OUT/$NAME.scenario.json" -- "$BIN" dev --port "$PORT"
PORT=$((PORT + 1))
sed -i "s/:$((PORT - 1))/:$PORT/g" "$OUT/$NAME.scenario.json"
uv run --no-project python "$L/tools/rec.py" "$OUT/$NAME-json.cast" 200 40 "$OUT/$NAME.scenario.json" -- env BLASTIT_LOG_FORMAT=json "$BIN" dev --port "$PORT"
uv run --no-project python - "$OUT/$NAME-json.cast" "$OUT/$NAME.events.jsonl" <<'EOF'
import json, sys
raw = "".join(json.loads(l)[2] for l in open(sys.argv[1]).read().splitlines()[1:])
with open(sys.argv[2], "w") as f:
    for line in raw.replace("\r\n", "\n").split("\n"):
        line = line.strip()
        if line.startswith("{") and line.endswith("}"):
            f.write(line + "\n")
EOF
echo "$NAME: $(wc -l <"$OUT/$NAME.events.jsonl") events"
