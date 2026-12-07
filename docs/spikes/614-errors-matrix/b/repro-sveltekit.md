# Reproduction: sveltekit (issue #614 matrix-b)

Every edit below is the exact file the harness ran. Tools live in `/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b/tools` (start.sh, stop.sh, tree.sh, case.sh, recover.sh, reset.sh, cdp-run.mjs). Blastit is copied to `/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b/bin/blastit` with its node shim beside it, because the boot looks for the shim next to its own executable; the worktree was not touched. Port 8190 (8191 for port-in-use). Run one case at a time: `bash cases/<name>.sh pretty` (or `json`).

## Scaffold setup
```bash
cases/sk-baseline.sh
```

MISSING npx --yes sv@latest create sveltekit --template minimal --types ts --no-add-ons --install npm
## cases/sk-c1-console-error.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 1: console.error() in a load, page still renders
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
export function load() {
	console.error('handled error, logged by the app');
	return { ok: true };
}
TS
"$B/tools/case.sh" sveltekit k-c1-console-error "$FMT" / "$BR"
```

## cases/sk-c1-endpoint-throw.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 1: a +server.ts GET throws
mkdir -p "$B/sveltekit/src/routes/api/boom"
cat > "$B/sveltekit/src/routes/api/boom/+server.ts" <<'TS'
export function GET() {
	throw new Error('boom in +server.ts GET');
}
TS
"$B/tools/case.sh" sveltekit k-c1-endpoint-throw "$FMT" /api/boom no
```

## cases/sk-c1-error-404.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 1: deliberate error(404) from a load
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
import { error } from '@sveltejs/kit';
export function load() {
	error(404, 'Deliberate 404 from load');
}
TS
"$B/tools/case.sh" sveltekit k-c1-error-404 "$FMT" / "$BR"
```

## cases/sk-c1-hooks-throw.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 1: hooks.server.ts handle() throws for every request
cat > "$B/sveltekit/src/hooks.server.ts" <<'TS'
export function handle() {
	throw new Error('boom in hooks.server.ts handle');
}
TS
"$B/tools/case.sh" sveltekit k-c1-hooks-throw "$FMT" / "$BR"
```

## cases/sk-c1-load-throw.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 1: a load in +page.server.ts throws
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
export function load() {
	throw new Error('boom in +page.server.ts load');
}
TS
"$B/tools/case.sh" sveltekit k-c1-load-throw "$FMT" / "$BR"
```

## cases/sk-c1-stream-late.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 1: a streamed promise rejects after the page started streaming
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
export function load() {
	return { late: new Promise((_, reject) => setTimeout(() => reject(new Error('late rejection, after streaming started')), 400)) };
}
TS
"$B/tools/case.sh" sveltekit k-c1-stream-late "$FMT" / "$BR"
```

## cases/sk-c1-unhandled-rejection.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 1: a rejected promise nobody awaits (unhandledRejection) inside a load
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
export function load() {
	Promise.reject(new Error('unawaited rejection in load'));
	return {};
}
TS
"$B/tools/case.sh" sveltekit k-c1-unhandled-rejection "$FMT" / "$BR"
```

## cases/sk-c2-missing-dep.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 2: a server load imports a package that is not installed
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
import 'nope-pkg';
export function load() { return {}; }
TS
"$B/tools/case.sh" sveltekit k-c2-missing-dep "$FMT" / "$BR"
```

## cases/sk-c2-server-broken-save.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
mkdir -p "$B/sveltekit/src/lib/server"
printf "export const value = 'ok';\n" > "$B/sveltekit/src/lib/server/ok.ts"
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
import { value } from '#lib/server/ok';
export function load() { return { value }; }
TS
cat > "$B/sveltekit/src/routes/+page.svelte" <<'SV'
<script lang="ts">
	let { data } = $props();
</script>
<h1>Value: {data.value}</h1>
SV
# class 2: a server module is broken by one save while the view serves; then fixed by a second save (browser reloads after each save)
RELOAD=1 "$B/tools/recover.sh" sveltekit k-c2-server-broken-save / "$B/cases/steps/sk-break-ok.sh" "$B/cases/steps/sk-fix-ok.sh"
```

## cases/sk-c2-server-syntax-first.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 2: a server-only module has a syntax error, present at first boot (first request loads it)
mkdir -p "$B/sveltekit/src/lib/server"
cat > "$B/sveltekit/src/lib/server/bad.ts" <<'TS'
export const value = ;
TS
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
import { value } from '#lib/server/bad';
export function load() { return { value }; }
TS
"$B/tools/case.sh" sveltekit k-c2-server-syntax-first "$FMT" / "$BR"
```

