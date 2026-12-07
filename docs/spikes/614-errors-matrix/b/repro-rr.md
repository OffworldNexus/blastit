# Reproduction: rr (issue #614 matrix-b)

Every edit below is the exact file the harness ran. Tools live in `/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b/tools` (start.sh, stop.sh, tree.sh, case.sh, recover.sh, reset.sh, cdp-run.mjs). Blastit is copied to `/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b/bin/blastit` with its node shim beside it, because the boot looks for the shim next to its own executable; the worktree was not touched. Port 8190 (8191 for port-in-use). Run one case at a time: `bash cases/<name>.sh pretty` (or `json`).

## Scaffold setup
```bash
cases/rr-lib.sh
```

MISSING npx --yes create-react-router@latest rr --yes   # then: (cd rr && ./node_modules/.bin/react-router reveal entry.server)  [only for idea a]
## cases/rr-c1-action-throw.sh
```bash
#!/usr/bin/env bash
# class 1: a POST to a route whose action throws (no browser: curl -X POST, as a form would send)
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export async function action() { throw new Error("boom in React Router action"); }
export default function Home() { return <Welcome />; }
TSX
PORT=8190; tag=rr-c1-action-throw
"$B/tools/start.sh" "$B/rr" "$tag" "$FMT" "$PORT" >/dev/null
for i in $(seq 1 300); do if (exec 3<>/dev/tcp/127.0.0.1/$PORT) 2>/dev/null; then break; fi; sleep 0.2; done
curl -s -i -X POST --max-time 150 -w '\n[curl-status=%{http_code} time=%{time_total}s]\n' "http://127.0.0.1:$PORT/?index" | head -c 1200 > "$B/captures/curl-$tag-$FMT.txt"
sed -n '1,8p' "$B/captures/curl-$tag-$FMT.txt" | cut -c1-200
"$B/tools/stop.sh" "$tag"
sed 's/\x1b\[[0-9;]*m//g' "$B/captures/terminal-$tag-$FMT.txt" | head -c 4000
```

## cases/rr-c1-console-error.sh
```bash
#!/usr/bin/env bash
# class 1: console.error() inside a loader, page still renders
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export function loader() { console.error("handled error, logged by the app"); return { ok: true }; }
export default function Home() { return <Welcome />; }
TSX
"$B/tools/case.sh" rr c1-console-error "$FMT" / "$BR"
```

## cases/rr-c1-loader-throw.sh
```bash
#!/usr/bin/env bash
# class 1: a React Router loader throws (route rendered with SSR)
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export function loader() { throw new Error("boom in React Router loader"); }
export default function Home() { return <Welcome />; }
TSX
"$B/tools/case.sh" rr c1-loader-throw "$FMT" / "$BR"
```

## cases/rr-c1-render-throw.sh
```bash
#!/usr/bin/env bash
# class 1: a component throws while React Router renders it on the server
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export default function Home() { throw new Error("boom in component render"); }
TSX
"$B/tools/case.sh" rr c1-render-throw "$FMT" / "$BR"
```

## cases/rr-c1-response-404.sh
```bash
#!/usr/bin/env bash
# class 1: a deliberate 404 from a loader (throw new Response), the framework's own error page
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export function loader() { throw new Response("Deliberate 404 from loader", { status: 404 }); }
export default function Home() { return <Welcome />; }
TSX
"$B/tools/case.sh" rr c1-response-404 "$FMT" / "$BR"
```

## cases/rr-c1-unhandled-rejection.sh
```bash
#!/usr/bin/env bash
# class 1: a rejected promise nobody awaits, inside a loader
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export function loader() { Promise.reject(new Error("unawaited rejection in loader")); return null; }
export default function Home() { return <Welcome />; }
TSX
"$B/tools/case.sh" rr c1-unhandled-rejection "$FMT" / "$BR"
```

## cases/rr-c2-server-syntax-first.sh
```bash
#!/usr/bin/env bash
# class 2: a server-only module imported by a loader has a syntax error, present at first boot
set -eu
. "$(dirname "$0")/rr-lib.sh"
printf '%s\n' 'export const value = ;' > "$B/rr/app/server-bad.ts"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
import { value } from "../server-bad";
export function meta() { return [{ title: "New React Router App" }]; }
export function loader() { return { value }; }
export default function Home() { return <Welcome />; }
TSX
"$B/tools/case.sh" rr c2-server-syntax-first "$FMT" / "$BR"
```

