# #614 "Exceptions in dev": matrix-b results (investigation only, no product code changed)

Date: 2026-12-07. Blastit 0.2.1 (debug build from worktree `614-errors-matrix`, copied to `matrix-b/bin/blastit` with the node shim beside it, because the boot looks for the shim next to its own executable). Node 26.14.0. Vite 8.4.1 in all three apps. Chrome 158 headless, driven over CDP by `tools/cdp-run.mjs`.

Scaffolds: `vanilla` (`npm create vite@latest`, vanilla template), `sveltekit` (`npx sv create`, minimal, TS, Kit 3), `rr` (`create-react-router --yes`, React Router 8.5.3). The Vite react-ts and svelte templates were **not run**: they are client-only, so the SSR classes do not apply, and the client path is covered by `vanilla`.

Conventions
- Terminal pretty = `NO_COLOR=1`, stdout+stderr to a file. Terminal json = `BLASTIT_LOG_FORMAT=json`. Files: `captures/terminal-<tag>-{pretty,json}.txt`, where `<tag>` is the case name (`sveltekit-k-c1-load-throw`, `rr-c1-loader-throw`, `vanilla-v-c2-viteconfig-syntax`, ...).
- Browser = `captures/browser-<name>.json` (status, DOM text, overlay text, console, exceptions, screenshot path). Shots are in `shots/`.
- curl = `captures/curl-<tag>-<fmt>.txt` (first request, as a developer sees it).
- Process tree = `tools/tree.sh` output, also in the run logs. PIDs are of the blastit that run.
- Captures are flat under `matrix-b/captures/`, not per scaffold as the brief asked. Each scaffold's `repro.md` lists its cases.
- verdict: **yes** = file, line, exception class and message, and a source-mapped stack in the terminal; **partial** = some of those; **no** = none, or only an event line.
- JSON column: JSON runs were done for these cases only: vanilla c1, c2 (both configs), c2 missing dep, c3 (all three), c4 timer, c6 (all three); sveltekit load-throw, server-syntax-first, exit1, uncaught-timer, egress, client-syntax; rr loader-throw, action-throw, server-syntax-first, client-syntax, segv, egress. Everywhere else the JSON cell says `same` (not re-run; the JSON form is one event per line) or `not run`. For client-side cases the JSON run had no browser, so Vite never requested the module; only the pretty run has the browser result.

Ports: all runs on 8190 (8191 for port-in-use). Other agents were using 8080 and the user's Chrome on 9222, so I left those alone.

---

## 1. vanilla (plain Vite, no SSR, `view site "/*"`, no entrypoint)

