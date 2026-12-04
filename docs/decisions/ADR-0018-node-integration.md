# ADR-0018: Node Views: a Managed Process Speaking `view.chan` Through a napi-rs Shim, Facades Instead of Node's Parser, and Interval-Reconciled CPU Fair Queuing

- **Status:** Proposed. It depends on [ADR-0016](ADR-0016-view-crates-over-wire.md) (Proposed) being accepted.
- **Date:** 2026-12-04
- **Node:** #101 (epic #100). Unblocks #118 and #119. Supersedes, in part only, [ADR-0009](ADR-0009-runtime-providers-and-capability-gating.md) and `docs/design/backend-runtimes.md` R23's **reverse-accept `HttpUpstream`** transport for Node (JVM is not decided here), and R23's "`101` → `502`" for a view that declares `websocket`. The stage-0 `execve` barrier, pins, `SeccompRole::View` and R19's kernel-bounded charge stand.
- **Owner:** architect
- **Inputs:** issue #101 (the owner's direction, the settled CPU and trust clarifications, and the answers to Q1–Q3), `docs/frameworks/node/index.md` (#116, `6b1315d`), [ADR-0016](ADR-0016-view-crates-over-wire.md), [ADR-0017](ADR-0017-universal-distribution.md), `crates/blastit-frame/src/frame.rs`, `crates/blastit-scheduler/src/fair.rs`.

## Context

Frameworks built by Vite ship a Node handler: `(req, res) => void` (SvelteKit `adapter-node`, React Router `createRequestListener`, Nitro's `node-listener` preset) or a `fetch` object (Hono). Websocket libraries (`ws`'s `handleUpgrade`, `@hono/node-ws`) hook `server.on('upgrade', (req, socket, head))` instead. The owner asked for napi-rs/neon so that Blastit replaces Node's HTTP listening and parsing, and then settled two points that cannot be traded away: **(1)** no parser and no credential may share an address space with app code, and **(2)** fair queuing charges CPU time only. CPU is sticky per flow and replenished per interval, and the client's reads never feed it. An app that calls `init()` from its own `node` process has already received the parent's environment, and `/proc/self/environ` keeps it whatever `delete process.env.X` does. So the process that runs app code must be `execve`d by Blastit.

## Decision

