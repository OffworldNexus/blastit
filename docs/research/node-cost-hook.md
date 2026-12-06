# Node per-flow CPU hook: measured overhead (#220, ADR-0018 point 7)

**Dated 2026-12-06, one run per Node version on this host.** The hook is implemented as ADR-0018 point 7 and the #219 decision specify: coalesced, no `init` hook of our own, unowned callbacks never guessed into a flow. The budget is **200 µs of added CPU per HTTP request** (the hook's overhead, the `delta` column), set by the owner in decision #460 (replacing the 100 µs of #219). It is **met at concurrency 32**, where the hook adds +150 to +171 µs per request, and **not met at concurrency 1**, where the measured +224 to +267 µs exceeds it on this host. The decision is recorded in [Owner decision](#owner-decision). The measurements below are unchanged from the run.

## Verdict

| Workload | Concurrency | Added CPU per request | Budget (200 µs) |
|---|---|---|---|
| HTTP echo-like | 32 | **+150 µs (Node 24), +171 µs (Node 22)** | within |
| HTTP echo-like | 1 | +224 µs (Node 24), +267 µs (Node 22) | **over** |
| websocket echo-like | 32 | +41 µs (Node 24), +39 µs (Node 22) | within |
| websocket echo-like | 1 | +37 µs (Node 24), +45 µs (Node 22) | within |

The attribution property holds on both versions (the attribution, propagation and wire-order suites pass on Node 22 and 24). The overhead is within 200 µs for HTTP at concurrency 32 and for websockets, and over it for HTTP at concurrency 1.

## What the hook does (as implemented)

- **Flows.** A stream's flow opens at its `REQ_HEAD` or `WS_CONNECT` and closes at its `DONE`. Each of its frames runs inside `Accounting.within(id, …)`, so the promises, timers, `nextTick`s and libuv callbacks it creates carry it through `AsyncLocalStorage` (S0 F8).
- **Switching.** An `async_hooks` hook with `before` and `after` and **no `init`** switches the running flow: `before` reads `getStore()`, `after` restores the previous flow. The thread clock (`threadCpuNs`) is read only when the running flow changes, at a send (`take`) and at close (`close`).
- **Sends.** Each frame a stream sends (`RESP_HEAD`, `RESP_BODY`, `RESP_END`, `RESP_ABORT`, `WS_ACCEPT`, `WS_SEND`) is preceded by `COST` for the CPU since the stream's last send, when that CPU is above zero. `DONE` is preceded by the final `COST`, so no `COST` follows a `DONE`.
- **Code.** `crates/blastit-view-node/bootstrap/accounting.mjs` (145 lines), used by `view.mjs` and `upgrade.mjs`. It reads no environment and takes its clock by constructor.

## Method

`crates/blastit-view-node/tests/bench/hook-overhead.mjs`, run by hand on each Node version against the built shim:

- **Workloads.** An HTTP echo-like request (a body of four chunks through a stream, six awaits, four `nextTick`s, four `setImmediate`s and two 0 ms timers, the `tally` counting 20 resumptions) and a websocket message round trip (an emitter, a writable, awaits and one `setImmediate`; 8 tallied). The tally counts the workload's own resumptions. It does not count the stream and promise machinery that also runs a hooked callback, so the true number of hooked callbacks per request is higher than shown, and the workload is lighter than the S0 echo, which counted about 28.
- **Off and on.** Off runs the workload and encodes the frames. On runs the same work inside a flow, with a `take` and a `COST` encode before each send, and closes the flow at `DONE`.
- **Measure.** `process.cpuUsage()` (user and system, this process), per request. Five interleaved repetitions of off and on, after a warm-up of 2000 requests, medians reported. Concurrency 32 (20 000 requests) and 1 (1 000 requests).
- **Host.** An 8-CPU host shared with other work. The one-minute load average was 15.3 before the Node 22 run, 9.8 between the two runs and 5.5 after the Node 24 run. The repetition spread in the off column is about ±30 %, so the medians carry the result, not any single run.

## Results

Node 22.23.5 (`node v22.23.5`):

```
workload  conc  callbacks/req  off us/req  on us/req  delta us  delta %
http        32          20.0        75.1      246.3     171.2    227.9%
ws          32           8.0        32.3       71.7      39.4    122.1%
http         1          20.0       267.8      534.6     266.8     99.6%
ws           1           8.0        60.7      105.5      44.8     73.9%
```

Node 24.23.0 (`node v24.23.0`):

```
workload  conc  callbacks/req  off us/req  on us/req  delta us  delta %
http        32          20.0        48.0      198.1     150.2    313.1%
ws          32           8.0        13.6       54.8      41.2    303.6%
http         1          20.0       226.9      450.4     223.5     98.5%
ws           1           8.0        14.4       51.2      36.8    254.8%
```

