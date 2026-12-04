# Node view spike (#173, ADR-0018 S0): how to reproduce

This is throwaway evidence code for ADR-0018. It is not shipped: nothing in
`crates/blastit` depends on it. Everything runs unprivileged on Linux.

## Prerequisites

- Node 22, 24 and 26 under `~/.nvm/versions/node` (`nvm install 22 && nvm install 24 && nvm install 26`).
- The napi shim and the driver are built by `run.py` from their own manifest, outside the
  root workspace: `cargo build --manifest-path crates/blastit-node-shim/Cargo.toml --features node`
  (and `--features spike --example spike_driver`). The crate has its own `Cargo.lock`
  (committed) and target directory (`crates/blastit-node-shim/target`, ignored), so
  `make fast-check` does not build it.
- `uv` (the scripts run with `uv run --no-project`) and `cargo` (stable).
- `docker` for the PostgreSQL 18 container (`postgres:18`), needed by `--propagation`,
  `--unowned`, `--bench` and `--coalesce`. The container listens on a unix socket in
  `out/pgsock`, with trust auth, no password, and no TCP listener.
- `strace`, for `--census` only.

## Commands

| Command | What it runs | Time (this host) |
|---|---|---|
| `uv run --no-project e2e/node-spike/run.py` | the default: shim load on 22/24/26, the pass-1 fixtures, Vite dev with a real Svelte edit and an HMR `update`, the docs' recipes (React Router, Hono via `@hono/node-server`), and the docs probes | about 30 s |
| `uv run --no-project e2e/node-spike/run.py --census` | strace census of the view's process tree (driver and client excluded), four scenarios, Node 24 | about 2 min |
| `uv run --no-project e2e/node-spike/run.py --propagation` | async-context propagation through real `pg`, Node 22 and 24 | about 2 min |
| `uv run --no-project e2e/node-spike/run.py --unowned` | U/K for a quiet view with and without Vite, and a busy one (`pg`, `ws`, Vite, one HMR edit), 30 s windows, Node 24 | about 2 min |
| `uv run --no-project e2e/node-spike/run.py --bench 2>&1 \| tee out/run-bench-full.txt` | the hook's overhead against the 15 % target (ADR-0018 point 7(2)): HTTP echo, GET hello and ws echo, modes `off`, `on`, `als` and `noclock`, five interleaved repetitions, Node 22 and 24 | about 1 h |
| `uv run --no-project e2e/node-spike/run.py --bench --bench-nodes 22,24,26` | the same, adding Node 26 | longer |
| `uv run --no-project e2e/node-spike/run.py --coalesce` | pass 4, an experiment (not the point 7 answer): HTTP echo and ws echo at 1 and 32, Node 22 and 24, modes `off`, `on`, `coalesce` and `coalesce-f64`, five interleaved repetitions, plus the two-flow attribution test (3 repetitions per mode), the books closure, and a clock micro-benchmark. Writes `out/coalesce/` | about 45 min |
| `uv run --no-project e2e/node-spike/run.py --bench-summary` | recomputes the bench summary and its 15 % checks from `out/bench/results.jsonl`, and the pass 4 summary from `out/coalesce/` when present (no measurement, a few seconds) | seconds |
| `uv run --no-project e2e/node-spike/run.py --bench-quick` | a smoke run of the bench: two repetitions of 2,000 units, not for numbers | about 4 min |

Each command prints the checks (`PASS`/`FAIL`) and exits 1 when one fails. A
failed 15 % check is a result, not a harness error.

Console output goes to stdout only. Keep it with `tee`, as the `--bench` row does; the
other commands write `out/run-*.txt` only when you tee them, for example
`uv run --no-project e2e/node-spike/run.py --coalesce 2>&1 | tee out/run-coalesce.txt`.
`--bench-summary` reads `out/run-bench-full.txt` for the load line and works without it.

## Where the outputs are (`out/`, gitignored)