## cases/sk-c2-viteconfig-syntax.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 2: vite.config.ts has a syntax error
printf "export default {\n" > "$B/sveltekit/vite.config.ts"
"$B/tools/case.sh" sveltekit k-c2-viteconfig-syntax "$FMT" / "$BR"
```

## cases/sk-c2-viteconfig-throw.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 2: vite.config.ts throws at top level
printf "throw new Error('boom at vite.config.ts top level');\nexport default {};\n" > "$B/sveltekit/vite.config.ts"
"$B/tools/case.sh" sveltekit k-c2-viteconfig-throw "$FMT" / "$BR"
```

## cases/sk-c3-client-syntax.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 3: a component script has a syntax error (client and SSR both compile it)
cat > "$B/sveltekit/src/routes/+page.svelte" <<'SV'
<script lang="ts">
	let x = ;
</script>
<h1>Broken</h1>
SV
"$B/tools/case.sh" sveltekit k-c3-client-syntax "$FMT" / "$BR"
```

## cases/sk-c3-svelte-compile.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 3: a Svelte compile error (unclosed block) in a component rendered on the server
cat > "$B/sveltekit/src/routes/+page.svelte" <<'SV'
{#if true}
<h1>Unclosed block</h1>
SV
"$B/tools/case.sh" sveltekit k-c3-svelte-compile "$FMT" / "$BR"
```

## cases/sk-c3-ts-type-error.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 3: a TypeScript type error in a server module (Vite transpiles TS and does not type-check)
mkdir -p "$B/sveltekit/src/lib"
printf "export const n: number = 'not a number';\n" > "$B/sveltekit/src/lib/types-bad.ts"
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
import { n } from '#lib/types-bad';
export function load() { return { n }; }
TS
"$B/tools/case.sh" sveltekit k-c3-ts-type-error "$FMT" / "$BR"
```

## cases/sk-c4-abort.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 4: process.abort() inside a load
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
export function load() { process.abort(); }
TS
"$B/tools/case.sh" sveltekit k-c4-abort "$FMT" / "$BR"
```

## cases/sk-c4-exit1.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 4: process.exit(1) inside a load; five requests to count the restarts
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
export function load() { process.exit(1); }
TS
EXTRA_CURLS=4 "$B/tools/case.sh" sveltekit k-c4-exit1 "$FMT" / no
```

## cases/sk-c4-hang.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 4: a load never resolves (a hang): how long the client waits and what it gets
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
export function load() { return new Promise(() => {}); }
TS
"$B/tools/case.sh" sveltekit k-c4-hang "$FMT" / no
```

## cases/sk-c4-segv.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 4: the view process is killed with SIGSEGV from inside a load
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
export function load() { process.kill(process.pid, 'SIGSEGV'); return {}; }
TS
"$B/tools/case.sh" sveltekit k-c4-segv "$FMT" / "$BR"
```

## cases/sk-c4-uncaught-timer.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 4: a timer scheduled at module top level (outside any request) throws after 1.5 s
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
setTimeout(() => { throw new Error('boom from a timer outside any request'); }, 1500);
export function load() { return {}; }
TS
EXTRA_CURLS=1 "$B/tools/case.sh" sveltekit k-c4-uncaught-timer "$FMT" / "$BR"
```

## cases/sk-c5-config-restart.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 5: a vite.config.ts save (the view restarts on the same URL), browser open, one save per step
"$B/tools/recover.sh" sveltekit k-c5-config-restart / "$B/cases/steps/sk-config-touch.sh" "$B/cases/steps/sk-config-touch.sh"
```

## cases/sk-c5-edit-page.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 5 control: one save to a page component (HMR expected, same process)
"$B/tools/recover.sh" sveltekit k-c5-edit-page / "$B/cases/steps/sk-edit-page.sh"
```

