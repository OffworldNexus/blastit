# #614 idea (b): dev error page for a 5xx, prototype results

Throwaway prototype, never merged. Dev boot only (`blastit dev`). Production answers are
produced by the same code paths with the new branches off (see "Production identity").

- Scratch: `/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/proto-b/`
- Captures: `…/proto-b/captures/` (`curl-<tag>.txt`, `term-<tag>.clean.txt`, `dom-<tag>.html`)
- Screenshots: `…/proto-b/shots/bin-<case>.png` (after), `…/proto-b/shots/bin-before-<case>.png` (before)
- "before" = `…/proto-b/bin-before/blastit`, the binary built at 13:03, before any prototype edit
  (the matrix-b binary). "after" = `…/proto-b/bin/blastit` = worktree `target/debug/blastit`
  built after the last edit (`dev_page.rs` marker list included).
- Runner: `…/proto-b/tools/go.sh` (one fresh app copy, one curl, one headless Chrome screenshot
  and DOM dump, session stopped by PID); batches `tools/batch-a.sh`, `batch-b.sh`, `batch-c.sh`.

## What the prototype does

When the scheduler answers a `502`/`504` itself, or a view answers a `5xx` whose body is empty
or generic, a dev boot replaces that answer with one self-contained HTML page: status, request
line, UTC time, route, view pid, exit status or signal, a per-case hint, and the app output the
view printed during the request window (stderr marked `[stderr]`). A `5xx` with a stack in the
body (`traceback`, `stack`, `exception`, `<pre`, `at /`) or over 4 KiB is kept as the view sent it.

## Results (after = `bin`, before = `bin-before`)

Verdict key: REPLACED = dev page; KEPT = the app's or framework's own answer, bytes identical to before
(the React Router and Django technical pages differ only in the port and the per-run work path).