- `out/run-*.txt`: the console output, when the command was run through `tee` (see above).
- `out/docs-probes.json`: what the real artefacts export (SvelteKit, React Router, Hono).
- `out/propagation/table-node-NN.json`: the propagation rows per Node major.
- `out/unowned/summary.md` and `records.json`: the U/K table.
- `out/bench/results.jsonl`: one line per measured view (every repetition).
- `out/bench/summary.md`: the medians, overheads and counters per mode.
- `out/census-*.txt`: the census tables. `out/census-raw-*.log` are the raw strace logs.
- `out/census-*-strace-c.txt`: `strace -f -c` summaries of the whole tree.
- `out/coalesce/summary.md`: pass 4 (medians, overheads, clock micro-benchmark, books
  closure, attribution table). `results.jsonl` is one line per measured view;
  `attribution.jsonl` one per attribution run (every flow's truth and charge);
  `meta.json` the host load and the micro-benchmark.

## How the measurement is made

- Accounting modes are the bootstrap's `--accounting` flag (`bootstrap/view.mjs`):
  `on` (the ADR's point 7: an `async_hooks` hook, COST before every send, the flow
  stored on each resource), `als` (the lighter variant: no init hook, the flow read
  from `AsyncLocalStorage` in before/after), `off` (no hook and no COST, the
  baseline) and `noclock` (an experiment: the full hook with no `threadCpuNs` reads,
  so the gap from `on` is the clock syscalls alone).
- Pass 4 experiments, in the same bootstrap (`--accounting coalesce` and
  `coalesce-f64`). The thread clock is read only when the owner of the running slice
  changes (a callback whose flow differs from the previous callback's), at each send
  (COST) and at each flow close. Consecutive callbacks of one flow share one slice, so
  the CPU spent between them (libuv idle or frame parsing) is charged to the last
  owner: that is the accuracy cost. `coalesce-f64` reads the clock through the shim's
  `threadCpuNsF64()` (a number, not a BigInt), to measure the BigInt allocation alone.
  Attribution (`fixtures/attribution/server.mjs`, driver scenario `attribution`): one
  flow spins 50 ms in its handler, eight quiet echo flows run concurrently. The truth is
  each handler's own `threadCpuNs` delta. A handler's delta excludes the facade's
  per-request work and its send, so the quiet flows' gap is that work, not a
  misattribution; the spinning flow's gap is the send and the hook.
- The `wallclock` mode is a lighter-variant experiment (not ADR point 7): the same
  hook, marking `performance.now()` (a vDSO clock) instead of `threadCpuNs()`. Run it by
  hand with the driver, for example
  `out/bin/spike_driver --node <node 24> --bootstrap e2e/node-spike/bootstrap/view.mjs --shim out/blastit_node_shim.node --scenario bench --bench http-echo --concurrency 32 --units 50000 --warmup 3000 --runs 1 --accounting wallclock --scratch <dir> --secret-file <dir>/credential --entry e2e/node-spike/fixtures/hono/server.mjs`
  (the `<dir>` needs a `credential` file, mode 0600, with any text in it).
- Each measurement is a fresh view, warmed up with 3,000 units, then one measured
  run. Repetitions are interleaved: each round runs every mode once, so drift on a
  shared host hits every mode alike.
- The units: HTTP echo is `POST /echo` with 1 KiB, 50,000 requests at concurrency 1
  and 32. GET hello is `GET /hello` at concurrency 32 only (a documented reduction:
  concurrency 1 was not run). ws echo is 128-byte text messages, 100,000 per run, on
  1 and 32 sockets.
- CPU per unit is the view process tree's CPU from `/proc` (its threads and live
  children). The hook's own books are in `out/bench/results.jsonl` (`end` block).
- The host is shared: the load average is printed with each summary. The
  repetitions are the protection, and the medians are what is reported.
- Each bench result carries `driver_cpu_ns` (the supervisor's own CPU over the same timed
  loop, `getrusage`) next to `tree_cpu_ns`. COST decoding runs inside that loop, so the
  supervisor's cost includes it. Results written before this field lack it.
- The environment check: the credential file and a per-run canary set in the supervisor's
  environment must be absent from the view's `process.env` and `/proc/self/environ`. The
  driver builds the view's environment from a fixed list. `/proc/<ppid>/environ` is the
  supervisor's own (same uid), so it is not asserted.

## Files

- `bootstrap/view.mjs`: the view bootstrap (facades, the websocket facade, the
  accounting, `--mode=vite`).
- `client/hmr-client.mjs`: the browser stand-in for the dev scenario (fetch and the
  real `ws` package).
- `fixtures/`: SvelteKit (adapter-node and dev, `pg`, `ws`), Hono (fetch object and
  `@hono/node-server`), the `ws` echo, the propagation probe, and the React Router
  recipe. The React Router scaffold is created by `run.py` with `create-react-router@8.5.3` and is gitignored.
- `../../crates/blastit-node-shim/examples/spike_driver.rs`: the supervisor driver.
  It plays stage 1 (`ChildPlan`, `Filter::Seccomp(View { egress: false })`, the
  `execveat` by descriptor), speaks view.chan, and runs the scenarios.