The `on` values for HTTP at concurrency 32 ranged 229.7 to 266.2 µs on Node 22 and 178.9 to 207.6 µs on Node 24. The budget is held against the added cost (the `delta` column), not against the `on` total.

## Where the cost goes

Not decomposed by this run. This run is one pass per Node version, and no ablation was done. What the numbers show:

- **Two clock reads per flow callback.** Between two callbacks the thread runs no flow, so each callback of a flow switches in (`before`) and back out (`after`), and each switch reads the thread clock. Coalescing removes the reads between callbacks that run nested inside one flow, and an HTTP echo's callbacks are not nested.
- **ALS and the hooks.** Each request makes one `AsyncLocalStorage.run` and each hooked callback makes a `getStore()` and a stack push and pop. Node's own `AsyncLocalStorage` is itself an `init` hook.
- **What the spike measured.** [node-s0-spike.md](node-s0-spike.md) (§"Where the cost is") split the increment on Node 24 at concurrency 32: the clock was 60 to 75 % of it, about 1.5 µs per read and about 68 reads per request, and the hook machinery itself about 35 µs. Its coalescing experiment reduced reads by about 60 % and still failed the gate. This run reproduces that order of magnitude, so the S0 decomposition is the best available account. It is not re-derived here.

## What is charged to no flow (the unowned exception)

A callback with no flow is **unowned**. Its CPU goes to the view's own budget `U` (ADR-0018 point 7), never to a client flow. The cases:

- A socket, timer, watcher or server made at startup, before any stream exists: the view's `view.chan` socket and `watchReadable` among them. Its callbacks have no flow, so the frames it reads are unowned until the dispatch brackets them as their stream's work.
- A pooled connection made before the request that uses it. The `pg` pool made at startup and driven from a callback is the case S0 §5 measured (`pool.query` callback form). Work created in one flow on a shared socket is charged to the flow that created it.
- A library that drops the async context (a callback not routed through `AsyncResource`). Node's `EventEmitter` runs a listener in the emitter's flow, not the listener's (S0 §5).
- The view's own frame reads (`codec.feed` and `drain`), which run before each frame is dispatched.
- CPU between callbacks: libuv processing and the V8 microtask checkpoint, which run while no flow is set.
- Frames of a stream already closed (a late `WINDOW`, a late timer after `CANCEL`). They send nothing, and their CPU goes to the view's unowned budget `U`, never to a client flow.

The implementation's tests show this. A callback of a startup socket that spins 40 ms charges no flow (`a_callback_of_a_socket_made_at_startup_is_unowned`), and a cancelled stream's late 60 ms charges no later flow (`a_cancelled_streams_late_callbacks_charge_nothing_after_done`).

## Owner decision

The owner decided in #460 to set the HTTP accounting budget at **200 µs of added CPU per request** (the hook's overhead, the `delta` column), replacing the 100 µs of #219. That is option (A) below, with the per-flow model unchanged. The HTTP echo meets 200 µs at concurrency 32 on this host (+150 to +171 µs), and does not at concurrency 1 (+224 to +267 µs). The websocket echo meets it at both concurrencies (+37 to +45 µs). The other options were not taken:

- **(A) Re-set the budget to a measured number**, about 150 µs at concurrency 32 on this host, keeping the per-flow model. **Taken**: 200 µs of added CPU per request (#460).
- **(B) Cut the hooked callbacks per flow**, the ALS and promise hooks (not taken). It was the spike to run only if the HTTP budget had to stay at 100 µs, and #460 re-set it.
- **(C) Hold the flow across the unowned gaps** (not taken). It guesses unowned CPU into a flow, which ADR-0018 point 7 forbids.
- **(D) Take the accounting out of the JS thread** (not taken). It breaks the shim's no-threads rule.

Not done: re-measurement on target hardware (the #460 recommendation).

Concurrency 1 (+224 to +267 µs) remains over 200 µs on this host; #460 does not say whether that is accepted, so the budget is stated and verified at concurrency 32.

The shipped code is the coalesced design, so the numbers above are its real cost and nothing is hidden behind a flag.

## Sources

- [ADR-0018](../decisions/ADR-0018-node-integration.md) point 7 (the model, the budget and the unowned rule), and the #219 decision (coalesced: read the clock only when the flow changes, no own `init` hook).
- [node-s0-spike.md](node-s0-spike.md) F8 (`AsyncLocalStorage` delivery), F9 (the flush before `DONE`), §5 (propagation), §6 (the unowned fraction) and the 15 % gate (superseded by the absolute budget).
- Measured here: `crates/blastit-view-node/tests/bench/hook-overhead.mjs` on Node 22.23.5 and 24.23.0.