| # | Case (template, request) | Before (status, type, body) | After (status, type, page text, trimmed) | Screenshot (after) | Verdict |
|---|---|---|---|---|---|
| 1 | Python raw `/sync-raise` (raise before `start_response`) | 500 text/plain `Internal Server Error` | 500 text/html. Hint: "answered 500 with an empty or generic body…". Output: `Traceback … app.py, line 22, in application` / `ValueError: sync boom SECRET-XYZ-123 in /sync-raise` | `shots/bin-py-raw-sync.png` | REPLACED. file:line and message shown. Terminal showed the same lines. |
| 2 | Python raw `/logged` (app returns its own 500 `handled by app`) | 500 text/plain `handled by app` | identical | `shots/bin-py-raw-logged.png` | KEPT (app's own body) |
| 3 | Python raw `/exit1` (`os._exit(1)`) | 502 text/plain `bad gateway` | 502 text/html. "The app process exited with status 1 before it answered." Output: "The app printed nothing…" | `shots/bin-py-raw-exit1.png` | REPLACED. Exit status shown, no message (the app printed none). |
| 4 | Python raw `/segv` (`ctypes.string_at(0)`) | 502 text/plain `bad gateway` | 502 text/html. "killed by SIGSEGV … native crash in the runtime or an extension is the usual cause." Output: nothing | `shots/bin-py-raw-segv.png` | REPLACED. Signal name shown. |
| 5 | Python raw `/hang` (`sleep` forever) | 504 text/plain `gateway timeout` | 504 text/html. "did not answer within the request timeout… pid N is still running" | `shots/bin-py-raw-hang.png` | REPLACED. Pid shown; the request is stuck in the app. |
| 6 | Flask `/sync-raise`, `APP_DEBUG` unset | 500 text/html `<!doctype html>` (Flask generic) | 500 text/html. Output: `ERROR:app:Exception on /sync-raise [GET]` and the full traceback with file:line | `shots/bin-py-flask-sync.png` | REPLACED. Flask's own logger printed the traceback. |
| 7 | Flask `/sync-raise`, `APP_DEBUG=1` | 500 text/plain `Internal Server Error` (runtime generic; Flask re-raises in debug, so no Werkzeug page is produced) | 500 text/html. Output: the Flask traceback as in 6 | `shots/bin-py-flask-sync-debug.png` | REPLACED. Note: with the WSGI runtime, Flask's debugger page never reaches the wire. |
| 8 | Django `DEBUG=0`, template `handler500` returns `custom handler500 page` | 500 text/plain `custom handler500 page` | identical | `shots/bin-py-dj0-sync-customh500.png` | KEPT (app's own page wins) |
| 9 | Django `DEBUG=0`, default `handler500` (copy with the line removed) | 500 text/html `Server Error (500)` | 500 text/html. "answered 500 … and printed nothing. Some frameworks hide unhandled errors when debug is off (Django with DEBUG=False); add a logging handler…" | `shots/bin-py-dj0-sync-defaulth500.png` | REPLACED. Nothing to show: Django logs nothing with DEBUG off. This is the case the hint exists for. |
| 10 | Django `DEBUG=1` | 500 text/html technical page (`ValueError at /sync-raise`, file:line in the page) | identical except port and work path | `shots/bin-py-dj1-sync.png` | KEPT (has the stack) |
| 11 | PHP `/sync-throw` (uncaught `RuntimeException`) | 500 text/html, empty body | 500 text/html. Output: `PHP Fatal error: Uncaught RuntimeException: uncaught boom SECRET-XYZ-123 in /sync-throw in <file>:<line>` | `shots/bin-php-sync-throw.png` | REPLACED. file:line and message shown. |
| 12 | PHP `/exit1` (`exit(1)` in the handler) | 500 text/html, empty body | 500 text/html. "answered 500 with an empty or generic body and printed nothing." | `shots/bin-php-exit1.png` | REPLACED, partial. `exit()` reaches the scheduler as `DONE{Bailed}`, which carries no exit code, so the page cannot name it. |
| 13 | PHP parse error in `index.php` (broken on the first request) | 500 text/html, empty body (stderr: `PHP Parse error: … line 3`) | 500 text/html. Output: `PHP Parse error: syntax error, unexpected token "$" … in <file> on line 3` | `shots/bin-php-syntax-first.png` | REPLACED. file:line shown. (Boot-time refusals are not requests: no page there.) |
| 14 | Node sync throw `/sync-throw` | 500, no content type, body `handler failed` | 500 text/html. Output: `blastit view: stream 4 failed: Error` only | `shots/bin-node-sync-throw.png` | REPLACED, weakest. The message and stack are discarded by the view. |
| 15 | Node rejected promise `/reject` (unhandled, process dies) | 502 text/plain `bad gateway` | 502 text/html. "exited with status 1 before it answered." Output: Node's `file:///…/handler.mjs:…` stack | `shots/bin-node-reject.png` | REPLACED. file:line shown. |
| 16 | Node hang `/hang` | 504 text/plain `gateway timeout` (120 s) | 504 text/html. "did not answer within the request timeout… pid N is still running" | `shots/bin-node-hang.png` | REPLACED. |
| 17 | Node `process.kill(SIGSEGV)` `/segv` | 502 text/plain `bad gateway` | 502 text/html. "killed by SIGSEGV". Output: nothing | `shots/bin-node-segv.png` | REPLACED. |
| 18 | Node after headers: `res.write` then a throw 300 ms later `/after-headers` | 200 text/plain `part1`, stream ends | identical 200. Scheduler logs `blastit dev: request 1: the response had already started; the dev page cannot replace it`; request event `view_died` | `shots/bin-node-after-headers.png` | Not replaceable, logged as the brief asked. |
| 19 | SvelteKit `load` throws (`+page.server.ts`, vite entrypoint) | 500 text/html `500 Internal Error` (no message, no stack in the body) | 500 text/html. Output: `Error: boom in +page.server.ts load`, `at load (src/routes/+page.server.ts:2:8)` | `shots/bin-sk-load.png` | REPLACED. The message and file:line came from the server log, which the generic page did not carry. |
| 20 | React Router `loader` throws (vite entrypoint) | 500 text/html React Router dev page with `Oops! boom in React Router loader`, `Error: …`, `at loader (…)` | identical except port and work path | `shots/bin-rr-loader.png` | KEPT (has the stack). Framework page is better than ours. |
| 21 | Vite plugin middleware answers `500 Internal Server Error` (text/plain) | 500 text/plain `Internal Server Error` | 500 text/html. "answered 500 … and printed nothing." | `shots/bin-vite-plain.png` | REPLACED. Nothing more is knowable: the middleware logs nothing. |

Racing evidence: `shots/new-py-raw-sync.png` (first run, before the grace was added). The page
said "The app printed nothing" while the same terminal showed the traceback. The response came over
`view.chan`, the traceback over the stderr pipe, init, then `ctl.chan`. The fix is the 100 ms grace in
"Design findings".

Byte-identity checks (dev, passthrough cases): `py-raw-logged` and `py-dj0-sync-customh500` headers and
bodies are byte-identical to the before run; `py-dj1-sync` and `rr-loader` differ only in port and
work path.

## Diff stat

```
16 files changed, 185 insertions(+), 20 deletions(-)   (tracked, `git diff --stat`)
new: crates/blastit-scheduler/src/scheduler/dev_page.rs     344 lines (ring, grace queue, page renderer, replace rule)
new: crates/blastit-scheduler/src/scheduler/dev_respond.rs  245 lines (scheduler side: respond/hold/spill/finish)
```

Breakdown by area: frame (`blastit-frame` ctl + codes + message) about 30 lines; init (`supervise/ctl.rs`
sender, `dispatch.rs` read path, `Source.view_pid`, `dev_learn/root.rs` redaction) about 85; scheduler hooks
(`frames`, `response`, `view_reply`, `expiry`, `timers`, `request`, `lifecycle`, `mod`) about 90 changed lines.

## Design findings

### Where the data lives

- **App output** is read by init (`crates/blastit/src/supervise/dispatch.rs`, `read_source`) from each view's
  stdout/stderr pipe. The pid is known at spawn (`supervise/spawn.rs`).
- **Exit status** is known to init (`view_exit` → `Ctl::Exited`, `supervise/children.rs`).
- **The 5xx decision** is made by the scheduler, which is a separate role process (`roles::scheduler`).
  It reads `view.chan` and `ctl.chan` only. So the output has to cross a process boundary: the prototype
  adds `Ctl::Output { pid, stream, line }` (type code `0x47`, init → scheduler, dev boots only) and keeps the
  last 2000 lines in the scheduler. Production never sends it.
- The **dev switch** is `SchedulerConfig::production`, which already exists. Init sends output only when
  `Dev` is present. The one new env read is `std::env::vars()` in `Dev::adopt` (composition-root boot).

### Correlation and its limits

- Key: view pid (`ViewKey.pid`) plus the window `[dispatched_at, decision + 100 ms]`.
- Two requests on one view process overlap. Their lines are mixed on the page. A Python or Node
  view with several threads per process has this, and it was not tested under load.
- Lines printed more than 100 ms after the decision are missed. Background timers and threads that
  log later are not shown on the page.
- A 504 page shows what the app printed since dispatch, so a log line from much earlier in the
  request is missing.
- Lines are capped at 512 bytes, the ring at 2000 lines across all views, the page at 40 lines and
  8 KiB. Lines dropped under `ctl.chan` backpressure (a 20 ms budget per line) are dropped silently.
- No per-request id reaches the app. The view does see the request head, so a request id could be
  passed to the view in dev. That would make the mapping exact.

### Grace and ordering

- The response came on `view.chan`; the app's stderr came on a pipe that init forwards over `ctl.chan`.
  Without a grace the page could be written before the lines it explains arrived (measured, see the race
  evidence above). The prototype holds each decided page for 100 ms (`dev_page::GRACE`) and writes it from
  the timer path (`flush_dev_pages`, `next_deadline` includes it). Latency cost: +100 ms on each dev 5xx.

### What the view must provide, per runtime, to do better

| Runtime | Gap seen | What it needs |
|---|---|---|
| Node (`blastit-view-node` shim) | The caught error is replaced by `blastit view: stream N failed: Error`. Message and stack are lost (case 14). | Dev only: print `err.stack` (or send it on a dev note frame) before answering. No scheduler change needed if it goes to stderr. |
| PHP (`blastit-view-php`) | `exit()` in the handler gives an empty 500; the scheduler sees only `DONE{Bailed}`, with no code (case 12). | `DONE{Bailed}` carries an optional exit code. That is a wire change in `blastit-frame` (new optional field) and the php worker. |
| Python WSGI (raw, Flask) | Works: the runtime and Flask print the traceback (cases 1, 6, 7). | Nothing for these. |
| Python, Django `DEBUG=0` | Django catches the exception, so the WSGI runtime never sees it. Nothing is logged (case 9). | A dev-only root logging handler installed by the Python view at preload, so `django.request` ERROR records reach stderr. Untested. The page cannot show what was never logged. |
| Vite / SvelteKit / React Router | Framework pages carry the error (RR) or the server log does (SvelteKit). | Nothing for the runtime; the page just needs the stderr lines. |
| All | Not every error is printed. | A dev-only `NOTE` frame on `view.chan` (kind, message, stack, bounded) would give one uniform path. Costs one frame type and one arm in each view crate. |

### Keep-the-framework-page rule

Current rule: keep the view's answer when its body has a stack marker (`traceback`, `stack`, `exception`,
`<pre`, `at /`) or is over 4 KiB. Replace when it is empty or matches a generic marker (`handler failed`,
`internal server error`, `server error`, `bad gateway`, `error`).

- React Router (case 20) and Django `DEBUG=1` (case 10) are kept. Their pages already have the stack, and
  they are better than ours. **Recommend keeping this rule.**
- SvelteKit (case 19) is replaced: its 500 is generic and carries no stack. The replacement is better
  because the message comes from the server log.
- Weak point: this is string matching. A framework page over 4 KiB is kept whatever it says, which is the
  safe direction.

### Risks

- **Leaking traces.** The page shows app output raw, including secrets the app prints
  (`SECRET-XYZ-123` appears on the page; it is not an environment value, so redaction does not touch it).
  Redaction covers only env values whose names contain KEY/SECRET/TOKEN/PASSWORD and are at least 6
  bytes. The dev host in these runs was 127.0.0.1. Any host that is not loopback would expose traces to the
  network. The page must be loopback-only or behind an explicit flag before anyone merges.
- **Concurrency.** Everything runs on the scheduler's single task. The grace queue is a `VecDeque`, and
  `take_due` is O(due). The window scan is O(lines) per 5xx (2000 max). The init read path can block up to
  20 ms per line in `write_ctl` when the scheduler is slow (dev only).
- **Streaming.** A view's 5xx head is held until its end, or until 64 KiB, then spilled unreplaced (logged).
  A streaming 5xx (SSE with a 500) loses streaming in dev. Not tested beyond the spill logic.
- **Size.** Bodies over 4 KiB are kept, never replaced. Pages are capped (40 lines, 8 KiB of output).
- **Frame code 0x47.** Decoders accept ctl type codes on every channel, as they do for `0x40`–`0x46`. A view
  that sends `0x47` on `view.chan` now gets `Frame::Ctl` instead of an unknown type. Not verified against the
  scheduler's `view.chan` handling. Check before anyone merges.
- **Untested.** HEAD requests, `Content-Encoding` on held bodies, concurrent requests on one view,
  Windows-style line endings in app output.

### Production identity

Not run: a production boot needs privileges this host does not give. Argued from the code: every new
branch is gated by `cfg.production` (scheduler) or by `Dev` being present (init). `Ctl::Output` is never
sent in production. The `TypeCode` addition does not change any existing code's meaning. The passthrough
responses above are byte-identical in dev, which exercises the same response code.

## Verdict

The prototype works. A 5xx from a Python, PHP or Node view, a `502` for a dead view, or a `504` for a
hang becomes a page that names the case, gives the exit or signal, and shows the app's output for that
request. Where the runtime printed the error, the page shows the file and line (cases 1, 6, 11, 13, 15, 19).
Where it did not print the error, the page can only say so (cases 9, 12, 14, 21). The biggest cost is that
the page mostly moves what the terminal already shows. Its real gain is correlation and the per-case hint.
The next gain needs runtime changes (Node, PHP, and a Django logging handler), not more scheduler work.

## Cost (prototype)

About 185 lines changed and 589 new in the scheduler; the page and renderer alone are 344 lines. A
production version needs the TESTING_PLAN story (human gate), E2E tests against the real binary for each
case, and a loopback guard. Expect a cost of the same order.

## FOLLOWUPS

1. Loopback-only guard (or an explicit flag) for the dev page before anything merges.
2. Node shim: include the caught error's message and stack in dev output instead of `blastit view: stream N failed: Error`.
3. PHP: an optional exit code on `DONE{Bailed}`, so `exit(1)` is reported.
4. Python view: a dev-only root logging handler at preload, so Django `DEBUG=0` errors reach stderr (untested).
5. Pass a request id to views in dev so output can be mapped to a request exactly.
6. Decide the redaction policy for secrets an app prints (out of env-var scope). This needs a human decision.
7. Count lines dropped under `ctl.chan` backpressure and report them on the page.
8. Verify that `Ctl` frames on `view.chan` are rejected the same as before (type `0x47`).
9. Test HEAD requests, `Content-Encoding` on held bodies, and concurrent requests on one view.
