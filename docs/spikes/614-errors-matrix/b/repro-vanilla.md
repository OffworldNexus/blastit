# Reproduction: vanilla (issue #614 matrix-b)

Every edit below is the exact file the harness ran. Tools live in `/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b/tools` (start.sh, stop.sh, tree.sh, case.sh, recover.sh, reset.sh, cdp-run.mjs). Blastit is copied to `/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b/bin/blastit` with its node shim beside it, because the boot looks for the shim next to its own executable; the worktree was not touched. Port 8190 (8191 for port-in-use). Run one case at a time: `bash cases/<name>.sh pretty` (or `json`).

## Scaffold setup
```bash
cases/v-vanilla-c1-plugin-transform-index.sh
```

MISSING npm create vite@latest vanilla -- --template vanilla --no-interactive && (cd vanilla && npm install)
## cases/v-vanilla-c2-missing-dep.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" vanilla plain >/dev/null
# class 2: client module imports a package that is not installed
{ echo "import 'nope-pkg'"; cat "$B/pristine/vanilla/src/main.js"; } > "$B/vanilla/src/main.js"
"$B/tools/case.sh" vanilla v-c2-missing-dep "$FMT" / "$BR"
```

## cases/v-vanilla-c2-viteconfig-syntax.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=no; [ "$FMT" = pretty ] && BR=yes
"$B/tools/reset.sh" vanilla plain >/dev/null
# class 2: vite.config.js has a syntax error (plain Vite path, no entrypoint)
cat > "$B/vanilla/vite.config.js" <<'JS'
export default {
JS
"$B/tools/case.sh" vanilla v-c2-viteconfig-syntax "$FMT" / "$BR"
```

## cases/v-vanilla-c2-viteconfig-throw.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=no; [ "$FMT" = pretty ] && BR=yes
"$B/tools/reset.sh" vanilla plain >/dev/null
# class 2: vite.config.js throws at top level
cat > "$B/vanilla/vite.config.js" <<'JS'
throw new Error('boom at vite.config top level')
export default {}
JS
"$B/tools/case.sh" vanilla v-c2-viteconfig-throw "$FMT" / "$BR"
```

## cases/v-vanilla-c3-client-missing-import.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" vanilla plain >/dev/null
# class 3: client module imports a file that does not exist
{ echo "import { nope } from './nope.js'"; cat "$B/pristine/vanilla/src/main.js"; } > "$B/vanilla/src/main.js"
"$B/tools/case.sh" vanilla v-c3-client-missing-import "$FMT" / "$BR"
```

## cases/v-vanilla-c3-client-syntax-first.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" vanilla plain >/dev/null
# class 3: client module with a syntax error, present at first boot (overlay expected)
{ echo "const broken = ;"; cat "$B/pristine/vanilla/src/main.js"; } > "$B/vanilla/src/main.js"
"$B/tools/case.sh" vanilla v-c3-client-syntax-first "$FMT" / "$BR"
```

## cases/v-vanilla-c3-css-missing.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" vanilla plain >/dev/null
# class 3: CSS imports a missing stylesheet
{ echo "@import \"./nope.css\";"; cat "$B/pristine/vanilla/src/style.css"; } > "$B/vanilla/src/style.css"
"$B/tools/case.sh" vanilla v-c3-css-missing "$FMT" / "$BR"
```

## cases/v-vanilla-c4-hang-transform.sh
```bash
#!/usr/bin/env bash
# class 4: a plugin's transformIndexHtml never resolves; how long does the request hang and what does the client get
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}
"$B/tools/reset.sh" vanilla plain >/dev/null
cat > "$B/vanilla/vite.config.js" <<'JS'
export default {
  plugins: [{ name: "hang-index", transformIndexHtml() { return new Promise(() => {}) } }],
}
JS
"$B/tools/case.sh" vanilla v-c4-hang-transform "$FMT" / no
```

## cases/v-vanilla-c4-timer-throw.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=no; [ "$FMT" = pretty ] && BR=yes
"$B/tools/reset.sh" vanilla plain >/dev/null
# class 4: a timer throws outside any request, scheduled from the Vite config
cat > "$B/vanilla/vite.config.js" <<'JS'
export default {
  plugins: [{ name: "timer-throw", configureServer() { setTimeout(() => { throw new Error("boom from a timer, no request") }, 1500) } }],
}
JS
"$B/tools/case.sh" vanilla v-c4-timer-throw "$FMT" / "$BR"
```

## cases/v-vanilla-c5-config-restart.sh
```bash
#!/usr/bin/env bash
# class 5: the Blastfile's view is restarted when vite.config.js changes (same URL, same browser page)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/tools/reset.sh" vanilla plain >/dev/null
echo 'export default {}' > "$B/vanilla/vite.config.js"
"$B/tools/recover.sh" vanilla v-c5-config-restart / "$B/cases/steps/vanilla-config-touch.sh" "$B/cases/steps/vanilla-config-touch.sh"
```

## cases/v-vanilla-c5-edit-module-hmr.sh
```bash
#!/usr/bin/env bash
# class 5 control: a module Vite loaded changes; expect HMR in the same process (the happy path for comparison)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/tools/reset.sh" vanilla plain >/dev/null
"$B/tools/recover.sh" vanilla v-c5-edit-module / "$B/cases/steps/vanilla-edit-main-text.sh"
```

## cases/v-vanilla-c5-no-reload.sh
```bash
#!/usr/bin/env bash
# class 5: blastit dev --no-reload (the watcher is off); one save to a module
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/tools/reset.sh" vanilla plain >/dev/null
BLASTIT_ARGS=--no-reload "$B/tools/recover.sh" vanilla v-c5-no-reload / "$B/cases/steps/vanilla-edit-main-text.sh"
```

## cases/v-vanilla-c5-rapid-saves.sh
```bash
#!/usr/bin/env bash
# class 5: ten saves in about a second, browser open
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/tools/reset.sh" vanilla plain >/dev/null
"$B/tools/recover.sh" vanilla v-c5-rapid-saves / "$B/cases/steps/vanilla-rapid-main.sh"
```

## cases/v-vanilla-c6-blastfile-syntax.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=no; [ "$FMT" = pretty ] && BR=yes
"$B/tools/reset.sh" vanilla plain >/dev/null
# class 6: Blastfile missing its closing brace
printf 'view site "/*" {\n' > "$B/vanilla/Blastfile"
"$B/tools/case.sh" vanilla v-c6-blastfile-syntax "$FMT" / no
```