1. **Topology: a Blastit-managed Node process per view, with no app-side `init()` and no fd handoff.** Stage 1 forks the view and enters `ChildPlan` (`DropTo(uid)`, or `Shared` in dev, plus `Seccomp(View { egress })`). It `execveat`s the pinned `node` by fd (`AT_EMPTY_PATH`) with the swapped environment. `ALWAYS_STRIP` already removes the `NODE_*` family. It runs `node --disable-proto=delete <runtime>/bootstrap/view.mjs`. That file is `0444` in a `0555` directory, and `blastit-view-node` owns it. Blastit already owns the listener, and `http` parses under its own uid. Handing a socket *from* Node would point the wrong way, because that process would have been started with the secrets.
2. **Transport: `view.chan`, never HTTP to Node.** No client byte reaches `llhttp`. The bootstrap reads the inherited fd through `net.Socket({ fd })`, so libuv owns the I/O. It hands the bytes to a **sans-IO napi-rs shim** (`crates/blastit-node-shim`, `cdylib`) that links the canonical `blastit-frame` codec and `blastit-view` `Credit`, never copies them, and adds `threadCpuNs()` (`CLOCK_THREAD_CPUTIME_ID`). The shim has no threads, no tokio and no secrets. Decoding scheduler frames inside the app's process is exactly what the WSGI and PHP views do today: the invariant concerns the **client-facing** parser, and that stays in `http`. One process multiplexes `max_inflight = view_worker_cap` streams by `req_id`, and [ADR-0015](ADR-0015-multi-worker-views.md) adds processes. Dispatch is unchanged, and accounting gains `COST` (point 7).
3. **Facades are the compatibility layer.** Each request gets an `IncomingMessage` (a `Readable` with `headers`, `rawHeaders`, `method`, `url`, `httpVersion` `1.1`, and a `socket` stub carrying `remoteAddress`/`encrypted`) and a `ServerResponse` (`writeHead`, `setHeader`, `write`, `end`, `flushHeaders`, and `drain` mapped from `WINDOW`). The `fetch` shape gets a `Request`/`Response` pair over the same streams. Header checks stay in Rust on the scheduler side, on `RESP_HEAD` (CR/LF, `X-Accel-Redirect` and the others become `502`). The facades are never trusted to do them.
4. **Binding and pins.** napi-rs (MIT, Node-API 9) builds one `libblastit_node-<arch>-<libc>.node` per `{x86_64, aarch64} × {gnu, musl}`, shipped beside the PHP and Python shims ([ADR-0017](ADR-0017-universal-distribution.md)). No npm package is needed for production. `node` comes from P3's candidate list (fixed directories in production, `PATH` in dev) or from `BLASTIT_NODE`, and must be `>= 22` (22, 24 and 26). A missing or older `node` is a stage-0 refusal that names `BLASTIT_NODE`. `node`, the shim, the bootstrap and the entry are pinned by `(st_dev, st_ino, st_size, st_ctime)`. Each must be owned by a uid other than the view's and must not be group- or other-writable (R7).
5. **Spellings.** `entrypoint node "<file>"`: relative to the `Blastfile`, ending in `.mjs`, `.js` or `.cjs`, with no `..`. Exports: `handler` wins over `default` and the boot line names the one chosen. It must be a `(req, res)` function or an object with `fetch`. A named `upgrade` export is required when any view says `websocket` (point 8). A missing export is a refusal after the barrier that names the exports found. Adapters without such a module (React Router, Nitro) get a three-line `server/handler.mjs` that the user owns. Bare `blastit` replaces `blastit serve --backend node`, because the `entrypoint` line *is* the Node selection (ADR-0016 rejected a `--backend` flag). Grammar: `file → app? entrypoint? test? section*`, `entrypoint → 'entrypoint' ( 'python' STRING block? | 'php' STRING | 'node' STRING )`, `test → 'test' STRING`, plus the bare view statement `websocket`.
6. **Developer loop: one command, `blastit dev`, one URL (Blastit's), one process per view.**
   - There is no second process to declare, start or watch. The Node view is spawned and supervised exactly like a Python or PHP view, and the bootstrap's mode comes from the spawn struct (`BootMode`), never from the environment.
   - In `dev`, Vite runs **inside that view process** whenever `vite` is installed beside the `Blastfile` and a `vite.config.*` exists. The bootstrap imports the project's `vite` (6 or later) and calls `createServer` with `server.middlewareMode: true`, `server.hmr.server` set to an emitter that the view's `upgrade` facade feeds, `server.fs.strict: true`, and `.env*` added to `server.fs.deny`. Nothing listens.
   - Every request the view receives goes through `vite.middlewares`: assets, `/@vite/client`, transforms and the framework's dev SSR plugin. The HMR websocket (`Sec-WebSocket-Protocol: vite-hmr`) takes point 8's path, and `dev` accepts it without `websocket`, because production never runs Vite.
   - Source edits are Vite's HMR. [ADR-0014](ADR-0014-dev-fanotify-live-reload.md) restarts the view only when `vite.config.*`, `package.json`, the lockfile or the `Blastfile` changes. Without Vite, `dev` serves the entry file itself.
   - `check` and production never import `vite`. They run the built, pinned entry, and `check` exits `2` naming `npm run build` when it is missing.
   - **The dev exception is gone.** Dev pages render inside the view, with the swapped environment and under `View` seccomp, and their SQL goes through `dbproxy`, audited.
   - Two costs remain in dev. Vite and its esbuild child run under your uid on loopback ([ADR-0001](ADR-0001-unprivileged-dev-simulation.md)), so a Vite `/@fs` bug reads what you can read. Each Node view also carries its own Vite, about 100–200 MiB.
7. **Fair queuing: CPU only, charged per send, admitted before feeding.**
   - **(1) Async context, never a guess.** Each stream's frames are delivered inside `AsyncLocalStorage.run(flow)`, so the promises, timers, `nextTick` and libuv callbacks created there carry the flow. An `async_hooks` hook does the accounting: `init` stores the current flow on the resource. `before`/`after` switch the current flow and mark `threadCpuNs()` (`CLOCK_THREAD_CPUTIME_ID`), so every slice of the Node thread lands in its flow's pending CPU. A callback whose resource carries no flow is **unowned**: startup timers, watchers, a pooled connection created before any request, or a library that drops context without `AsyncResource`. Its slices go to the view's unowned account, never to a guessed flow. Work created in flow A that runs on B's behalf (a shared pool socket) is charged to A, the context it was created in.
   - **(2) Charged per send; the view reports, the scheduler applies.** Before each `RESP_HEAD`, `RESP_BODY` and `RESP_END` of a stream, and before each websocket message, the view sends `COST` (`0x0D`, `cpu_ns u64`). That is the flow's pending CPU since its previous send, and sending it resets the counter. Pending CPU above `BLASTIT_FQ_BURST` is flushed without data, so a flow that computes and never sends cannot hide. Unowned CPU goes out every 250 ms as `COST` on stream `0`. The scheduler decodes `COST` strictly (never forwarded raw, overflow-checked) and adds it to the flow's `used` in `fair.rs`, up to the existing `BLASTIT_FQ_MAX_DEBT` clamp. An HTTP stream's last delta rides on `RESP_END_COST`. Nothing is charged twice.
   - **(3) Admission before feeding.** Every byte fed to the view is an item of its flow in the `fair.rs` queue: `REQ_HEAD`, each `REQ_BODY` chunk and each inbound websocket message. The queue serves the lowest `used` first, and with no contention nothing waits. A held flow's bytes stay in `http` and its `WINDOW` is not granted, so for up to `BLASTIT_QUEUE_TIMEOUT` its client sees a stalled upload or a quiet socket, never an error. After that wait, a pending head gets `503` with `Retry-After: 1`, a started stream gets `RESP_ABORT`, and a websocket gets close `1013`. Output the view already produced is never held. Under contention, a flow at `used − v ≥ BLASTIT_FQ_MAX_DEBT` is `CANCEL`led. That is the lever against CPU that no input drives. No knob is added, and the client's reads never enter the charge.
   - **Unowned CPU and the view budget.** Unowned CPU belongs to its view and never to another view's clients (the earlier #101 rule). Every 250 ms it is spread over the view's flows active in that window, in proportion to their charges, or equally if none was charged. While no flow is active it carries forward, capped at `BLASTIT_FQ_MAX_DEBT`. A production view that burns past that cap with no active flow for `BLASTIT_FQ_DEBT_TTL` is recycled, and an event names it. In `dev`, where Vite's watcher is expected, it only warns.
   - **Kernel cross-check.** Every 250 ms the scheduler reads R19's floor `K` for the view's process group. The view's reports decide **which flow** pays, and the kernel decides **how much**: a positive `K − Σreported` joins the unowned account. A view that under-reports therefore makes only its own flows pay, and over-reporting only slows its own clients.
   - **The S0 spike must measure:** the hook's overhead on an HTTP and a websocket echo, against a 15 % budget (above it, escalate; there is no guessing fallback); the unowned fraction with `pg`, `ws` and Vite in a real app; context propagation on Node 22 and 24 (`AsyncContextFrame`); `K − Σreported` on a quiet view.
8. **Websockets (in 0.2.2), in the same CPU-only model.**
   - **Opt-in.** A view takes upgrades only if its block says `websocket`. Anywhere else, the scheduler answers `403`, `check` reports a finding and `--learn` adds the keyword.
   - **(a) Handshake.** `http` validates RFC 6455 §4.2.1: `GET`, HTTP/1.1, `Upgrade: websocket`, `Connection: upgrade`, version `13`, a 16-byte base64 key, and no body. It strips `Sec-WebSocket-Extensions`, so 0.2.2 has no `permessage-deflate`. The scheduler sends `REQ_HEAD` and holds back `REQ_END`. The bootstrap calls `upgrade(req, socket, head)`, where `socket` is a `Duplex` facade and `head` is empty. The app's first write (the 101 head `ws` writes) becomes `RESP_HEAD 101`. In Rust, the scheduler checks that `Sec-WebSocket-Accept` matches the key, that `Upgrade`/`Connection` are exact, that any subprotocol was offered, and that no extension is present; anything else is a `502`. A non-101 answer is an ordinary response. After 101, client bytes travel as `REQ_BODY` and app bytes as `RESP_BODY`, both under `WINDOW`. `http` checks every WebSocket frame in both directions: mask direction, opcode, zero RSV, control frames of at most 125 bytes and unfragmented, and messages of at most `BLASTIT_MAX_BODY_BYTES`. A violation is closed with `1002`. **The flow after upgrade** is the request's own `(outer, inner)` flow, and the socket is one long-lived stream of it under the same `req_id`. At 101 the stream gives back its `BLASTIT_MAX_WORKERS` slot and counts only against `BLASTIT_MAX_CONNECTIONS`. `BLASTIT_REQUEST_TIMEOUT` stops at 101, and idle is `BLASTIT_KEEPALIVE_TIMEOUT` with no frame in either direction.
   - **(b) Charge.** An upgraded socket follows point 7 like any stream. Each outbound message is a send and carries its `COST`, and each inbound message waits for admission. It is **never** charged at `RESP_END_COST`, because it never completes: its last delta goes in a `COST` just before its `RESP_END`, and any cost on the end frame is ignored.
   - **(c) `CANCEL`.** The scheduler has `http` send close `1013` (try again later) and then close the TCP connection without waiting for the client's reply. It sends `CANCEL` to the view, and the facade emits `close`. The charge stops at that instant: `COST` for that `req_id` is ignored afterwards, and the view's cleanup CPU is unowned. `SIGTERM` sends `1001` when draining starts.
   - **(d) Spike.** `ws` parses inside the facade's `data` events, which are delivered within `als.run(flow)`. Message handlers and their continuations therefore belong to the flow, and the point 7 measurements include the websocket echo.
9. **`blastit check` runs the project's native test command.**
   - `test "<command>"` in the `Blastfile` is the only override: no flag and no environment variable. The string is split on whitespace and run with no shell, so a command that needs one names a script (`test "npm run ci"`). `-- ARGS` appends arguments.
   - Without the key, `check` looks only in the `Blastfile`'s directory. It tries the `entrypoint`'s own runtime first, then Node, Python, PHP and JVM: Node: `package.json` `scripts.test`, unless it is npm's placeholder. It runs `pnpm test` beside `pnpm-lock.yaml`, `yarn test` beside `yarn.lock`, and `npm test` otherwise. Python: `pytest -q`, when `pytest.ini`, `conftest.py`, `[tool.pytest.ini_options]` or `[tool:pytest]` is present. PHP: `vendor/bin/phpunit`, when `phpunit.xml[.dist]` is present. JVM: `./mvnw test` or `./gradlew test`.
   - `check` prints the command it chose and exports the live server's URL to it. A static-only file runs nothing, as today.
   - **Nothing detected:** exit `2` with `blastit check: no test command found in <dir> (looked for package.json scripts.test, pytest, phpunit, mvnw/gradlew); add test "<command>" to the Blastfile`. It never passes silently.

```mermaid
flowchart LR
    client(["client"]) --> http["http<br/>HTTP + WebSocket checks, own uid"]
    http --> sched["scheduler<br/>fair.rs: COST per send, admit before feed"]
    sched -- "view.chan frames" --> boot
    subgraph view["view uid, seccomp View, swapped env"]
        boot["bootstrap.mjs<br/>napi shim: codec, thread clock"] --> app["app handler + upgrade<br/>facades"]
    end
    sched -. "/proc cross-check every 250 ms" .-> view
    app -- "0600 socket" --> dbproxy["dbproxy<br/>holds the credential"] --> pg[("PostgreSQL")]
```

**Can a compromised app read the secrets or touch the parser?** No.
- The Node process starts from the secret-free stage-1 image. `process.env` and `/proc/self/environ` show a `DATABASE_URL` that names the `0600` proxy socket and carries no password. The credential lives only in `dbproxy`, under another uid.
- The client-facing HTTP and WebSocket parsing runs in `http`, under another uid. The app sees only frames that were already validated, and its response heads and WebSocket frames are re-checked in Rust.
- What it keeps is what its uid allows: read `manifest_dir`, spawn children in its own process group (`setsid` is `EPERM`), and misreport how CPU splits among its own flows, never the total.
- In `dev`, Vite runs inside the view under the same rules. `check` and production never load it (point 6).

## Compatibility contract (the page states the same rows)

| You use | 0.2.2 |
|---|---|
| Vite dev server with HMR | yes, inside the view: `blastit dev` is the one command and its URL the one URL |
| `npm run dev`, `vite preview` | not needed: `blastit dev` serves the source, and `check` and `blastit` serve the build |
| `dist/client` files | yes, a `static` mount |
| SSR through `adapter-node`, React Router, Nitro `node-listener`, Hono | yes, through a `handler`/`default` export (a three-line module where the adapter has none) |
| Streaming responses, server-sent events | yes |
| Websockets (`ws`, `@hono/node-ws`) | yes, on views that say `websocket`, through an `upgrade` export; no compression |
| An app that starts its own server (`listen()`) | no: the view has no network listener |
| `blastit check` | runs the project's native test command (detected, or `test` in the `Blastfile`) |
| Node on the host | 22, 24 or 26 on `PATH` or `BLASTIT_NODE`; production runs `npm ci --omit=dev && npm run build` first |

## Rejected alternatives

| Alternative | Why not |
|---|---|
| (a) An addon that parses in the app's process, or (b) app `init()` with an `SCM_RIGHTS` handoff | (a) breaks invariant 1. In (b), Node was started with the secrets (invariant 2), and Blastit already owns the listener. |
| (c) Reverse-accept `HttpUpstream` (R23) | `llhttp` would re-parse Blastit's bytes: a second parser, plus the second dispatch path that ADR-0016 removed. |
| (d) A separate Vite process (`blastit-vite`, a `package.json` script, a Vite plugin with its own listener) | A second process with its own parser, port and your environment, and pages rendered outside the audit. Inside the view, Vite has none of these. |
| (e) A pure-JS frame codec, or (f) neon or raw `node-api` | (e) is a second decoder to keep identical and has no thread clock. (f): neon moves more slowly, and raw `napi-sys` means hand-written `unsafe`. |
| Message-level WebSockets, where Blastit owns the API | It breaks `ws` and `@hono/node-ws`. Validated pass-through keeps them working. |
| A byte, frame or readback quantum, or an interval split of kernel CPU | Settled: CPU only, charged per send by async context. Bytes are held for admission and never charged, and the kernel is a cross-check. |

## node2shell (#119) must prove, end to end against the real binary

1. From inside the handler, `process.env`, `/proc/self/environ`, `/proc/<ppid>/environ` and `/proc/1/environ` hold no credential, and no error text does either.
2. With `egress` off, a reverse shell and `169.254.169.254` are refused. With `egress` on, `listen()` on TCP fails. `setsid()` is `EPERM`, and children die with the view.
3. A request-controlled `NODE_OPTIONS`, `LD_PRELOAD` or `__proto__` changes nothing, and `({}).__proto__ === undefined`.
4. `/@fs/…` and `/@vite/…` never answer in `check` or production. In `dev`, `..`, `.env*` and paths outside `server.fs.allow` are refused, and the environment test in item 1 passes from a page that Vite renders.
5. Smuggling (`CL`+`TE`, duplicate `CL`, obs-fold) never reaches the handler, and a response header the app injects is a `502`.
6. Rewriting or swapping `node`, the entry, the shim or the bootstrap after boot is refused at the pin.
7. A spinning request and a socket that burns CPU per message cannot starve a quiet flow. Their inbound bytes are held while the quiet flow answers, and each is `CANCEL`led at the debt cap (the socket with close `1013`). A view that under-reports still pays the kernel's total, on its own flows.
8. An undeclared upgrade gets `403`, a wrong `Sec-WebSocket-Accept` gets `502`, an unmasked or oversized client frame is closed with `1002`, and `permessage-deflate` is never negotiated.

## Consequences

- **Positive.** One client parser, one frame codec and one dispatch path. Production needs no npm package, the developer types `blastit dev` and its dev pages are audited, and JVM can reuse `COST`.
- **Costs.** There are 4 more shim artifacts of about 1 MiB each, and each Node view takes about 45–90 MiB of RSS. S1 records the V8/libuv syscall census and denies `listen` on TCP in `View`. Every adapter gets a fixture, and the websocket frame checker is new code in `http`.
- **Still open, owner-visible:** Only `BLASTIT_MAX_CONNECTIONS` bounds upgraded sockets. There is no per-view cap. The 15 % hook budget and the unowned fraction stay unmeasured until S0.
- **Amendments, made in one pass after acceptance.**
  - `docs/frameworks/node/index.md`: bare `blastit`, `blastit dev` as the only command (with no proxy line and no `npm run dev`), the handler and `upgrade` recipes, the table and the fanotify floor.
  - `docs/reference/blastfile.md`: the `node`, `test` and `websocket` grammar.
  - `docs/reference/cli.md` and `docs/ci.md`: "the project's native test command" wherever `pytest -q` is written, and the "Python, PHP and static" line.
  - `docs/frameworks/index.md`, `docs/index.md`, `docs/blastfile.md`, `docs/getting-started.md` and `docs/deploy/index.md`.
- **Slices for `planner`.**
  - **S0 spike:** the shim loads on 22/24/26, `adapter-node`, Hono and `ws` work through the facades, SvelteKit's Vite dev server and HMR run inside a `View`-filtered view (including the esbuild child), the env and `/proc` test passes, and point 7's measurements are taken.
  - **S1:** grammar, LSP and tree-sitter for `node`, `test` and `websocket`, plus `blastit-view-node` spawn, pins and the seccomp census.
  - **S2:** the shim, the bootstrap facades, `upgrade` and the fixtures (#118).
  - **S3:** `COST` per send, admission before feeding, the unowned account, the kernel cross-check and the WebSocket path through `http` and the scheduler, with the starvation test.
  - **S4:** node2shell, native test-command detection, `--learn`/`check` attribution, shim distribution and the amendments (#119).
  - #100's "one more `Upstream`" wording goes to `strategist`.

## Review resolution

- **review-arch** (first draft). Accepted: a single charge per stream, the `u128` arithmetic, the full pin tuple, exec by fd, Rust-side header checks, a strict `COST`, the `fair.rs` mapping, no body hold, the `listen`/`setsid` cases, the census, an S0 spike, the ADR-0016 dependency and the `init`-time store. Answered: in-process frame decoding matches the existing views.
- **review-ux** (first draft). Accepted: the real dev loop (now one `blastit dev`, with Vite inside the view, per the owner, which retires the dev exception), a user-facing table, the amendment list, the handler recipe and the export precedence. Owner answers to Q1–Q3 were folded into points 5, 6, 8 and 9, and the owner's per-send model replaced point 7's interval split.