| case | terminal pretty | terminal json | browser | process tree | verdict |
|---|---|---|---|---|---|
| boot, happy path (control) | `ready serving routes=1`, `vite starting in the view`, `blastit view: vite dev server in the view; no entry: Vite answers every request`, then one `request` line per asset | same, as events | 200, "Get started", no overlay (`van-happy-before.png`) | one view pid, unchanged | n/a (control) |
| c1 plugin throws in `transformIndexHtml` | `blastit view: stream 1 failed: Error: boom from plugin transformIndexHtml`, then `GET / → site 500`; repeated per request | `{"event":"app.output","line":"blastit view: stream 1 failed: Error: boom from plugin transformIndexHtml"}` | status 500, `text/plain`, body `blastit dev: Vite could not transform this request (Error); the error is in this terminal.`, no overlay (`vanilla-v-c1-plugin-index-before.png`) | same pid across 3 requests | **partial**: message only; no plugin name, file, line or stack; body points to the terminal |
| c2 `vite.config.js` syntax error | `failed to load config from …/vite.config.js`, `blastit view: vite did not start: Build failed with 1 error:` (**the error text is cut off here**), `process.exited status=1`, `GET / → 502 view_died` | same two lines; detail missing | 502 `bad gateway` (text/plain), no overlay | **new view per request**: pids 2415643 → 2416458 → 2416757 | **no**: file yes, message and line lost |
| c2 `vite.config.js` throws at top level | `blastit view: vite did not start: boom at vite.config top level`, `502 view_died`, respawn per request | same | 502 `bad gateway` | respawn per request | **partial**: message and file, no line; restart loop |
| c2 missing package `import 'nope-pkg'` in client `main.js` | `1:13:32 PM [vite] (client) Pre-transform error: Failed to resolve import "nope-pkg" from "src/main.js". Does the file exist?`, `Plugin: vite:import-analysis`, `File: …/src/main.js:1:…` | same lines as events | overlay **yes**: `[plugin:vite:import-analysis] Failed to resolve import "nope-pkg" from "src/main.js"` with file and position, plus code frame text (`vanilla-v-c2-missing-dep-before.png`) | same pid | **yes** for a client module (file, line, message, fix hint "Does the file exist?") |
| c3 client module has a **syntax error** (`const broken = ;`), present at first boot | `1:13:41 PM [vite] (client) [Unhandled error] SyntaxError: Unexpected token ';'` and nothing else; printed when the browser's socket opened | one `app.output` event with the same line | **no overlay**, blank `#app`, console `SyntaxError: Unexpected token ';'` (`vanilla-v-c3-client-syntax-first-before.png`, blank) | same pid | **no**: message only, no file, no line, no overlay. Surprise, see §4 |
| c3 client module imports a missing file | `Pre-transform error: Failed to resolve import "./nope.js" from "src/main.js"`, `Plugin: vite:import-analysis`, `File: …/src/main.js:1:22` | same | overlay **yes** with file and position | same pid | **yes** |
| c3 CSS imports a missing file (`@import "./nope.css"`) | `Unable to resolve @import "./nope.css" from …/src`, `Pre-transform error: [postcss] ENOENT: … open './nope.css'` | same | overlay **yes**, `[plugin:vite:css] [postcss] ENOENT … style.css:undefined:null` | same pid | **partial**: file yes, line is `undefined` |
| c4 plugin's `transformIndexHtml` never resolves (hang) | `GET / → site 504 timeout 122838.6ms`, nothing else | not run | 504 `gateway timeout` after 122.8 s (curl) | same pid | **no**: timeout visible, cause not |
| c4 timer throws outside any request (scheduled from `configureServer`) | full Node crash: `file:///…/node_modules/.vite-temp/vite.config.js.timestamp-….mjs:6`, the throw line, caret, `Error: boom from a timer, no request`, 3 stack frames, `process.exited status=1` | each stack line is an event | page loads once (200), then the next request gets 502 | **respawn per request**, and the timer re-arms each time | **partial**: class, message, line and stack yes, but the file is Vite's temp copy, not `vite.config.js` |
| c5 save to `vite.config.js` (two saves) | `dev.reload reason=loaded files=1`, later `process.retired reason=reload`, then `process.exited signal=9`; no new view until the next request | not run | page unchanged, no overlay | pid retired ~7 s after the second save; no restart message | **partial**: restart happens on the same URL, lazily, with no message |
| c5 save to a module Vite loaded (control, `src/main.js` text) | `dev.reload reason=hot files=1` | same | body became "Get started EDITED" (`vanilla-v-c5-edit-module-hmr`) | **same pid** | n/a (control, HMR works) |
| c5 ten saves within a second | one `dev.reload reason=hot files=1` | same | page correct | same pid | **yes**: coalesced |
| c5 `blastit dev --no-reload` plus one module save | `ready serving` with no `reload 1 directory` line; **no** `dev.reload` | same | page **did not update**: Vite's own HMR is also off | same pid | n/a: documented ("nothing is watched"); the page not updating is not announced |
| c5 file watcher unavailable | not provoked (no safe way here) | | | | **not reproduced** |
| c6 Blastfile missing its closing brace | `blastit dev: manifest ./Blastfile: 2:1: the block opened on line 1 is not closed before the end of the file` | (json run: same text) | never listens | n/a | **yes** (file, line, column, message) |
| c6 unknown directive `frobnicate` | `blastit dev: manifest ./Blastfile: 1:1: \`frobnicate\` is not a keyword; the sections are \`app\`, \`entrypoint\`, \`postgres\`, \`trait\`, \`view\`, \`static\`` | same | never listens | n/a | **yes**, with the list of valid sections |
| c6 `entrypoint node "nope.mjs"` where the file is missing | `blastit view: vite dev server in the view; the entry loads on the first request Vite passes on` and **nothing about the missing file** | same | `/` answers 200 from Vite | same pid | **no**: silent until a non-Vite path is requested (not tested further) |
| c6 port already in use (holder on 8191) | `ERROR app.output stderr binding 127.0.0.1:8191: Address already in use (os error 98)`; blastit exits | | no listener | n/a | **partial**: cause yes; logged as `app.output` (wrong category); no hint |
| c6 running without privileges | banner `Not a sandbox. Production blastit refuses to run like this.` on every `blastit dev` boot | | | | (notice present) |