## cases/rr-c2-viteconfig-syntax.sh
```bash
#!/usr/bin/env bash
# class 2: vite.config.ts has a syntax error
set -eu
. "$(dirname "$0")/rr-lib.sh"
printf 'export default {\n' > "$B/rr/vite.config.ts"
"$B/tools/case.sh" rr c2-viteconfig-syntax "$FMT" / "$BR"
```

## cases/rr-c3-client-syntax.sh
```bash
#!/usr/bin/env bash
# class 3: a route component has a syntax error (client and SSR both compile it)
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
const x = ;
export function meta() { return [{ title: "New React Router App" }]; }
export default function Home() { return <Welcome />; }
TSX
"$B/tools/case.sh" rr c3-client-syntax "$FMT" / "$BR"
```

## cases/rr-c3-tailwind-bad-apply.sh
```bash
#!/usr/bin/env bash
# class 3: a Tailwind rule that names a utility that does not exist (@apply) in the CSS the root imports
set -eu
. "$(dirname "$0")/rr-lib.sh"
{ printf '%s\n' '.broken-test { @apply no-such-utility-xyz; }'; cat "$B/pristine/rr/app/app.css"; } > "$B/rr/app/app.css"
"$B/tools/case.sh" rr c3-tailwind-bad-apply "$FMT" / "$BR"
```

## cases/rr-c4-hang.sh
```bash
#!/usr/bin/env bash
# class 4: a loader never resolves; how long the client waits and what it gets (curl only)
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export function loader() { return new Promise(() => {}); }
export default function Home() { return <Welcome />; }
TSX
"$B/tools/case.sh" rr c4-hang "$FMT" / no
```

## cases/rr-c4-segv.sh
```bash
#!/usr/bin/env bash
# class 4: the view process is killed with SIGSEGV from inside a loader
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export function loader() { process.kill(process.pid, "SIGSEGV"); return null; }
export default function Home() { return <Welcome />; }
TSX
EXTRA_CURLS=2 "$B/tools/case.sh" rr c4-segv "$FMT" / no
```

## cases/rr-c5-config-restart.sh
```bash
#!/usr/bin/env bash
# class 5: a vite.config.ts save (the view restarts on the same URL), browser open, one save per step
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/tools/reset.sh" rr vite >/dev/null
"$B/tools/recover.sh" rr c5-config-restart / "$B/cases/steps/rr-config-touch.sh" "$B/cases/steps/rr-config-touch.sh"
```

## cases/rr-c6-egress.sh
```bash
#!/usr/bin/env bash
# class 6: an outbound fetch from a loader to a local port nothing listens on (no egress grant)
set -eu
. "$(dirname "$0")/rr-lib.sh"
write_home <<'TSX'
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export async function loader() { const r = await fetch("http://127.0.0.1:8999/"); return { status: r.status }; }
export default function Home() { return <Welcome />; }
TSX
"$B/tools/case.sh" rr c6-egress "$FMT" / "$BR"
```

## cases/rr-idea-a-setup.sh
```bash
#!/usr/bin/env bash
# usage (called by the RR idea-a case): writes the relay experiment into the React Router scratch app.
#   $1 = ws | hot    (which Vite channel carries the error)
#   $2 = ok | broken (loader works, or throws at first boot)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
variant=$1; state=$2
"$B/tools/reset.sh" rr vite >/dev/null
if [ "$variant" = hot ]; then
  send='server.environments.client.hot.send({ type: "error", err })'
else
  send='server.ws.send({ type: "error", err })'
fi
sed "s|__SEND__;|$send;|" "$B/cases/ideas/rr-relay.vite.config.ts.tpl" > "$B/rr/vite.config.ts"
cp "$B/cases/ideas/rr-entry.server.tsx.tpl" "$B/rr/app/entry.server.tsx"
cat "$B/cases/ideas/rr-entry-handleerror.tsx.txt" >> "$B/rr/app/entry.server.tsx"
if [ "$state" = broken ]; then
  cp "$B/cases/ideas/rr-home-broken.tsx" "$B/rr/app/routes/home.tsx"
else
  cp "$B/cases/ideas/rr-home-ok.tsx" "$B/rr/app/routes/home.tsx"
fi
```

## cases/rr-idea-a-ws-connected.sh
```bash
#!/usr/bin/env bash
# idea (a) on React Router, WS channel: page loaded (socket open); save breaks the loader; the page re-requests "/" (poke); then fix (poke)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/cases/rr-idea-a-setup.sh" ws ok
POKE=/ "$B/tools/recover.sh" rr ia-ws-connected / "$B/cases/steps/rr-break-loader.sh" "$B/cases/steps/rr-fix-loader.sh"
```

