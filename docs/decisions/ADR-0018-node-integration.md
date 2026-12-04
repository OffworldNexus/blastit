# ADR-0018: Node Views: a Managed Process Speaking `view.chan` Through a napi-rs Shim, Facades Instead of Node's Parser, and Interval-Reconciled CPU Fair Queuing

- **Status:** Proposed. It depends on [ADR-0016](ADR-0016-view-crates-over-wire.md) (Proposed) being accepted.
- **Date:** 2026-12-04
- **Node:** #101 (epic #100). Unblocks #118 and #119. Supersedes, in part only, [ADR-0009](ADR-0009-runtime-providers-and-capability-gating.md) and `docs/design/backend-runtimes.md` R23's **reverse-accept `HttpUpstream`** transport for Node (JVM is not decided here). The stage-0 `execve` barrier, pins, `SeccompRole::View` and R19's kernel-bounded charge stand.
- **Owner:** architect
- **Inputs:** issue #101 (owner direction and the settled CPU and trust clarifications), `docs/frameworks/node/index.md` (#116, `6b1315d`), [ADR-0016](ADR-0016-view-crates-over-wire.md), [ADR-0017](ADR-0017-universal-distribution.md), `crates/blastit-frame/src/frame.rs`, `crates/blastit-scheduler/src/fair.rs`.

## Context