---

## 2. sveltekit (Kit 3, Vite 8, `entrypoint vite`, `view site "/*"`)

Boot is slow on the first request: 2 s to 19 s in these runs, because Vite starts in the view on that request. The baseline (`/`) renders "Welcome to SvelteKit".

Note on the scaffold: this Kit 3 template aliases `#lib/*` and refuses `$lib`. A `$lib` import gives `module_removed_lib`, shown clearly in terminal and overlay. My first version of two cases used `$lib` by mistake; they were re-run with `#lib`.

| case | terminal pretty | terminal json | browser | process tree | verdict |
|---|---|---|---|---|---|
| baseline | `vite starting in the view`, `Vite answers every request` | same | 200, "Welcome to SvelteKit" (`sveltekit-k-baseline-before.png`) | one pid | n/a (control) |
| c1 `+page.server.ts` load throws | `Error: boom in +page.server.ts load`, `at load (src/routes/+page.server.ts:2:8)`, `500 GET /` (Kit's own log line), `request GET / → 500` | the same lines as events | 500, `title ""`, body `500 Internal Error`, no overlay (`sveltekit-k-c1-load-throw-before.png`) | same pid | **yes** in the terminal (class, message, file:line, source-mapped stack). Browser shows no detail; no fix hint |
| c1 `+server.ts` GET throws (`/api/boom`) | `Error: boom in +server.ts GET`, `at GET (src/routes/api/boom/+server.ts:2:8)`, `500 GET /api/boom` | same | curl 500 `application/json` `{"status":500,"message":"Internal Error"}` | same pid | **yes** (terminal); JSON body hides the message by design |
| c1 `hooks.server.ts` `handle` throws | `Error: boom in hooks.server.ts handle`, `at Object.handle (src/hooks.server.ts:2:8)` | same | 500, title "Internal Error", body `500 Internal Error` (`…-hooks-throw-before.png`) | same pid, every request | **yes** (terminal) |
| c1 deliberate `error(404, …)` from a load | `404 GET /` only (no message, no stack; this is an expected error) | | 404, body `404 Deliberate 404 from load` (framework page) | same pid | n/a (intended); the message reaches the page |
| c1 `console.error()` in a load | `handled error, logged by the app` (the app's text, no location), page 200 | same | page renders "Welcome" (`…-console-error-before.png`) | same pid | **yes** as far as the app logged it |
| c1 unawaited rejection in a load | Node crash: `+page.server.ts:2`, the `Promise.reject` line, caret, `Error: unawaited rejection in load`, Kit's stack frames | each stack line an event | first curl 502 `bad gateway` after 19 s; browser `bad gateway` | **view killed**; next request spawns a new pid | **yes** in the terminal (file:line and stack); the browser gets a 502 with no hint |
| c1 streamed promise rejects after streaming started | `Error: late rejection, after streaming started`, `at Timeout.eval (src/routes/+page.server.ts:2:68)`, once per request | same | page still renders "Welcome"; browser exception `Object`; client console `[vite] (client) [Unhandled rejection] Unknown Error: Internal Error` | same pid | **partial**: stack yes, but the client side is a useless generic line |
| c2 server-only module (`src/lib/server/bad.ts`) has a syntax error, present at first boot | `Internal server error: Transform failed with 1 error:`, `[PARSE_ERROR] Unexpected token`, `╭─[ src/lib/server/bad.ts:1:22 ]`, code line and caret, `Plugin: vite:oxc`, `File: …/src/lib/server/bad.ts` | same, one line per event | overlay **yes**, same text, file and position (`sveltekit-k-c2-server-syntax-first-before.png`) | same pid | **yes** |
| c2 **broken save** while serving, then fixed by a second save (page reloaded after each) | after break: `dev.reload reason=hot files=1`, then the same PARSE_ERROR block with file:line and caret | same | after break + reload: 500 `Internal Error`, no overlay on a fresh load; after fix + reload: "Value: ok" | same pid | **yes**: terminal gives the error; recovery needs a reload. `sveltekit-k-c2-server-broken-save-after{1,2}.png` |
| c2 `vite.config.ts` syntax error | `failed to load config from …/vite.config.ts`, `Build failed with 1 error:` (**cut off**), `process.exited status=1`, `502 view_died` | same | 502 `bad gateway`, no overlay | **new pid per request** | **no** |
| c2 `vite.config.ts` throws at top level | `blastit view: vite did not start: boom at vite.config.ts top level`, `502 view_died` | same | 502 `bad gateway` | respawn per request | **partial**: message yes, no line |
| c2 server load imports a missing package `nope-pkg` | `Internal server error: Cannot find module 'nope-pkg' imported from '…/src/routes/+page.server.ts'`, then 10+ stack frames **inside Vite's node_modules** | same | overlay **yes** with the same message and file (`sveltekit-k-c2-missing-dep-before.png`) | same pid | **partial**: file yes, line no; the first frames are Vite's |
| c3 component script has a syntax error (`let x = ;`) | `Internal server error: …/src/routes/+page.svelte:2:9 Unexpected token`, `https://svelte.dev/e/js_parse_error`, `Plugin: vite-plugin-svelte:compile`, `File:` line, code frame | same | overlay **yes**: `+page.svelte:2:9`, code frame (`sveltekit-k-c3-client-syntax-before.png`) | same pid | **yes** |
| c3 TypeScript type error in a server module (`const n: number = 'x'`) | nothing (page 200) | nothing | "Welcome" renders, no overlay | same pid | **no** (silent by design: Vite does not type-check; `svelte-check` would catch it) |
| c3 Svelte compile error (unclosed `{#if}`) in a component | `Internal server error: …/src/routes/+page.svelte:1:0 Block was left open`, code frame | same | overlay **yes**: `block_unclosed`, file, code frame (`sveltekit-k-c3-svelte-compile-before.png`) | same pid | **yes** |
| c4 load does `process.kill(process.pid, 'SIGSEGV')` | `process.exited … signal=11`, `GET / → 502 view_died`; **no line of app output** | `"signal":11` in the exit event | 502 `bad gateway` (first request 14 s) | **pid per request** (2598434 → 2602124 → 2606746) | **no**: the crash cause is not printed; only a signal |
| c4 `process.abort()` in a load | `----- Native stack trace -----` (node internals), `JavaScript stack trace … [eval] (:6:10)`, `process.exited signal=6`, 502 | the stack lines as events | 502 `bad gateway` | respawn per request | **no**: the app's frame is not in the stack |
| c4 `process.exit(1)` in a load, five requests | **no message**: only `process.exited status=1` and `GET / → 502 view_died` per request | same | 502 `bad gateway` for all five (`extra curl 1–4` status 502) | **pid changes on every request** (4 restarts for 5 requests) | **no**: restart loop with no cause, unbounded |
| c4 load never resolves (hang) | `GET / → site 504 timeout 121837.3ms` only | the request event | curl 504 `gateway timeout` after 121.8 s | same pid until the timeout | **no**: timeout visible, cause not |
| c4 timer at module top level throws after 1.5 s (outside any request) | `+page.server.ts:1:26` with the throw line and caret, `Error: boom from a timer outside any request`, Kit/Node stack frames, process exit | the stack lines as events | 200 first, then 500 page | respawn; the top-level timer re-arms on each respawn | **yes** (file:line, class, message, stack); repeats |
| c5 `vite.config.ts` save (two saves), browser open | `dev.reload reason=loaded files=1`, then `Error: listen EPERM: operation not permitted ::1:5173`, `process.retired reason=reload`, `process.exited signal=9`, then the **new view's HMR socket refused with `no upgrade export … refused with 403` once a second for ~6 s** | same events | page still shows "Welcome"; no overlay | 3 pids: 2639168 → 2640848 → 2641687 | **partial**: restart yes; the EPERM and the 403 storm look like errors and are not explained |
| c5 ten saves to `+page.svelte` within a second | `dev.reload reason=hot files=1` once | same | last save shown ("save 10") | same pid | **yes**: coalesced |
| c5 one save to `+page.svelte` (control) | `dev.reload reason=hot files=1` | same | body "Edited heading" (`sveltekit-k-c5-edit-page-after1.png`) | same pid | n/a (control) |
| c5 watcher unavailable | not provoked | | | | **not reproduced** |
| c6 outbound fetch to `127.0.0.1:8999` from a load (nothing listening) | `TypeError: fetch failed`, `Error: connect EPERM 127.0.0.1:8999 - Local`, `500 GET /` | same | 500 `Internal Error` | same pid | **partial**: the cause is visible (`EPERM`), but nothing names the missing egress grant |
| c6 bad port (9) | `Error: bad port` (fetch's own refusal, not Blastit's) | | | | not a Blastit denial; re-run on 8999 |
| c6 Blastfile syntax, port in use, missing entry | same parser and listener as `vanilla` (§1) | | | | see §1 |

---

## 3. rr (React Router 8, Vite 8, `entrypoint vite`, `view site "/*"`)

Baseline: first request 200, title "New React Router App", body "What's next? React Router Docs Join Discord".

| case | terminal pretty | terminal json | browser | process tree | verdict |
|---|---|---|---|---|---|
| c1 loader throws | `Error: boom in React Router loader`, `at loader (…/rr/app/routes/home.tsx:3:34)`, then `at callRouteHandler …` and router frames, `GET / → 500` | the stack lines as events | 500 `text/html`; the body is React Router's **dev ErrorBoundary**: `Oops! boom in React Router loader Error: boom in React Router loader at loader (…home.tsx:3:34) …` (stack in the page) | same pid | **yes**: terminal and browser both show class, message, file:line and stack |
| c1 component throws while rendering on the server | `Error: boom in component render`, `at Home (…/home.tsx:3:40)`, react-dom frames | same | 500, dev ErrorBoundary page with the message and stack in the body | same pid | **yes** |
| c1 route `action` throws (POST `/?index`) | `Error: boom in React Router action`, `at action (…/home.tsx:3:40)`, router frames | same | curl 500 `text/html` (error page) | same pid | **yes** |
| c1 `throw new Response(…, {status: 404})` from a loader | `GET / → 404` only (no message, expected) | | 404, body "404 The requested page could not be found." | same pid | n/a (intended) |
| c1 `console.error()` in a loader | `handled error, logged by the app` (two requests) | same | page renders normally | same pid | **yes** as far as the app logged it |
| c1 unawaited rejection in a loader | `home.tsx:3`, the `Promise.reject` line, caret, `Error: unawaited rejection in loader`, `at loader (…home.tsx:3:43)` | stack lines as events | first request 200 (the page renders), crash surfaces later | view killed; next request spawns | **yes** in the terminal (crash log with file:line); the browser's first page looked fine |
| c2 server module (`app/server-bad.ts`) has a syntax error, present at boot | `[vite] Internal server error: Transform failed with 1 error:`, `[PARSE_ERROR] Unexpected token`, `╭─[ app/server-bad.ts:1:22 ]`, caret | same | overlay **yes**, same text and file (`rr-c2-server-syntax-first-before.png`) | same pid | **yes** |
| c2 `vite.config.ts` syntax error | `failed to load config from …/rr/vite.config.ts`, `Build failed with 1 error:` (**cut off**), `502 view_died` | same | 502 `bad gateway` | respawn per request | **no** |
| c3 route component has a syntax error (`const x = ;`) | `[vite] Internal server error: Transform failed …`, `╭─[ app/routes/home.tsx:2:11 ]`, caret | same | overlay **yes** (`rr-c3-client-syntax-before.png`) | same pid | **yes** |
| c3 Tailwind `@apply no-such-utility-xyz` in `app.css` | `[vite] Internal server error: Cannot apply unknown utility class \`no-such-utility-xyz\``, `Plugin: @tailwindcss/vite:generate:serve`, the file | | overlay **yes**, with `app.css` (`rr-c3-tailwind-bad-apply-before.png`) | same pid | **yes** (file; the line is in the overlay code frame) |
| c4 loader does `process.kill(process.pid,'SIGSEGV')` | `process.exited signal=11`, `GET / → 502 view_died`, no app output | `"signal":11` | 502 `bad gateway` (first request 12 s), 2 extra curls 502 | **pid per request** | **no**: signal only |
| c4 loader never resolves | `GET / → 504 timeout 122902.5ms` only | | curl 504 `gateway timeout` after 122.9 s | same pid until timeout | **no** |
| c5 `vite.config.ts` save (two saves) | `dev.reload reason=loaded`, `process.retired reason=reload`, `process.exited signal=9`; **no** EPERM, no 403 storm | same | page unchanged (no overlay) | pid changes once, lazily | **partial**: restart yes; silent |
| c6 outbound fetch from a loader to `127.0.0.1:8999` | `[TypeError: fetch failed] { [cause]: Error: connect EPERM 127.0.0.1:8999 - Local … }` with Node frames | same | dev page "Oops! fetch failed TypeError: fetch failed" | same pid | **partial**: `EPERM` visible; nothing names the egress grant |

Not done for rr: the streamed/deferred rejection case (the `defer` API was not used), and the loader-side `hot` rapid-saves case. Both are the same paths as sveltekit §2.

---

## 4. Ideas (a) and (b)

### (a) Relay an SSR error to the browser overlay through Vite's HMR channel

Implementation (throwaway, scratch apps only): `cases/ideas/sk-relay.vite.config.ts.tpl` (a plugin whose `configureServer` keeps `server`, sets `globalThis.__relaySsrError`, builds `{type:'error', err:{message, stack, plugin, id, loc}}` from the first `src/…:line:col` frame, and calls either `server.ws.send` or `server.environments.client.hot.send`) plus `cases/ideas/sk-relay.hooks.server.ts.tpl` (SvelteKit `handleError` calls the relay). For React Router: `cases/ideas/rr-relay.vite.config.ts.tpl` plus `handleError` appended to `app/entry.server.tsx` (`cases/ideas/rr-entry-handleerror.tsx.txt`), created by `react-router reveal entry.server`.

| question | SvelteKit | React Router |
|---|---|---|
| overlay appears in the browser (ws.send) | **yes**: `[plugin:blastit-experiment-relay] boom in +page.server.ts load (relay test) … +page.server.ts:1:32` plus stack (`sveltekit-ia-ws-connected-after1.png`) | **yes**: same shape (`rr-ia-ws-connected-after1.png`) |
| same with `server.environments.client.hot.send` | **yes** (`sveltekit-ia-hot-3save-after1.png`) | not run (ws variant only) |
| appears on the **first** load, before a socket exists | **yes, but unexplained**: the relay fired twice (curl at 10.5 s, browser at 11.8 s) before the HMR socket opened at 12.3 s, and the overlay was present in the first browser snapshot. The first 1600 captured bytes of the Kit 500 HTML contain no `@vite/client` (the capture is truncated, so this is weak), so either the socket came from a page that does, or Vite replays the last error to a new client. Not isolated. | **yes**, same unexplained replay; additionally the overlay message contains `(The stacktrace appears to be already rewritten … passed to vite.ssrFixStacktrace. This may cause incorrect stacktraces.)` |
| does it need a connected page | in the connected runs the overlay appeared after the page's own poke (`fetch('/')` from the page); three runs. The no-socket case also showed it (above), so the requirement is not established | same |
| clears when the error is fixed | **no**: after the server-only fix the overlay stays (`after2` still shows it). It clears only on the next **client** HMR update (`sveltekit-ia-hot-3save-after3.png`: overlay gone after editing `+page.svelte`) | **yes** after the fix, because the fix edited a client route module (`rr-ia-ws-connected-after2`). The rule is the same: a client HMR update clears it |
| file, line, message, source-mapped stack in the overlay | file:line and the message: yes. A code frame is **not** shown (we did not compute one). The stack is the Kit/RR-mapped one | file:line and message: yes; no code frame |
| is `ssrFixStacktrace` needed for source maps | **not needed here**: the raw stack already reads `at load (src/routes/+page.server.ts:1:32)`, and the call left it unchanged (logged before and after) | **harmful**: the call makes Vite warn that the stack was already rewritten, and that warning is pasted into the overlay message. Do not call it for RR |
| terminal also shows it | yes, via the relay's own `console.log` lines (`[relay] sending …`), on stdout at INFO level | same |

### (b) A Blastit-served dev error page

Measured by curl and the browser; Blastit serves the framework's body unchanged when the view produces one.

| source of the 500 | status / type | body | stack in body? |
|---|---|---|---|
| SvelteKit, load throws (`k-c1-load-throw`) | 500, `text/html`, `x-sveltekit-page: true` | browser shows only `500 Internal Error` | **no** |
| SvelteKit, `+server.ts` throws | 500, `application/json` | `{"status":500,"message":"Internal Error"}` | no |
| SvelteKit, `error(404)` deliberate | 404, `text/html` | `404 Deliberate 404 from load` | n/a (intended) |
| SvelteKit, SSR module transform/import error | 500 | overlay on a connected page (not in the body) | file:line in the overlay |
| React Router, loader/render/action throws | 500, `text/html` (dev ErrorBoundary) | `Oops! <message> Error: <message> at loader (…home.tsx:3:34) …` | **yes** (dev only) |
| Vite plugin throws in `transformIndexHtml` (Blastit's own message) | 500, `text/plain` | `blastit dev: Vite could not transform this request (Error); the error is in this terminal.` | no |
| view died (SIGSEGV, exit, config error) | 502, `text/plain` | `bad gateway` | no |
| hang | 504, `text/plain` | `gateway timeout` | no |
| websocket with no upgrade export | 403 | `blastit view: no upgrade export …` (terminal only) | no |

Answer: Kit ships no dev error page for unexpected load errors (its 500 is generic); React Router ships one that includes the stack. Blastit's own bodies are plain text with no stack; the stack exists only in the terminal. A Blastit-served page could carry the same stack by reading the view's error, but it would have to be a new, deliberately dev-only response, and it is not needed for React Router.

---

## 5. Surprises

1. **Vite already overlays SSR import and parse errors**, through its own SSR error path: a missing `nope-pkg` in a server load and a `+page.server.ts` import of a broken `.ts` both appear in the browser overlay. Runtime throws inside `load()` do **not** (SvelteKit shows `500 Internal Error`). So "the overlay for SSR errors" is half there already. (SvelteKit and React Router.)
2. **A client-side syntax error in a plain module gets no overlay and no location** (vanilla `let`/`const` typo: only `[vite] (client) [Unhandled error] SyntaxError: Unexpected token ';'` in the terminal, blank page). A missing import gets the overlay. The two look alike to a developer and behave differently.
3. **A broken `vite.config` gives a 502 for every request and respawns the view each time**, and the terminal line truncates at `Build failed with 1 error:`. The file and the message are both lost.
4. **Hard process death prints nothing useful**: SIGSEGV prints `signal=11`, `exit(1)` prints `status=1`, `process.abort()` prints a native stack with no app frame. Every request respawns (4 restarts for 5 requests with `exit(1)`), with no backoff and no cap message.
5. **Config change in SvelteKit** makes Vite try to listen on `::1:5173` inside the view (`listen EPERM`), and the new view's HMR websocket is refused with `403 no upgrade export` once per second for about 6 seconds. Neither line says it is harmless.
6. **`--no-reload` also turns off Vite's own HMR** (measured on vanilla only; the page does not update). The docs say "nothing is watched", which is accurate but the page silently going stale is not announced.
7. **A missing `entrypoint node` file produces no boot message**; Vite answers `/` and nothing says the entry is gone.
8. **Port in use** is a raw OS error on an `ERROR app.output` line (wrong category, no hint).
9. **Stale overlay**: after a relayed server error is fixed, the overlay stays until a client HMR update or a manual dismiss.
10. **`ssrFixStacktrace` on React Router stacks** prints a Vite warning into the overlay message.
11. **Log noise**: `vite starting in the view` is logged at WARN, and every asset is one INFO `request` line (about 16 per page load).
12. **Stack paths point at Vite's temp copy** for config-file exceptions (`node_modules/.vite-temp/vite.config.js.timestamp-….mjs`), not at `vite.config.js`.
13. **Timestamps**: the pretty log is UTC with no zone marker (`12:05` while the machine shows `13:05`).
14. **Egress denial** surfaces as `connect EPERM 127.0.0.1:8999` with no reference to the Blastfile's egress grant.
15. **`process.cap estimate_bytes`** reached 1.88 GB on a SvelteKit request (`k-c1-error-404`) and 1.05 GB on a hang: the scheduler's memory estimate is large and unexplained in the log.
16. **Scaffold aliases**: the Kit 3 template uses `#lib`, and `$lib` is refused with an overlay that is actually clear (`module_removed_lib`, file, frame).
17. **Config reload event names**: `dev.reload reason=loaded` for config files, `reason=hot` for modules, and `process.retired reason=reload` with a SIGKILL 1–7 s later.

---

## 6. Reproduction

Setup (once; the `sveltekit`/`rr` scaffolds are in `matrix-b/`):

```bash
B=/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b
W=/home/remy/offworld-nexus/blastit/.worktrees/614-errors-matrix
mkdir -p $B/bin && cp $W/target/debug/blastit $B/bin/blastit && cp $W/target/node-shim/libblastit_node-x86_64-gnu.node $B/bin/
cd $B && npm create vite@latest vanilla -- --template vanilla --no-interactive && (cd vanilla && npm install)
npx --yes sv@latest create sveltekit --template minimal --types ts --no-add-ons --install npm
npx --yes create-react-router@latest rr --yes && (cd rr && ./node_modules/.bin/react-router reveal entry.server)
mkdir -p pristine/{vanilla,sveltekit,rr} && cp -a …  # pristine copies, see tools/reset.sh for the exact paths
```

Run one case, in either format:

```bash
bash $B/cases/sk-c1-load-throw.sh pretty        # edits, then tools/case.sh (boot, curl, browser, stop)
bash $B/cases/sk-c1-load-throw.sh json          # same edits, JSON terminal, no browser
bash $B/cases/sk-idea-a-ws-connected.sh pretty  # two-save recovery in one page (tools/recover.sh)
```

Each case script starts with `tools/reset.sh <scaffold> <plain|vite>`, which restores the scaffold source from `pristine/` and writes the Blastfile (`view site "/*" {`/`}`, with `entrypoint vite` for SvelteKit and React Router). Every edit is a line of the case script, so `<scaffold>/repro.md` lists them all verbatim.

Blastit is started and stopped by `tools/start.sh` / `tools/stop.sh`, which record the PID and its process group in `pids/<tag>.pid` and kill only that group. Nothing is killed by name. Check for leftovers with `ps -eo pid,ppid,pgid,etime,args | grep -- --dev-root=/run/user/1000/blastit-dev`.

## 7. Not done / limits

- The Vite react-ts and svelte client templates were not built (client-only; covered by vanilla).
- Not done: rr streamed or `defer` rejection; rr rapid saves; rr `--no-reload`; SvelteKit `abort` in JSON; "same error in an SSR-only file, page recovers **without** reload": the server-side fix needs a reload (we tested it that way), and without a reload or a poke the page keeps the old render.
- Watcher unavailable: not reproduced.
- The first `EPERM ::1:5173` is observed on SvelteKit only; I did not test whether it also happens on the first boot of other frameworks.
- Idea (a)'s first-load overlay mechanism is unresolved (see §4).
- Chrome profile directories created by the driver (69, `matrix-b/chrome-profile-*`) are left in place; they are scratch only.
- A `$lib` mistake in my first two Kit cases was corrected and re-run; the corrected runs are the ones reported.

---

STATUS: partial (matrix mostly done; the RR streaming case and watcher-unavailable case not done).

SUMMARY: Reproduced the #614 failure modes on vanilla Vite, SvelteKit 3 and React Router 8 with headless Chrome, both log formats. Developers get {file, line, message, stack} in the terminal for request-time throws in Kit and RR, for SSR parse/import errors, and for client compile errors. They do not get it for a broken `vite.config` (502 and an empty message), for process death (signal or exit code only, respawn on every request), for a client-side syntax error (no overlay), or for a hang (504 with no cause). Idea (a) works on both frameworks (overlay through `ws.send` or `environments.client.hot.send`), with a stale-overlay caveat and an `ssrFixStacktrace` warning on React Router. Idea (b): React Router already ships a dev page with the stack, SvelteKit does not, and Blastit's own bodies are plain text.

EVIDENCE: `matrix-b/RESULTS.md` (this file); `matrix-b/captures/terminal-*-{pretty,json}.txt`, `browser-*.json`, `curl-*.txt`, `cdp-*.out`; `matrix-b/shots/*.png` (76 screenshots); `matrix-b/{vanilla,sveltekit,rr}/repro.md`; idea templates in `matrix-b/cases/ideas/`.

FILES: `/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-b/RESULTS.md`, and the repro files named above. Nothing under the worktree was edited.

FOLLOWUPS (for the implementer of #614, not done here): (1) relay Vite SSR runtime errors to the overlay, and fix the empty overlay for client parse errors; (2) include the parse error text in the `Build failed` line for broken `vite.config`; (3) print a cause line for signal and exit deaths, and back off respawns; (4) silence or explain the `listen EPERM ::1:5173` and the 403 storm after a config restart; (5) announce `--no-reload` stopping HMR; (6) warn when `entrypoint node` names a missing file; (7) fix the port-in-use category and wording; (8) do not call `ssrFixStacktrace` for React Router stacks.

BLOCKER: none. Harness flakiness: one Chrome launch failure under load (retried, passed); one earlier harness bug (poll artifact) fixed and runs re-done where it mattered.
