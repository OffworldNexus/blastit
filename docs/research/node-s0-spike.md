# Node S0 spike: measurements and findings (#173, ADR-0018)

Throwaway evidence code for [ADR-0018](../decisions/ADR-0018-node-integration.md) slice **S0**. It is not shipped: nothing in `crates/blastit` depends on it. The shim is `crates/blastit-node-shim` (a napi-rs v3 cdylib, the addon behind the non-default `node` feature), the supervisor stand-in is its `examples/spike_driver.rs`, and the view bootstrap, fixtures and harness are `e2e/node-spike/` (see its `README.md`).

## Verdict per ADR gate

| Gate | Verdict | Number |
|---|---|---|
| Shim loads on Node 22, 24, 26 | **PASS** | `threadCpuNs()` read on 22.23.5, 24.23.0, 26.14.0 |
| `adapter-node` (SvelteKit), Hono, `ws` through the facades, `View`-filtered, swapped env | **PASS** | GET, POST, 2 MiB body through `WINDOW`, ws text and binary echo, close; 141 checks, 0 failed |
| Env and `/proc` test | **PASS** | no credential in `process.env`, `/proc/self/environ`, `/proc/<ppid>/environ`; `/proc/1/environ` is `EACCES`; `({}).__proto__ === undefined`; `Seccomp: 2` |
| Vite dev, HMR, esbuild child under `View` | **PASS** | HMR `update` over `WS_*` for a JS module and for a Svelte component (after a real edit); esbuild `execve` succeeds under the filter; `/@fs/…` and `.env` refused (403) |
| Hook overhead under 15 % (point 7) | **FAIL** | CPU per unit (the gate metric; throughput is indicative only). Run 1 worst (Node 24, concurrency 32): HTTP echo +153.3 %, ws echo +51.2 %. Run 2 worst (Node 22, 32): HTTP +149.4 %, ws +53.3 %. Coalescing experiment worst (Node 24, 32): HTTP +98.7 %, ws +41.5 %: still FAIL |
| Context propagation on Node 22 and 24 | **PASS** | 13 of 15 primitives follow the creation flow; the other two are the expected ones |
| Unowned fraction `U` | measured | quiet view: 100 % of a few ms to 200 ms per 30 s; busy view: `U/K` 40 % |
| Docs snippets (`docs/frameworks/node/index.md`, unmerged PR #157 on branch `100-vite-node`) | **PASS** | all three recipes run as written against that page, no change needed; the React Router recipe needs facade fix F2 in place |

The failed gate is raised in the human inbox and escalated to `architect` (see [The 15 % gate](#the-15-gate)).

## Method

```mermaid
flowchart LR
    drv["spike_driver (supervisor stand-in)<br/>socketpair view.chan, HTTP front"] -- "view.chan frames" --> boot
    subgraph view["child: ChildPlan Shared + Seccomp View egress=false, execveat by fd, swapped env"]
        boot["node --disable-proto=delete bootstrap/view.mjs<br/>napi shim: codec, threadCpuNs"] --> app["adapter-node / Hono / ws / Vite dev"]
    end
    app -- "0600 unix socket" --> pg[("PostgreSQL 18.7, container, no TCP")]
```

- The child is forked and enters `ChildPlan` with `Filter::Seccomp(SeccompRole::View { egress: false })`, then `execveat`s the pinned `node` by fd with a swapped environment (`DATABASE_URL` names a `0600` socket, no password, `NODE_*` stripped). The driver is the only supervisor; this host has no root, so the privilege step is `Shared` (the single-uid dev path), not `DropTo`.
- Frames are the real `blastit-frame` codec through the shim. `COST` (`0x0D`) and `WS_*` (`0x0E`–`0x12`) exist only in the spike's local `spike_wire` module.
- Node 22.23.5, 24.23.0 and 26.14.0 from `~/.nvm`; PostgreSQL 18.7 in a `postgres:18` container on a unix socket; Vite 7, SvelteKit with `@sveltejs/adapter-node`, React Router 8.5.3 (`create-react-router` default template), Hono, `ws`, `pg` 8.
- The shim is excluded from the Cargo workspace (own lockfile), so `make fast-check` does not build it; build it with `--manifest-path crates/blastit-node-shim/Cargo.toml`.
- Every number below is reproducible from the commands in `e2e/node-spike/README.md`; raw outputs go to `e2e/node-spike/out/` (gitignored).

```console
$ uv run --no-project e2e/node-spike/run.py                   # default, ~30 s: loads, facades, env, Vite HMR, docs recipes
$ uv run --no-project e2e/node-spike/run.py --census          # strace census of the view tree
$ uv run --no-project e2e/node-spike/run.py --propagation     # async context through real pg
$ uv run --no-project e2e/node-spike/run.py --unowned         # U/K, 30 s windows
$ uv run --no-project e2e/node-spike/run.py --bench          # hook overhead, ~1 h
$ uv run --no-project e2e/node-spike/run.py --bench-summary   # recompute the 15 % checks
$ uv run --no-project e2e/node-spike/run.py --coalesce   # coalescing experiment + attribution, ~30 min
```

## 1. Shim, facades, environment (PASS)

- Default run: **141 passed, 0 failed**. Shim load 3/3; per Node version SvelteKit and Hono GET and POST, a 2 MiB `/big` that completes only through `WINDOW`, `ws` text and binary echo, a `1000` close echoed then `DONE`.
- `threadCpuNs()` readings at load (one sample, `e2e/node-spike/out/run-default.txt`): 39.3 ms (22.23.5), 42.6 ms (24.23.0), 42.4 ms (26.14.0).
- The env test reads `process.env`, `/proc/self/environ`, `/proc/<ppid>/environ`, `/proc/1/environ`. The checks prove there is no credential leak path from the supervisor's environment or the view's; they do not prove isolation. `/proc/<ppid>/environ` is readable only because the supervisor runs under the same uid here. Real separation needs `DropTo` and is a gate for #119 (node2shell).
- The credential sits in a `0600` file read by the driver. It is never in an environment, a frame or the driver's output.

## 2. Vite dev inside the view (PASS)

The bootstrap imports the project's `vite` and calls `createServer` with `server.middlewareMode: true`, `hmr.server` fed by the `upgrade` facade, `fs.strict: true`, `.env*` in `fs.deny` and `watch: null`.

| Check (Node 22, 24, 26) | Result |
|---|---|
| SSR page through SvelteKit's dev plugin | 200 |
| `/@vite/client`, `/src/lib/hot.js`, `/src/lib/tsmod.ts` (esbuild transform) | 200 |
| `/@fs/etc/hosts`, `/.env`, `/@fs/<project>/.env` | 403, 403, 403; secret absent from every body |
| HMR: `connected`, then `update` after the supervisor reports a change | `js-update` for the JS module; real `ws` client; close `1000` |
| HMR for `Hot.svelte` | `update` once the file really changed |
| `/env` through Vite's middleware | `Seccomp: 2` |

- **esbuild runs under `View`.** Its `execve` is issued inside the view tree and succeeds; the child inherits the filter. No ADR change is needed for the esbuild child.
- **`watch: null` works.** `NoopWatcher` extends `EventEmitter`, so `vite.watcher.emit('change', path)` reaches Vite's handler, as ADR point 6 describes.
- **The Svelte caveat is in `vite-plugin-svelte`, not in the transport.** Its `hotUpdate` (`src/plugins/hot-update.js`, lines 119–127) drops a module whose compiled output is unchanged and logs `[no modules matched]`. The supervisor must therefore report a *real* change; an `emit('change')` on an untouched file produces no update. It is the same for `touch` in the dev loop.

### Syscall census (view process tree only, Node 24; `--census`)

| Scenario | Tree | Refused or failed |
|---|---|---|
| idle | 7 processes or threads | `clone3` `ENOSYS` ×1 (glibc falls back to `clone`) |
| adapter-node request | 8 | `clone3` `ENOSYS` ×1 |
| ws echo | 8 | `clone3` `ENOSYS` ×1 |
| Vite dev + HMR | 23; 54,519 calls | `socket` `EPERM` ×6 (`AF_NETLINK`/`NETLINK_ROUTE` and `AF_INET` datagram probes from view threads), `clone3` `ENOSYS` ×1, `connect` `ENOENT` ×3 (nscd), `epoll_ctl` `EPERM` ×12, `prctl` `EINVAL` ×7 |

- No filter kill (`SIGSYS`) in any scenario. `io_uring_setup` is `EPERM` on the node view and libuv falls back to its threadpool.
- Vite's interface probes (`AF_NETLINK`, `AF_INET` datagram) are denied under `egress: false` and Vite serves anyway. S1 decides whether dev needs `AF_NETLINK`.
- 158 `inotify_add_watch` calls occur in the Vite run despite `watch: null`: something other than Vite's own watcher (the framework plugin or `chokidar` users) still registers watches. S1 should confirm they do not conflict with ADR-0014's fanotify group.

## 3. Findings for S1–S4

| # | Finding | Affects |
|---|---|---|
| F1 | SvelteKit resolves `svelte.config.js` and `src/app.html` through `process.cwd()`. In dev the view's cwd must be the project root (`chdir` is allowed under the filter). | point 6 |
| F2 | The `ServerResponse` facade must carry `req`, `socket` and `connection`: `@remix-run/node-fetch-server` (React Router) reads `res.req.httpVersionMajor` and `res.req.method`. React Router returned 500 until it did. | point 3 |
| F3 | A Svelte component's HMR needs a real content change (above). | dev loop |
| F4 | A client TCP drop must never be forwarded as close code `1006`: `ws` rejects it on the wire. The driver sends `1001`. | point 8, `http` |
| F5 | `adapter-node`'s default origin protocol is `https`, which breaks SvelteKit's CSRF check on form POSTs. The facades must carry the `REQ_HEAD` scheme into the origin configuration (the spike set `ORIGIN`). | point 3 |
| F6 | An `adapter-node` POST route read an empty body without `content-length`; Hono read it without. Not root-caused. `http` framing should always set `content-length` or the facade must stream a chunked body to `adapter-node`. | point 2, `http` |
| F7 | `AF_UNIX` paths are limited to 108 bytes (`SUN_LEN`): a checkout path plus a socket name overflowed. Bind the proxy socket by a short or relative directory. | stage 1, dbproxy |
| F8 | `AsyncLocalStorage` delivery: a `view.chan` socket created at startup has no flow, so frame parsing is unowned unless delivery is bracketed as flow work. The spike brackets it (`enterFlow`/`leaveFlow` around `deliver`); the unowned CPU that remains is measured in §6. | point 7(1) |
| F9 | CPU used after a stream's last send is lost unless `COST` is flushed before `DONE` and later CPU is unowned. About 85 ms of 916 ms in the first draft. | point 7(2) |

## 4. Docs snippets verified (`docs/frameworks/node/index.md`, unmerged PR #157 on branch `100-vite-node`)

| Recipe | Result |
|---|---|
| SvelteKit `adapter-node` | `build/handler.js` exports only `handler` (no `default`), `(req, res, next)`; works with the facades as `entrypoint node "…/handler.js"`. |
| React Router | `createRequestListener` is exported by `@react-router/node`, arity 1, takes `{ build, mode?, getLoadContext? }`. `build/server/index.js` has 14 named exports and no `default`, so `import * as build from "../build/server/index.js"` is valid. The page's three-line module runs verbatim and `GET /` returns 200 once F2 is in. |
| Hono | `export default app` (an object with `fetch`) works; `export const handler = getRequestListener(app.fetch)` from `@hono/node-server` also works. |

The page's text matches the real artefacts. The only caveat is on the facade side (F2), which is S2's. React Router's `/assets/*` static mount and the production `dist/server/handler.mjs` copy were not exercised.

## 5. Context propagation (PASS, Node 22 and 24, real `pg` 8 on PostgreSQL 18.7)

| Primitive | Follows creation flow |
|---|---|
| `await`, `setTimeout`, `setImmediate`, `process.nextTick`, `queueMicrotask` | yes |
| `fs.promises.readFile`, `fs.readFile` (callback), `stream.pipeline` | yes |
| `EventEmitter`, emitted in the same flow or from a timer of the flow | yes |
| `EventEmitter`, listener made in flow A, emitted in flow B | no: runs in B (documented Node behaviour) |
| `pool.query` (await), pool made at startup | yes |
| `pool.query` (callback), connection made at startup | **no, unowned**: the socket was made outside any flow (point 7(1)) |
| `net.connect` (`AF_UNIX`), `new pg.Client` made in the flow | yes |

Node 22 and 24 produced identical tables.

## 6. Unowned fraction (Node 24, 30 s windows; `--unowned`)

`K` is the view's tree CPU from `/proc`, charged is the sum of `COST`, `U = K − charged`. The ledger `main_thread = charged + unowned + open pending` holds by construction (every clock delta lands in one of the three), so the books-gap column in `unowned/summary.md` is a consistency check, not attribution evidence. The attribution evidence is the spinning-flow test below (+2.5 %).

| Run | K (ms) | charged (ms) | unowned (ms) | U/K |
|---|---|---|---|---|
| quiet, no Vite (Hono) | 10 | 0 | 7 | 100 % |
| quiet, Vite dev (SvelteKit) | 200 | 0 | 91 | 100 % |
| busy: Vite + `pg` (a query per request) + `ws` echo, 8 HTTP and 4 sockets, one HMR edit | 31,270 | 18,767 | 10,159 | 40.0 % |

A second busy run gave 40.3 % (K 14,270 ms), so `K` varies run to run while the ratio does not. `U` on a quiet view is 10 ms per 30 s without Vite and 200 ms with it (Vite's own timers and watchers). On a busy view, 10,159 of 31,270 ms (about 33 of the 40 points) is main-thread CPU with no flow. It may be hook work, frame I/O or application work whose context was dropped (the pool-callback row in §5 is one such case); this test cannot tell them apart.

## The 15 % gate

Point 7 requires the hook's overhead on an HTTP and a websocket echo to be under 15 %; above it, escalate (no guessing fallback). Each cell is the median of 5 interleaved repetitions (each a fresh view, 3,000 units of warm-up) on a shared host (load average 8–48; the HTTP CPU ranges do not overlap between modes, the ws-at-32 cell on Node 24 is the least certain). Overhead on throughput is `(off − on)/off`; on CPU it is `(on − off)/off`, CPU being the view tree's.

**The gate is CPU per unit; throughput is indicative only.** The driver decodes `COST` frames inside its timed loop, so `on` makes the driver decode 4 extra frames per HTTP request and the throughput cells carry supervisor load. CPU is the view process tree's (from `/proc`), which excludes the driver.

| Node | Workload | Conc | rps off → on (indicative) | CPU/unit off → on | Thr. (indicative) | CPU (gate) |
|---|---|---|---|---|---|---|
| 22 | HTTP echo POST 1 KiB | 1 | 2,597 → 1,030 | 291 → 582 µs | +60.4 % | +99.8 % |
| 22 | HTTP echo | 32 | 6,707 → 2,828 | 152 → 354 µs | +57.8 % | +133.3 % |
| 24 | HTTP echo | 1 | 4,565 → 2,614 | 224 → 391 µs | +42.7 % | +75.0 % |
| 24 | HTTP echo | 32 | 13,019 → 4,713 | 90 → 227 µs | +63.8 % | +153.3 % |
| 22 | ws echo 128 B | 1 | 8,985 → 7,566 | 106 → 130 µs | +15.8 % | +22.2 % |
| 22 | ws echo | 32 | 19,108 → 13,620 | 53 → 73 µs | +28.7 % | +39.0 % |
| 24 | ws echo | 1 | 12,911 → 9,979 | 77 → 100 µs | +22.7 % | +30.2 % |
| 24 | ws echo | 32 | 20,976 → 12,310 | 48 → 73 µs | +41.3 % | +51.2 % |

Every row fails on CPU (smallest +22.2 %, ws at concurrency 1 on Node 22), so the gate **fails** on both Node versions. Node 26 and `GET hello` at concurrency 1 were not benched (about an hour more); `GET hello` at 32 is +121 % / +129 % CPU on 22 / 24 (+56 % / +59 % throughput, indicative).

> **Note on this run:** the spike's bootstrap had a bookkeeping bug. `dispatch` opened a throwaway flow for each frame whose stream was already gone (a `WINDOW` after the response), and that flow's CPU was never reported. It cost about one extra clock read per such frame and left the ledger open by +0.5 to +1.8 %. Only `REQ_HEAD` and `WS_CONNECT` open a flow now. This table is kept because the decomposition below was taken from it; the bookkeeping-fixed run below agrees within host noise (Node 24 HTTP echo at concurrency 32: +153 % here, +137 % there).

**Where the cost is** (Node 24, concurrency 32, CPU µs per HTTP request; counters per request: 36 `init`, 28 `before`, 28 `after`, **68 clock reads**, 4 `COST` frames):

| Variant | What it measures | µs | vs off |
|---|---|---|---|
| `off` | no hook, no `COST` | 90 | – |
| `noclock` | the full hook and `COST` frames, **no** `threadCpuNs` read | 125 | +40 % |
| `wallclock` (experiment) | same hook, `performance.now()` (vDSO) instead | 150 | +67 % |
| `als` | flow from `AsyncLocalStorage` in before/after, no `init` hook | 215 | +140 % |
| `on` | ADR point 7 | 227 | +153 % |

The `threadCpuNs` read is about 1.5 µs and runs ~68 times per request, which is 60–75 % of the increment (102 of 137 µs). The hook machinery itself is +35 µs; the `init` hook is within noise. The ADR design calls the clock on **every** `before` and `after`. An HTTP echo runs ~28 callbacks per request, so the clock cost scales with callback count, not with sends.

### Coalescing experiment (bookkeeping fixed)

The bookkeeping-fixed run (host load about 5 instead of about 25, 5 interleaved repetitions, ledger gap at most 0.046 %) gives the table below. The first run's bug is noted under its table above.

Overhead against `off`, as throughput (indicative) / CPU per unit (medians):

| Node | Workload | Conc | `on` (ADR point 7) | `coalesce` | `coalesce-f64` |
|---|---|---|---|---|---|
| 22 | HTTP echo | 1 | +42.7 / +74.7 % | +23.1 / +30.9 % | +25.1 / +32.2 % |
| 22 | HTTP echo | 32 | +62.3 / +149.4 % | +48.3 / +83.1 % | +44.6 / +72.6 % |
| 22 | ws echo | 1 | +23.5 / +32.7 % | +20.8 / +26.0 % | +18.9 / +23.4 % |
| 22 | ws echo | 32 | +35.9 / +53.3 % | +28.7 / +40.4 % | +27.0 / +37.3 % |
| 24 | HTTP echo | 1 | +56.9 / +106.7 % | +23.5 / +29.5 % | +20.0 / +24.0 % |
| 24 | HTTP echo | 32 | +60.6 / +136.5 % | +51.8 / +98.7 % | +49.1 / +86.0 % |
| 24 | ws echo | 1 | +7.1 / +19.5 % | +3.5 / +13.7 % | +2.7 / +11.6 % |
| 24 | ws echo | 32 | +24.3 / +32.8 % | +31.3 / +41.5 % | +25.3 / +34.3 % |

- `coalesce` and `coalesce-f64` are **experiments, not the ADR answer**. `coalesce` reads the thread clock only when the current flow changes, at each send and at close, so consecutive callbacks of one flow share a slice (the libuv idle time between them is charged to that flow). `coalesce-f64` also returns the clock as a JS number instead of a `BigInt`.
- Coalescing cuts the clock reads per request by about 90 % at concurrency 1 (`on` 93 / 74 on Node 22 / 24, `coalesce` 9.5 / 8.2) and by about 60 % at concurrency 32 (88 / 68 against 31 / 27), because interleaved flows change owner often. It removes 38 to 77 points on HTTP echo and 6 to 13 on ws echo, but adds 9 on ws echo at concurrency 32 on Node 24 (+32.8 % → +41.5 %), and still **misses 15 % on every gated combination**: the remaining cost is the hook machinery and the `COST` frames, which this pass did not separate.
- Clock micro-benchmark, a JS loop: `threadCpuNs()` returns in about 1,000 ns (Node 22 and 24), `threadCpuNsF64()` in about 865 ns. The `BigInt` conversion is about 130 ns (13 %); the call itself is mostly the `clock_gettime` syscall. `coalesce-f64` beats `coalesce` in 7 of 8 cells by CPU, by 2.1 to 12.7 points, so the number type is not the lever.
- Gate, worst over concurrency, `on`: HTTP CPU +149.4 % (22) and +136.5 % (24); ws CPU +53.3 % (22) and +32.8 % (24). With `coalesce`: HTTP CPU +83.1 % and +98.7 %; ws CPU +40.4 % and +41.5 %. All FAIL. Throughput (indicative), `on`: HTTP +62.3 % and +60.6 %, ws +35.9 % and +24.3 %; `coalesce`: HTTP +48.3 % and +51.8 %, ws +28.7 % and +31.3 %.

### Attribution (`--coalesce`, one flow spins 50 ms, eight quiet echo flows concurrently)

The truth is each handler's own `threadCpuNs` delta. Node 24:

| Mode | Spinning flow: truth → charged | Error | Quiet flows, mean: truth → charged |
|---|---|---|---|
| `on` | 50.02 → 51.25 ms | +2.46 % | 9.7 → 227 µs |
| `coalesce` | 50.02 → 51.28 ms | +2.51 % | 9.9 → 258 µs |
| `coalesce-f64` | 50.02 → 51.32 ms | +2.58 % | 13.0 → 289 µs |

The spinning flow is attributed within 10 % in every mode and on both Node versions (the error is the send and the hook), which is the property "no flow can starve or flood the view" needs. The quiet flows are charged 20 to 30 times their handler-measured CPU: the handler-side truth leaves out the facade's per-request work and the response send, and the first requests are cold JIT, so this test cannot say how much is misattribution. A version that times the facade separately would settle it; it is not done.

### What the owner needs to decide

The design as written (a clock read per callback) cannot meet 15 % on this host and a Node 22/24 hook, and the cheapest variants tried (coalescing, a Number-returning clock) do not either. Options, with the recommendation in the human-decision issue: (A) keep the per-flow model and move the 15 % target to a measured number for the hook (an absolute budget per request, for example "under 100 µs of CPU per request"); (B) cut the hook to the bare minimum, with no `init` hook and charging only at sends, a ceiling on callbacks per flow, and a further spike on what remains; (C) take the accounting out of the JS thread (a sampling thread in the shim reading `/proc/self/task/<tid>/stat` per flow-tagged interval), which breaks the shim's "no threads" rule; (D) drop per-callback attribution and charge the view's whole CPU by the share of bytes sent, which the owner already ruled out.

## Not covered

- Node 26 hook overhead; `GET hello` at concurrency 1.
- Real uid separation (`DropTo`): this host has no root.
- Request-body `WINDOW` credit, `CANCEL` and `RESP_ABORT` paths, ping/pong and continuation frames in the bootstrap.
- React Router's `/assets/*` static mount and the production `dist/server/handler.mjs`.
- A per-view syscall census for S1's filter decisions beyond the four scenarios above.