## cases/rr-idea-a-ws-first.sh
```bash
#!/usr/bin/env bash
# idea (a) on React Router, WS channel: error present at the FIRST load (no socket yet)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
"$B/cases/rr-idea-a-setup.sh" ws broken
"$B/tools/case.sh" rr ia-ws-first pretty / yes
```

## cases/rr-idea-a-setup.sh
```bash
#!/usr/bin/env bash
# usage (called by the RR idea-a case): writes the relay experiment into the React Router scratch app.
#   $1 = ws | hot    (which Vite channel carries the error)
#   $2 = ok | broken (loader works, or throws at first boot)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
variant=$1; state=$2
"$B/tools/reset.sh" rr vite >/dev/null
if [ "$variant" = hot ]; then
  send='server.environments.client.hot.send({ type: "error", err })'
else
  send='server.ws.send({ type: "error", err })'
fi
sed "s|__SEND__;|$send;|" "$B/cases/ideas/rr-relay.vite.config.ts.tpl" > "$B/rr/vite.config.ts"
cp "$B/cases/ideas/rr-entry.server.tsx.tpl" "$B/rr/app/entry.server.tsx"
cat "$B/cases/ideas/rr-entry-handleerror.tsx.txt" >> "$B/rr/app/entry.server.tsx"
if [ "$state" = broken ]; then
  cp "$B/cases/ideas/rr-home-broken.tsx" "$B/rr/app/routes/home.tsx"
else
  cp "$B/cases/ideas/rr-home-ok.tsx" "$B/rr/app/routes/home.tsx"
fi
```

## cases/ideas/rr-relay.vite.config.ts.tpl
```bash
import { reactRouter } from "@react-router/dev/vite";
import tailwindcss from "@tailwindcss/vite";
import { defineConfig } from "vite";

// THROWAWAY EXPERIMENT (idea a), scratch app only: relay an SSR error to the browser overlay
// through Vite's own HMR channel. __SEND__ is replaced per variant (same relay as the SvelteKit case).
const relay = {
  name: "blastit-experiment-relay",
  configureServer(server: any) {
    (globalThis as any).__relaySsrError = (error: any) => {
      const raw = String(error?.stack ?? error);
      console.log("[relay] raw stack line 2:", raw.split("\n")[1]);
      server.ssrFixStacktrace?.(error);
      console.log("[relay] after ssrFixStacktrace line 2:", String(error?.stack ?? "").split("\n")[1]);
      const at = String(error?.stack ?? "").match(/(app\/[^\s()]+\.(?:ts|tsx|js|css)):(\d+):(\d+)/);
      const file = at ? process.cwd() + "/" + at[1] : undefined;
      const err = {
        message: error.message,
        stack: String(error?.stack ?? ""),
        plugin: "blastit-experiment-relay",
        id: file,
        loc: file ? { file, line: Number(at![2]), column: Number(at![3]) } : undefined,
      };
      console.log("[relay] sending", JSON.stringify({ message: err.message, loc: err.loc }));
      __SEND__;
    };
  },
};

export default defineConfig({
  plugins: [tailwindcss(), reactRouter(), relay],
  resolve: { tsconfigPaths: true },
});
```

## cases/ideas/rr-entry-handleerror.tsx.txt
```bash

// THROWAWAY EXPERIMENT (idea a): React Router calls this for unexpected server errors.
// It logs the error like the default does, then hands it to the relay installed by vite.config.ts.
export function handleError(error: unknown) {
  console.error(error);
  (globalThis as { __relaySsrError?: (e: unknown) => void }).__relaySsrError?.(error);
}
```

## cases/ideas/rr-home-ok.tsx
```bash
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export function loader() { return { value: "ok" }; }
export default function Home() { return <Welcome />; }
```

## cases/ideas/rr-home-broken.tsx
```bash
import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export function loader() { throw new Error("boom in React Router loader (relay test)"); }
export default function Home() { return <Welcome />; }
```

## cases/steps/rr-break-loader.sh
```bash
#!/usr/bin/env bash
# one save: the React Router loader now throws (idea a)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
cp "$B/cases/ideas/rr-home-broken.tsx" "$B/rr/app/routes/home.tsx"
```

## cases/steps/rr-config-touch.sh
```bash
#!/usr/bin/env bash
# one save: a comment appended to rr/vite.config.ts (the view restarts on the same URL)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
echo "// save $(date +%s%N)" >> "$B/rr/vite.config.ts"
```

## cases/steps/rr-fix-loader.sh
```bash
#!/usr/bin/env bash
# one save: the React Router loader works again (idea a)
set -eu
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
cp "$B/cases/ideas/rr-home-ok.tsx" "$B/rr/app/routes/home.tsx"
```