Frameworks built by Vite ship a Node handler: `(req, res) => void` (SvelteKit `adapter-node` `handler.js`, React Router `createRequestListener`, Nitro's `node-listener` preset) or a `fetch` object (Hono). The owner asked for napi-rs/neon so that Blastit replaces Node's HTTP listening and parsing, and then settled two points that cannot be traded away: **(1)** no parser and no credential may share an address space with app code, and **(2)** fair queuing charges CPU time only. CPU is sticky per flow and replenished per interval, and the client's reads never feed it. An app that calls `init()` from its own `node` process has already received the parent's environment, `DATABASE_URL` included, and `/proc/self/environ` keeps that copy whatever `delete process.env.X` does. So the process that runs app code must be `execve`d by Blastit, never the other way round.

## Decision

1. **Topology: a Blastit-managed Node process per view, with no app-side `init()` and no fd handoff.**
   - Stage 1 forks the view and enters `ChildPlan` (`DropTo(uid)`, or `Shared` in dev, plus `Seccomp(View { egress })`).
   - It `execveat`s the pinned `node` by fd (`AT_EMPTY_PATH`) with the swapped environment. `ALWAYS_STRIP` already removes `NODE_OPTIONS` and the rest of that family.
   - It runs `node --disable-proto=delete <runtime>/bootstrap/view.mjs`. `bootstrap/` is `0444` in a `0555` directory, and `blastit-view-node` owns it.
   - Blastit already owns the listener, and `http` parses under its own uid. Handing a socket *from* Node would point the wrong way, because that process would have been started with the secrets.
2. **Transport: `view.chan`, never HTTP to Node.** No client byte reaches `llhttp`. The bootstrap reads frames from the inherited fd through `net.Socket({ fd })`: libuv owns the I/O and the event loop never blocks. It hands the bytes to a **sans-IO napi-rs shim** (`crates/blastit-node-shim`, `cdylib`) that links the canonical `blastit-frame` codec and `blastit-view` `Credit`. The leaf extracts a sans-IO core if `flow` is I/O-bound, and the codec is never copied. The shim also exposes `threadCpuNs()` (`CLOCK_THREAD_CPUTIME_ID`). It has no threads, no tokio and no knowledge of secrets. Decoding scheduler frames inside the app's process is exactly what the WSGI and PHP views do today: the invariant concerns the **client-facing** parser, and that stays in `http`. One process multiplexes `max_inflight = view_worker_cap` streams by `req_id`, and [ADR-0015](ADR-0015-multi-worker-views.md) adds processes. Dispatch is unchanged, and accounting gains `COST` (point 7).
3. **Facades are the compatibility layer.** The bootstrap gives each request an `IncomingMessage` (a `Readable` with `headers`, `rawHeaders`, `method`, `url`, `httpVersion` `1.1`, and a `socket` stub carrying `remoteAddress`/`encrypted` from `REQ_HEAD`) and a `ServerResponse` (`writeHead`, `setHeader`, `write`, `end`, `flushHeaders`, and `drain` mapped from `WINDOW`). The `fetch` shape gets a `Request`/`Response` pair over the same streams. Header sanitising stays in Rust on the scheduler side, on `RESP_HEAD` (CR/LF, `X-Accel-Redirect` and the others become `502`). The facades are never trusted to do it.
4. **Binding and pins.**
   - napi-rs (MIT, Node-API 9) builds one `libblastit_node-<arch>-<libc>.node` per `{x86_64, aarch64} × {gnu, musl}`. The ABI is stable across Node majors, so the file ships beside the PHP and Python shims in every archive and wheel ([ADR-0017](ADR-0017-universal-distribution.md)). **No npm package** is needed for production.
   - `node` comes from P3's candidate list (fixed directories in production, `PATH` in dev) or from `BLASTIT_NODE`, and must be `>= 22` (22, 24 and 26). A missing or older `node` is a stage-0 refusal that names `BLASTIT_NODE`.
   - `node`, the shim, the bootstrap and the entry are pinned by `(st_dev, st_ino, st_size, st_ctime)`. Each must be owned by a uid other than the view's and must not be group- or other-writable (R7). The shim loads through `process.dlopen(m, "/proc/self/fd/<n>")`.
5. **Spellings: `entrypoint node "<file>"` confirmed. Bare `blastit` replaces `blastit serve --backend node`.**
   - Grammar: `entrypoint → 'entrypoint' ( 'python' STRING block? | 'php' STRING | 'node' STRING )`. The path is relative to the `Blastfile`, ends in `.mjs`, `.js` or `.cjs`, and holds no `..`.
   - Blastit takes the named export `handler`, else `default`. `handler` wins when both exist, and the boot line names the export it chose. The export must be a `(req, res)` function or an object with `fetch`. Anything else is a refusal from the view, after the barrier, that names the exports found. `check` never imports the module with CI secrets in its environment.
   - When an adapter emits no such module (React Router, Nitro), the documented shape is a three-line `server/handler.mjs` the user owns.
   - The `entrypoint` line *is* the Node selection. There is no `serve` command, and ADR-0016 rejected a runtime `--backend` flag.
6. **Developer loop: plain Vite plus one proxy line. No `blastit-vite`, no plugin and no `middlewareMode` in 0.2.2.**
   - Any of those would make Blastit load app SSR into Vite's process, next to Vite's parser and the user's environment.
   - Two URLs, three commands: `npm run dev` (5173: Vite, HMR and its own page SSR), your framework's build in watch mode, and `blastit dev` (8080: the `Blastfile`, which serves the **built** handler). [ADR-0014](ADR-0014-dev-fanotify-live-reload.md) reloads on each rebuild, and a reload whose entry fails to import keeps the previous process and prints the error.
   - The proxy line sends the paths of the API views to 8080, so client-side calls are audited. Proxying page paths as well would serve the built HTML and lose HMR.
   - `vite preview` inherits the same `server.proxy` through `preview.proxy`.
   - **Dev-only exception, stated:** pages that Vite renders on 5173 run your code in Vite's process with your environment. Blastit makes no claim about them, and `blastit dev`, `check` and production are the audited surfaces.
7. **Fair queuing: CPU only, sticky per flow, reconciled every 250 ms against the kernel.**
   - **Attribution (approximate).** Each stream's handler runs inside `AsyncLocalStorage.run(flow)`. An `async_hooks` hook marks `threadCpuNs()` in `before`/`after` and charges each delta to the flow captured at `init` for that async id, so `await` continuations and timers count to their flow. A strictly decoded view→scheduler frame `COST` (`0x0D`, `cpu_ns u64`) carries the **cumulative** per-stream total, at most once per interval per changed stream. A decrease is ignored, and `COST` is never forwarded raw.
   - **Truth.** Every interval the scheduler takes the view's CPU delta `D` from R19's floor: `/proc/<pid>/stat` utime+stime+cutime+cstime, which keeps exited threads, together with the summed per-task schedstat, failing closed to the ceiling. Each flow's attributed delta `aᶠ` is clamped to `≤ D`. Then, in `u128`, `chargeᶠ = ⌊D·aᶠ/Σa⌋`, and the remainder goes to the flow with the largest `a`. When `Σa = 0`, flows active in that interval split `D` equally.
     - The interval therefore always charges exactly `D`. Unattributed work (GC, libuv's pool, timers outside any request) is spread over the active flows and never dropped, and an app can move cost only between its own flows.
     - A stream is charged **once**: by its interval shares while it lives, then by the unreconciled remainder at `RESP_END_COST`, whose `cpu_ns` is the final cumulative value and is never charged on top.
   - **Mapping to `fair.rs`.** Charges are added to the flow's `used`. Each interval, `v` advances by `D / n_active`: that advance is the equal per-interval budget, and an idle flow costs nothing. `BLASTIT_FQ_BURST` caps banking. Admission orders by lowest `used`, as it does today. Under contention, a flow with `used − v ≥ BLASTIT_FQ_MAX_DEBT` (the clamp `fair.rs` already applies) receives `CANCEL` for its streams. That is the only lever against request-scoped timer CPU, it adds no knob, and the client's reads never enter the charge. CPU that belongs to no stream has no flow to cancel, and its lever is worker recycle.
   - **Spike gate.** If the hook costs more than 15 % throughput on a hello-world handler, attribution falls back to marks at frame and facade boundaries. The interval total stays exact either way.

```mermaid
flowchart LR
    client(["client"]) --> http["http<br/>parser, own uid"]
    http --> sched["scheduler<br/>fair.rs, COST reconcile"]
    sched -- "view.chan frames" --> boot
    subgraph view["view uid, seccomp View, swapped env"]
        boot["bootstrap.mjs<br/>napi shim: codec, thread clock"] --> app["app handler<br/>(req, res) facades"]
    end
    sched -. "/proc CPU every 250 ms" .-> view
    app -- "0600 socket" --> dbproxy["dbproxy<br/>holds the credential"] --> pg[("PostgreSQL")]
```

**Can a compromised app read the secrets or touch the parser?** No.
- The Node process starts from the secret-free stage-1 image. `process.env` and `/proc/self/environ` show a `DATABASE_URL` that names the `0600` proxy socket and carries no password. The credential lives only in `dbproxy`, under another uid.
- The client-facing parser runs in `http`, under another uid. The app sees only frames the scheduler already validated, and response headers are re-checked in Rust.
- What it keeps is what its uid allows: read `manifest_dir` (keep secrets out of `.env`), spawn children in its own process group (`setsid` is `EPERM`), and misreport how CPU splits among its own flows, never the total.
- In `npm run dev` (5173), Vite, not Blastit, runs your pages (point 6).

## Compatibility contract (the page states the same rows)

| You use | 0.2.2 |
|---|---|
| `npm run dev` with HMR | yes, unchanged; one `server.proxy` line sends API paths to `blastit dev` |
| `vite preview` | yes, through the same proxy line |
| Build output: `dist/client` files | yes, a `static` mount |
| SSR through `adapter-node`, React Router, Nitro `node-listener`, Hono | yes, through a `handler`/`default` export (a three-line module where the adapter has none) |
| Streaming responses, server-sent events | yes |
| Websockets | no: an upgrade answers `502` |
| An app that starts its own server (`listen()`) | no: the view has no network listener, and the call fails |
| `blastit check` running your Node tests | pending owner question Q1 |
| Node on the host | `node` 22, 24 or 26 on `PATH`, or `BLASTIT_NODE`; production runs `npm ci --omit=dev && npm run build` first |

## Rejected alternatives

| Alternative | Why not |
|---|---|
| (a) An addon that parses in the app's process | Breaks invariant 1 outright (the owner settled it). |
| (b) App `init()` + `SCM_RIGHTS` handoff to the supervisor | Node was started with the secrets (invariant 2). Blastit already owns the listener, so the handoff buys nothing. |
| (c) Reverse-accept `HttpUpstream` (R23) | `llhttp` would re-parse Blastit's bytes: a second parser and a differential, plus the second dispatch path that ADR-0016 removed. |
| (d) `blastit vite dev` with `middlewareMode`, or a Vite plugin | Blastit would run app SSR in Vite's process. One proxy line keeps `npm run dev` exactly as it is. |
| (e) A pure-JS frame codec | A second strict decoder and credit machine to keep identical to `blastit-frame`, and no thread clock. |
| (f) neon or raw `node-api` | neon moves more slowly. Raw `napi-sys` means hand-written `unsafe` for no gain. |
| A byte, frame or readback quantum, or holding back body delivery | Settled: CPU only. Bytes belong to flow control. |

## node2shell (#119) must prove, end to end against the real binary

1. From inside the handler, `process.env`, `/proc/self/environ`, `/proc/<ppid>/environ` and `/proc/1/environ` hold no credential, and no error text does either.
2. With `egress` off, a reverse shell and `169.254.169.254` are refused. With `egress` on, `listen()` on a TCP port fails. `setsid()` is `EPERM`, and children die with the view.
3. A request-controlled `NODE_OPTIONS`, `LD_PRELOAD` or `__proto__` (in a header, the query or a JSON body) changes nothing, and `({}).__proto__ === undefined`.
4. `/@fs/…`, `/@vite/…`, `..` and dotfile paths never serve a file through `blastit dev` or production.
5. Smuggling (`CL`+`TE`, duplicate `CL`, obs-fold) never reaches the handler, `rawHeaders` holds exactly one `Host`, and a response header the app injects is a `502`.
6. Rewriting or swapping `node`, the entry, the shim or the bootstrap after boot is refused at the pin.
7. A request that spins on a timer cannot starve a quiet one: the quiet flow keeps answering, the spinner is `CANCEL`led under contention, and Σcharged equals `D` in every interval.

## Consequences

- **Positive.** Invariants 1 to 3 hold, with one client parser, one frame codec and one dispatch path. Production needs no npm package, and `npm run dev` changes by one config line. JVM can reuse `COST` later.
- **Costs.** There are 4 more shim artifacts of about 1 MiB each, and each Node view takes about 45–90 MiB of RSS (ADR-0009 lazy spawn and watermark eviction). The `View` filter must cover V8/libuv: S1 records the syscall census and denies `listen` on TCP in every `View`. Every adapter in the table gets a fixture.
- **Amendments, made in one pass after acceptance.**
  - `docs/frameworks/node/index.md`: `blastit serve --backend node` becomes `blastit`, plus the watch build, the two URLs, the dev exception, the handler recipe, the table and the fanotify floor in the warning.
  - `docs/reference/blastfile.md`: the grammar and the "Python, PHP or static" sentences.
  - `docs/reference/cli.md`: "One binary serves Python, PHP and static", and the `Serve` handoff line.
  - `docs/frameworks/index.md`, `docs/index.md`, `docs/blastfile.md`, `docs/getting-started.md` and `docs/deploy/index.md`.
- **Owner questions.**
  - **(Q1)** Should `blastit check` for `entrypoint node` run `npm test` with the live URL exported, or does a Node project keep `pytest`?
  - **(Q2)** Is the dev loop of three commands and two URLs acceptable, or must `npm run dev` start everything? That would mean a `package.json` script, never a Vite plugin.
  - **(Q3)** Does websocket `upgrade` stay out of 0.2.2?
- **Slices for `planner`.**
  - **S0 spike:** the shim loads under `node` 22/24/26, a facade serves `adapter-node` and Hono end to end, the env and `/proc` test passes, and the hook overhead is measured.
  - **S1:** `entrypoint node` in the grammar, LSP and tree-sitter, plus `blastit-view-node` spawn, pins and the seccomp census.
  - **S2:** the shim, the bootstrap facades and fixtures (#118).
  - **S3:** `COST` and the interval reconciliation in `fair.rs`, with the starvation test.
  - **S4:** node2shell, `--learn`/`check` attribution, shim distribution and the amendments (#119).
  - #100's "one more `Upstream`" wording is superseded, and the change is escalated to `strategist`.

## Review resolution

- **review-arch.** Accepted: the double charge, the `D` arithmetic, the full pin tuple, `node` exec by fd, Rust-side header checks, a strict `COST`, the `fair.rs` mapping, dropping the body hold, the `listen`/`setsid` cases, the seccomp census, an S0 spike with the slices split, the ADR-0016 dependency and the init-time store. Answered, not changed: decoding frames in-process matches the existing views (point 2), and `D` keeps R19's accepted definition.
- **review-ux.** Accepted: the real command count, the dev exception and its scope, a user-facing table with explicit statuses plus `check` and Node rows, the full amendment list, the handler recipe, the export precedence, the reload that keeps the last good handler, and Q2. The CANCEL question became an architect decision.
