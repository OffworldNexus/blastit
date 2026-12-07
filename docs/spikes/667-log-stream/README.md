# #667 prototypes: the dev log stream on real frameworks (throwaway, not merged)

Every capture comes from the **real `blastit` binary** (the #614 debug build, `blastit 0.2.1`), serving real framework apps under `blastit dev`:
Flask 3.1, Django 6.1, structlog 26.1 and loguru 0.8 on CPython 3.13; Node 26 with pino 9 and winston 3; SvelteKit 3 on Vite 8; PHP 8.4 NTS with Monolog 3.

**How to read the files:**
- `casts/<fw>-today.cast` / `.png`: **today's** terminal, the pretty log as the binary prints it.
- `casts/<fw>-proposal-{80,120}.cast` / `-dark.png` / `-light.png` / `.txt`: **the proposal**. The same run's JSON events (`casts/<fw>.events.jsonl`) are drawn by `tools/logview.py`, a stand-in for Blastit's renderer.
  - The stand-in keeps the events in **arrival order**. It reorders nothing, and no time window is involved.
  - Every proposal output is **drawn by the stand-in, not printed by `blastit`**.
- `casts/<fw>-proposal-80-ascii.*`: the same with `NO_COLOR` and ASCII glyphs (as on `TERM=dumb`).
- **The one simulation.** A printed traceback is turned into a tree under the **very next** row of its view, and only when that row is a 5xx; otherwise it is discarded, never re-attached. This simulates the design's **request-tagged NOTE**, which is exact; Blastit itself never joins by route or position. It is done only where the design has a hook (an uncaught exception, a standard-library `logging` record, loguru's sink, PHP's error callback, Node's `console.error`/catch). structlog's own printer has no hook, so its traceback stays plain lines.
- **Two "simulated adapter" variants fill data gaps today's binary has:**
  - `django-sim-adapter-*` is Django with DEBUG off, plus the NOTE that the adapter's `got_request_exception` hook sends. It uses the djangolog run's events, with the `django.request` log lines removed, the in-request lines moved ahead of their row and given their `logging` level, as the adapter's `OUT` frames would deliver them.
  - `node-sim-adapter-*` is a raw Node `throw`, plus the NOTE carrying `err.stack`. The bare `stream N failed: Error` line is replaced by the same error's stack, taken from the `/logged` request.
- `casts/python-chains.txt`: the Python chained/grouped exception decision table, applied by `lab/chain_lab.py` to **real exception objects** raised through Flask, Django and FastAPI test clients.

Reproduce one framework: `tools/cap.sh flask apps/flask /products /cart /checkout /checkout /products`, then `tools/render_all.sh flask`. The scripts' paths point at this run's scratch dirs.

## Best casts

| What | Cast |
|---|---|
| Today vs proposal, Flask | `flask-today-dark.png` vs `flask-proposal-80-dark.png` |
| Django: a logged trace shown once, and the DB wrapper rule | `djangolog-proposal-80-light.png` |
| Django with DEBUG off, simulated adapter | `django-sim-adapter-proposal-80-dark.png` |
| SvelteKit `load` throw with a `cause` | `sveltekit-proposal-80-light.png` |
| PHP: uncaught chained exception, warning, `error_log` | `php-proposal-120-dark.png` |
| Monolog: a logged error with no request, tree in the lane | `monolog-proposal-80-dark.png` |
| pino and winston JSON lines | `nodelog-proposal-80-dark.png` |
| uvicorn `INFO:` on stderr stays grey | `fastapi-sim-proposal-80-dark.png` |
| An order that looks wrong, left as it arrived (structlog) | `structlog-proposal-80-dark.png` |

## What the captures showed

1. **One failing request is 4 lines** in every framework: the request row, the core error, `at … ./file:line ← your code`, and the cause. Today it is 14 to 140 `WARN app.output` rows.
2. **Recognised logger levels keep stderr quiet.** uvicorn, Python `logging`, structlog, loguru, pino/winston JSON and Monolog `INFO` are grey. PHP `error_log` has no level, so it stays orange.
3. **Arrival order can look wrong for output that travels through a pipe.** structlog's `checkout failed` arrived after its `✗ 500` row. The renderer shows it as it arrived, and nothing is reordered.
4. **Apps write their own colour codes into pipes** (structlog, loguru, uvicorn). The renderer strips them.
5. **Long lines are split by the 2048-byte event cap.** Parts are joined before classification.
6. **Some data does not exist without the design's adapters:**
   - Django with DEBUG off prints nothing for a 500;
   - a raw Node `throw` prints only `stream N failed: Error`.

   See the `*-sim-adapter` casts.
7. **Express 4 and 5 crash on every request under the Node view** (`removeListener` of undefined on `IncomingMessage`). This is a separate bug.
8. **loguru's `diagnose` prints variable values inside tracebacks.**
9. **FastAPI is ASGI and was captured standalone.** `fastapi-sim` shows the classification only.