## cases/sk-c5-rapid-saves.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 5: ten saves within a second to a page component
"$B/tools/recover.sh" sveltekit k-c5-rapid-saves / "$B/cases/steps/sk-rapid-page.sh"
```

## cases/sk-c6-egress.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/tools/reset.sh" sveltekit vite >/dev/null
# class 6: an outbound fetch from a load to a closed local port 8999 (not on fetch's bad-port list) (no egress grant)
cat > "$B/sveltekit/src/routes/+page.server.ts" <<'TS'
export async function load() { const r = await fetch('http://127.0.0.1:8999/'); return { status: r.status }; }
TS
"$B/tools/case.sh" sveltekit k-c6-egress "$FMT" / "$BR"
```

## cases/sk-idea-a-hot-connected-3save.sh
```bash
#!/usr/bin/env bash
# idea (a), hot channel: break -> fix -> edit a CLIENT module (+page.svelte): does the stale overlay clear on the next HMR update?
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/cases/sk-idea-a-setup.sh" hot ok
POKE=/ "$B/tools/recover.sh" sveltekit ia-hot-3save / "$B/cases/steps/sk-break-load.sh" "$B/cases/steps/sk-fix-load.sh" "$B/cases/steps/sk-edit-page.sh"
```

## cases/sk-idea-a-hot-connected.sh
```bash
#!/usr/bin/env bash
# idea (a), environments.client.hot channel: same as the WS connected case, relayed through server.environments.client.hot.send
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/cases/sk-idea-a-setup.sh" hot ok
POKE=/ "$B/tools/recover.sh" sveltekit ia-hot-connected / "$B/cases/steps/sk-break-load.sh" "$B/cases/steps/sk-fix-load.sh"
```

## cases/sk-idea-a-setup.sh
```bash
#!/usr/bin/env bash
# usage (called by the idea-a cases): writes the relay experiment into the sveltekit scratch app.
#   $1 = ws | hot    (which Vite channel carries the error)
#   $2 = ok | broken (+page.server.ts load works, or throws at first boot)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
variant=$1; state=$2
"$B/tools/reset.sh" sveltekit vite >/dev/null
if [ "$variant" = hot ]; then
  send='server.environments.client.hot.send({ type: "error", err })'
else
  send='server.ws.send({ type: "error", err })'
fi
sed "s|__SEND__;|$send;|" "$B/cases/ideas/sk-relay.vite.config.ts.tpl" > "$B/sveltekit/vite.config.ts"
cp "$B/cases/ideas/sk-relay.hooks.server.ts.tpl" "$B/sveltekit/src/hooks.server.ts"
printf '%s\n' '<script lang="ts">' '	let { data } = $props();' '</script>' '<h1>Value: {data.value}</h1>' > "$B/sveltekit/src/routes/+page.svelte"
if [ "$state" = broken ]; then
  printf '%s\n' "export function load() { throw new Error('boom in +page.server.ts load (relay test)'); }" > "$B/sveltekit/src/routes/+page.server.ts"
else
  printf '%s\n' "export function load() { return { value: 'ok' }; }" > "$B/sveltekit/src/routes/+page.server.ts"
fi
```

## cases/sk-idea-a-ws-connected.sh
```bash
#!/usr/bin/env bash
# idea (a), WS channel: page loaded fine (HMR socket open); a save breaks the load; the page itself re-requests "/" (poke)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/cases/sk-idea-a-setup.sh" ws ok
POKE=/ "$B/tools/recover.sh" sveltekit ia-ws-connected / "$B/cases/steps/sk-break-load.sh" "$B/cases/steps/sk-fix-load.sh"
```

## cases/sk-idea-a-ws-first.sh
```bash
#!/usr/bin/env bash
# idea (a), WS channel: the error is present at the FIRST load, before any HMR socket exists
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/cases/sk-idea-a-setup.sh" ws broken
"$B/tools/case.sh" sveltekit ia-ws-first "$FMT" / "$BR"
```

