# #667 prototypes: the dev log stream on real frameworks (throwaway, not merged)

Every capture comes from the **real `blastit` binary** (the #614 debug build, `blastit 0.2.1`), serving real framework apps under `blastit dev`:
Flask 3.1, Django 6.1, structlog 26.1, loguru 0.8 on CPython 3.13; Node 26 with pino 9 and winston 3; SvelteKit 3 on Vite 8; PHP 8.4 NTS with Monolog 3.

- `casts/<fw>-today.cast` / `.png` is **today's** terminal: the pretty log as the binary prints it.
- `casts/<fw>-proposal-{80,120}.cast` / `-dark.png` / `-light.png` / `.txt` is **the proposal**. It is the same run's JSON event stream (`casts/<fw>.events.jsonl`), drawn by `tools/logview.py`, a stand-in for Blastit's renderer.
- `casts/<fw>-proposal-80-ascii.*` is the same with `NO_COLOR` and ASCII glyphs.
- `casts/python-chains.txt` is the Python chained/grouped exception decision table, applied by `lab/chain_lab.py` to **real exception objects** raised through Flask, Django and FastAPI test clients.

Reproduce one framework: `tools/cap.sh flask apps/flask /products /cart /checkout /checkout /products`, then `tools/render_all.sh flask`. The paths inside the scripts point at the scratch dirs of this run. `tools/rec.py` records a pty as an asciicast v2, and `tools/cast2png.py` renders a cast to PNG with pyte and Pillow.

## Best casts

| What | Cast |
|---|---|
| Today vs proposal, Flask | `flask-today-dark.png` vs `flask-proposal-80-dark.png` |
| Django with a `django.request` console handler: dedup, plus the DB wrapper rule | `djangolog-proposal-80-light.png` |
| SvelteKit `load` throw with a `cause` | `sveltekit-proposal-80-light.png` |
| PHP uncaught chained exception, warning, `error_log` | `php-proposal-120-dark.png` |
| Monolog | `monolog-proposal-80-dark.png` |
| pino and winston JSON lines | `nodelog-proposal-80-dark.png` |
| uvicorn `INFO:` on stderr stays grey | `fastapi-sim-proposal-80-dark.png` |
| ASCII / `NO_COLOR` | `flask-proposal-80-ascii.txt` |

## What the captures showed

1. **One failing request becomes 4 lines** for every framework: the request row, the core error, `at … ./file:line ← your code`, and the cause. Today the same failure is 14 to 140 `WARN app.output` rows.
2. **Levels from recognised loggers keep stderr quiet.** uvicorn `INFO:`, Python `logging`, structlog, loguru, pino/winston JSON (`level` 30 → INFO) and Monolog `channel.INFO` get a grey bar. Only real warnings and unrecognised stderr are orange. PHP `error_log` has no level, so it stays orange.
3. **Pipes lose the race against the request row.** structlog's `checkout failed` arrived after the `✗ 500` row it belongs before. App output travels on a pipe to init, while the request row comes from the scheduler. In dev, the design ships the app's output on the request's own channel. `logview.py` simulates that ordering (`settle()`): it moves a line that arrived at most 15 ms after a row back before it. `--raw-order` shows today's order.
4. **Apps write their own colour codes into pipes.** structlog, loguru and uvicorn do. The renderer strips SGR codes and escapes every other control sequence.
5. **Long lines are split by the 2048-byte event cap.** A pino error line with its stack was split, which broke its JSON. Parts are joined before a line is classified.
6. **Two runtimes print nothing usable without the design's adapters:**
   - Django with DEBUG off prints nothing for a 500 (`django-proposal-80` shows a bare `✗ 500`);
   - a raw Node `throw` prints only `stream N failed: Error` (`node-proposal-80`).
7. **Express 4 and 5 crash on every request under the Node view.** The error is `TypeError: Cannot read properties of undefined (reading 'removeListener')`, on an `IncomingMessage` (`express-today.cast`, `express5-today.cast`). This is a separate bug.
8. **loguru's default `diagnose` prints variable values inside tracebacks**, for example `└ <function price_of …>`, which is a log-leak risk.
9. **FastAPI is ASGI and Blastit's Python views are WSGI**, so FastAPI was captured standalone (`fastapi-uvicorn.cast`). `fastapi-sim` feeds those real lines into the lane, to show classification only.