## cases/v-vanilla-c6-missing-entry.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=no; [ "$FMT" = pretty ] && BR=yes
"$B/tools/reset.sh" vanilla plain >/dev/null
# class 6: Blastfile names a node entrypoint that does not exist
printf 'entrypoint node "nope.mjs"\n\nview site "/*" {\n}\n' > "$B/vanilla/Blastfile"
"$B/tools/case.sh" vanilla v-c6-missing-entry "$FMT" / no
```

## cases/v-vanilla-c6-port-in-use.sh
```bash
#!/usr/bin/env bash
# class 6: the port is already held by another process (a TCP listener this script starts and later kills by PID)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}
"$B/tools/reset.sh" vanilla plain >/dev/null
node -e "require('net').createServer().listen(8191,'127.0.0.1')" &
hold=$!; echo "$hold" > "$B/pids/holder-8191.pid"; sleep 1
"$B/tools/start.sh" "$B/vanilla" v-c6-port-in-use "$FMT" 8191 >/dev/null
sleep 5
echo "[exit state] blastit alive? $(kill -0 "$(cat "$B/pids/v-c6-port-in-use.pid")" 2>/dev/null && echo yes || echo no)"
"$B/tools/stop.sh" v-c6-port-in-use || true
kill "$hold" 2>/dev/null || true
echo "## terminal"; sed 's/\x1b\[[0-9;]*m//g' "$B/captures/terminal-v-c6-port-in-use-$FMT.txt"
```

## cases/v-vanilla-c6-unknown-directive.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=no; [ "$FMT" = pretty ] && BR=yes
"$B/tools/reset.sh" vanilla plain >/dev/null
# class 6: Blastfile with an unknown directive
printf 'frobnicate on\n\nview site "/*" {\n}\n' > "$B/vanilla/Blastfile"
"$B/tools/case.sh" vanilla v-c6-unknown-directive "$FMT" / no
```

## cases/vanilla-c1-plugin-transform-index.sh
```bash
#!/usr/bin/env bash
# class 1 (request time, plain Vite middleware path, no SSR in vanilla):
# a Vite plugin throws inside transformIndexHtml, so the page served for "/" fails.
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/tools/reset.sh" vanilla plain
cat > "$B/vanilla/vite.config.js" <<'JS'
export default {
  plugins: [{
    name: 'boom-index-html',
    transformIndexHtml() { throw new Error('boom from plugin transformIndexHtml') },
  }],
}
JS
```

## cases/steps/vanilla-break-main-syntax.sh
```bash
#!/usr/bin/env bash
# one save: prepend a syntax error to src/main.js (a client module the page imports)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
{ echo 'const broken = ;'; cat "$B/pristine/vanilla/src/main.js"; } > "$B/vanilla/src/main.js"
```

## cases/steps/vanilla-config-touch.sh
```bash
#!/usr/bin/env bash
# one save: a comment appended to vite.config.js (a cold file: Blastfile must restart the view)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
echo "// save $(date +%s%N)" >> "$B/vanilla/vite.config.js"
```

## cases/steps/vanilla-edit-main-text.sh
```bash
#!/usr/bin/env bash
# one save: change visible text in src/main.js (a module Vite loaded: expect HMR, same process)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
sed 's/Get started/Get started EDITED/' "$B/pristine/vanilla/src/main.js" > "$B/vanilla/src/main.js"
```

## cases/steps/vanilla-fix-main.sh
```bash
#!/usr/bin/env bash
# one save: restore src/main.js from pristine
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
cp "$B/pristine/vanilla/src/main.js" "$B/vanilla/src/main.js"
```

## cases/steps/vanilla-rapid-main.sh
```bash
#!/usr/bin/env bash
# ten saves to src/main.js within about a second (a harmless stand-in for "save while Vite is transforming")
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
for n in $(seq 1 10); do { cat "$B/pristine/vanilla/src/main.js"; echo "// rapid save $n"; } > "$B/vanilla/src/main.js"; done
```