## cases/sk-idea-a-setup.sh
```bash
#!/usr/bin/env bash
# usage (called by the idea-a cases): writes the relay experiment into the sveltekit scratch app.
#   $1 = ws | hot    (which Vite channel carries the error)
#   $2 = ok | broken (+page.server.ts load works, or throws at first boot)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
variant=$1; state=$2
"$B/tools/reset.sh" sveltekit vite >/dev/null
if [ "$variant" = hot ]; then
  send='server.environments.client.hot.send({ type: "error", err })'
else
  send='server.ws.send({ type: "error", err })'
fi
sed "s|__SEND__;|$send;|" "$B/cases/ideas/sk-relay.vite.config.ts.tpl" > "$B/sveltekit/vite.config.ts"
cp "$B/cases/ideas/sk-relay.hooks.server.ts.tpl" "$B/sveltekit/src/hooks.server.ts"
printf '%s\n' '<script lang="ts">' '	let { data } = $props();' '</script>' '<h1>Value: {data.value}</h1>' > "$B/sveltekit/src/routes/+page.svelte"
if [ "$state" = broken ]; then
  printf '%s\n' "export function load() { throw new Error('boom in +page.server.ts load (relay test)'); }" > "$B/sveltekit/src/routes/+page.server.ts"
else
  printf '%s\n' "export function load() { return { value: 'ok' }; }" > "$B/sveltekit/src/routes/+page.server.ts"
fi
```

## cases/sk-idea-a-hot-connected-3save.sh
```bash
#!/usr/bin/env bash
# idea (a), hot channel: break -> fix -> edit a CLIENT module (+page.svelte): does the stale overlay clear on the next HMR update?
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/cases/sk-idea-a-setup.sh" hot ok
POKE=/ "$B/tools/recover.sh" sveltekit ia-hot-3save / "$B/cases/steps/sk-break-load.sh" "$B/cases/steps/sk-fix-load.sh" "$B/cases/steps/sk-edit-page.sh"
```

## cases/sk-idea-a-hot-connected.sh
```bash
#!/usr/bin/env bash
# idea (a), environments.client.hot channel: same as the WS connected case, relayed through server.environments.client.hot.send
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/cases/sk-idea-a-setup.sh" hot ok
POKE=/ "$B/tools/recover.sh" sveltekit ia-hot-connected / "$B/cases/steps/sk-break-load.sh" "$B/cases/steps/sk-fix-load.sh"
```

## cases/sk-idea-a-setup.sh
```bash
#!/usr/bin/env bash
# usage (called by the idea-a cases): writes the relay experiment into the sveltekit scratch app.
#   $1 = ws | hot    (which Vite channel carries the error)
#   $2 = ok | broken (+page.server.ts load works, or throws at first boot)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
variant=$1; state=$2
"$B/tools/reset.sh" sveltekit vite >/dev/null
if [ "$variant" = hot ]; then
  send='server.environments.client.hot.send({ type: "error", err })'
else
  send='server.ws.send({ type: "error", err })'
fi
sed "s|__SEND__;|$send;|" "$B/cases/ideas/sk-relay.vite.config.ts.tpl" > "$B/sveltekit/vite.config.ts"
cp "$B/cases/ideas/sk-relay.hooks.server.ts.tpl" "$B/sveltekit/src/hooks.server.ts"
printf '%s\n' '<script lang="ts">' '	let { data } = $props();' '</script>' '<h1>Value: {data.value}</h1>' > "$B/sveltekit/src/routes/+page.svelte"
if [ "$state" = broken ]; then
  printf '%s\n' "export function load() { throw new Error('boom in +page.server.ts load (relay test)'); }" > "$B/sveltekit/src/routes/+page.server.ts"
else
  printf '%s\n' "export function load() { return { value: 'ok' }; }" > "$B/sveltekit/src/routes/+page.server.ts"
fi
```

## cases/sk-idea-a-ws-connected.sh
```bash
#!/usr/bin/env bash
# idea (a), WS channel: page loaded fine (HMR socket open); a save breaks the load; the page itself re-requests "/" (poke)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/cases/sk-idea-a-setup.sh" ws ok
POKE=/ "$B/tools/recover.sh" sveltekit ia-ws-connected / "$B/cases/steps/sk-break-load.sh" "$B/cases/steps/sk-fix-load.sh"
```

## cases/sk-idea-a-ws-first.sh
```bash
#!/usr/bin/env bash
# idea (a), WS channel: the error is present at the FIRST load, before any HMR socket exists
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
FMT=${1:-pretty}; BR=yes
"$B/cases/sk-idea-a-setup.sh" ws broken
"$B/tools/case.sh" sveltekit ia-ws-first "$FMT" / "$BR"
```

## cases/ideas/sk-relay.vite.config.ts.tpl
```bash
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';

// THROWAWAY EXPERIMENT (idea a), scratch app only: relay an SSR error to the browser
// overlay through Vite's own HMR channel. __SEND__ is replaced per variant.
const relay = {
	name: 'blastit-experiment-relay',
	configureServer(server) {
		globalThis.__relaySsrError = (error) => {
			const raw = String(error?.stack ?? error);
			console.log('[relay] raw stack line 2:', raw.split('\n')[1]);
			server.ssrFixStacktrace?.(error);
			console.log('[relay] after ssrFixStacktrace line 2:', String(error?.stack ?? '').split('\n')[1]);
			const at = String(error?.stack ?? '').match(/(src\/[^\s()]+\.(?:ts|js|svelte)):(\d+):(\d+)/);
			const file = at ? process.cwd() + '/' + at[1] : undefined;
			const err = {
				message: error.message,
				stack: String(error?.stack ?? ''),
				plugin: 'blastit-experiment-relay',
				id: file,
				loc: file ? { file, line: Number(at[2]), column: Number(at[3]) } : undefined,
			};
			console.log('[relay] sending', JSON.stringify({ message: err.message, loc: err.loc }));
			__SEND__;
		};
	},
};

export default defineConfig({ plugins: [sveltekit(), relay] });
```

## cases/ideas/sk-relay.hooks.server.ts.tpl
```bash
import type { HandleServerError } from '@sveltejs/kit';

// THROWAWAY EXPERIMENT (idea a): hand unexpected errors to the relay installed by vite.config.ts.
export const handleError: HandleServerError = ({ error }) => {
	(globalThis as { __relaySsrError?: (e: unknown) => void }).__relaySsrError?.(error);
	return { message: 'Internal Error' };
};
```

## cases/steps/sk-break-load.sh
```bash
#!/usr/bin/env bash
# one save: +page.server.ts load now throws (idea a)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
printf '%s\n' "export function load() { throw new Error('boom in +page.server.ts load (relay test)'); }" > "$B/sveltekit/src/routes/+page.server.ts"
```

## cases/steps/sk-break-ok.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
printf "export const value = ;\n" > "$B/sveltekit/src/lib/server/ok.ts"
```

## cases/steps/sk-config-touch.sh
```bash
# one save: a comment appended to vite.config.ts (the view restarts on the same URL)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
echo "// save $(date +%s%N)" >> "$B/sveltekit/vite.config.ts"
```

## cases/steps/sk-edit-page.sh
```bash
# one save: visible text change in +page.svelte (a Svelte module Vite loaded: expect HMR, same process)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
printf "<h1>Edited heading</h1>\n" > "$B/sveltekit/src/routes/+page.svelte"
```

## cases/steps/sk-fix-load.sh
```bash
#!/usr/bin/env bash
# one save: +page.server.ts load works again (idea a)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
printf '%s\n' "export function load() { return { value: 'ok' }; }" > "$B/sveltekit/src/routes/+page.server.ts"
```

## cases/steps/sk-fix-ok.sh
```bash
#!/usr/bin/env bash
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
printf "export const value = 'ok';\n" > "$B/sveltekit/src/lib/server/ok.ts"
```

## cases/steps/sk-rapid-page.sh
```bash
# ten saves to +page.svelte within about a second
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
for n in $(seq 1 10); do printf "<h1>save %s</h1>\n" "$n" > "$B/sveltekit/src/routes/+page.svelte"; done
```

## cases/sk-idea-a-hot-connected-3save.sh
```bash
#!/usr/bin/env bash
# idea (a), hot channel: break -> fix -> edit a CLIENT module (+page.svelte): does the stale overlay clear on the next HMR update?
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/cases/sk-idea-a-setup.sh" hot ok
POKE=/ "$B/tools/recover.sh" sveltekit ia-hot-3save / "$B/cases/steps/sk-break-load.sh" "$B/cases/steps/sk-fix-load.sh" "$B/cases/steps/sk-edit-page.sh"
```

