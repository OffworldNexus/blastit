---
status: Accepted (strategist, 2026-12-07; #651 choices pending, §1.5)
owner: architect
issue: "#616"
adr: ADR-0021
builds-on: "#614 (reproduction matrix), #610 / ADR-0020 (CLI strategy, blastit-term)"
---
# Dev error reporting: one model for Python, Node and PHP

!!! note "Amended (owner ruling, 2026-12-07)"
    Blastit never takes the app offline or withholds a request on its own in dev. A crash
    is reported, and the next request starts the view again, exactly as today. The crash
    pause, the backoff, the `503` holds, the `Held` response state and the 10 s
    "still waiting" row are removed (ADR-0021, Amendment). The browser page is decided
    from the response head, with no hold.

When something fails under `blastit dev`, the developer gets **one `error` event**.
It says the same things, in the same shape, on every runtime:
- what failed;
- where: the file and line in *their* code, first;
- which request it broke;
- whether the app still serves;
- what to do.

Three layers show that event:
1. **The log**, always: one grouped row, and the same event in the JSON log (`BLASTIT_LOG_FORMAT=json`).
2. **A terminal view** on a TTY (owner choice 1 in #651).
3. **The browser**, in dev only and on loopback only (owner choice 2 in #651).

Production logs the same event in full and never sends a trace to the client.

The user-facing page is [`dx-dev-errors.md`](dx-dev-errors.md); slice S5 publishes it as
`docs/reference/dev-errors.md`. This design builds on two things:
- **#614's evidence:** the overview, the per-runtime matrix comments and the ideas comment. The tables and captures are on branch `614-errors-matrix` @ `2f3dfa12`, in `docs/spikes/614-errors-matrix/{a,b,c}/RESULTS.md`.
- **The accepted CLI strategy:** ADR-0020 and [`cli-ux.md`](cli-ux.md) §5.10, which this design supersedes for exceptions (§4.4, ADR-0021).

**Prototypes.** Both are throwaway and never merged.

- **Branch `616-dev-errors-proto` @ `ec8c8011`, `docs/spikes/616-dev-errors/`.** The real `blastit` binary (the #614 debug build) runs in `tmux`. Its JSON event stream goes into `errview.py`, a Python stand-in for init's renderer, which prints the log, the panel and the dashboard. So the **events are the binary's, while the rendering is the stand-in's**, and the stand-in has to *guess* how trace lines group, which the design does not do.
- **Branch `614-errors-matrix` @ `2f3dfa12`.** The Blastit dev page (a diff of the real binary) and the Vite overlay relay (SvelteKit, React Router), with screenshots.

## 1. Developer Experience target

### 1.1 Before: what the real binary prints today

This is Flask with a `raise ValueError` in a view. It comes from #614 Flask `c1-sync_raise`, pretty mode, with paths shortened. One exception takes 14 `WARN app.output` rows, and the `request` row stands apart with nothing linking the two:

```text
12:28:02.682 WARN  app.output             stderr  ERROR:app:Exception on /sync-raise [GET]
12:28:02.682 WARN  app.output             stderr  Traceback (most recent call last):
12:28:02.682 WARN  app.output             stderr    File "…/venv/lib/python3.13/site-packages/flask/app.py", line 1511, in wsgi_app
12:28:02.682 WARN  app.output             stderr      response = self.full_dispatch_request()
   … 7 more rows of Flask frames …
12:28:02.683 WARN  app.output             stderr    File "…/work/app/app.py", line 23, in dispatch
12:28:02.683 WARN  app.output             stderr      raise ValueError("sync boom SECRET-XYZ-123 in /sync-raise")
12:28:02.683 WARN  app.output             stderr  ValueError: sync boom SECRET-XYZ-123 in /sync-raise
```

The #614 overview found worse elsewhere:
- a raw Node handler prints `stream 2 failed: Error`;
- Django with DEBUG off prints nothing;
- PHP `exit(1)` is logged as `status=0`;
- a segfault is `signal=11`, then a respawn on every request;
- an error after the head is sent is logged as `200`.

### 1.2 After: layer 1, the log

The layout follows ADR-0020: time, level (5 columns), event name (23 columns), then the
detail. Under that layout:
- The app frame comes first. The library frames fold to one count line after it.
- When the head row is wider than the terminal, `· same as …` moves to a continuation row. Event rows are never wrapped or cut (cli-ux R7).
- Examples here are at 120 columns.

```text
14:15:11.874 ERROR error                  GET /sync-raise → all  500  ValueError: sync boom SECRET-XYZ-123 in /sync-raise
                                          at dispatch  ./app.py:23
                                          … 4 library frames
14:15:12.621 INFO  request                GET /ok → all  200  1.3ms
14:15:13.288 ERROR error                  GET /sync-raise → all  500  ValueError: sync boom SECRET-XYZ-123 in /sync-raise
                                          · same as 14:15:11.874 (2×)
14:15:15.012 ERROR error                  GET /segv → all  502  view stopped by SIGSEGV
                                          serving: restarting on the next request
14:15:16.593 ERROR error                  GET /segv → all  502  view stopped by SIGSEGV · same as 14:15:15.012 (3×)
```

This is the shape of the prototype's `captures/flask-log-end.txt`. The prototype's
renderer uses a 10-wide name column and puts the fold line first; the design's order is
the one above. The prototype captures also show the failure that rules out its own
method: rows `14:15:14.378`–`14:15:14.380` attach a `/gen-mid` trace to `GET /segv` (§4.2).

Per runtime:
- **PHP**, prototyped: `RuntimeException: uncaught boom … at {main} ./public/index.php:11`, and `WARN error … PHP Warning: Undefined variable $nope_xyz ./public/index.php:22`.
- **Node, a rejected promise**, prototyped: `Error: rejected promise … at Object.handler ./handler.mjs:16`.
- **Node, a sync `throw` in a raw handler**, **not** shown by any prototype. Today's view sends only `Error`, and the prototype prints that with a hint. The design's S4 adapter adds the message and stack.

The `error` row replaces the trace's `app.output` rows and carries its request, so the
`request` row of a failed request folds into it.

### 1.3 After: layer 2, the terminal view (stand-in renderer, two options)

**Option B: sticky error panel** (`captures/flask-panel-mid.txt`). The log scrolls
above it, and a 4-line panel stays at the bottom:

```text
14:15:16.593 ERROR error                  GET /segv → all  502  view stopped by SIGSEGV · same as 14:15:15.012 (3×)
────────────────────────────────────────────────────────────────────────────────────────────────────────────────────
 ● 2 open · 6 errors this session · last 14:15:16
   view stopped by SIGSEGV
   all  restarting on the next request (3× in 60 s)
```

After the next good response on that route, the panel's first line turns to
`✓ resolved · 6 errors this session` (`flask-panel-end.txt`).

**Option C: `--ui` full-screen dashboard** (`captures/flask-ui-mid.txt`). It shows a
views table, an error list with counts, the latest trace and a 5-line log tail:

```text
 blastit dev · single-uid simulation · http://127.0.0.1:21016
 views
   ● all          last 502  3 crash(es) in 60 s
 errors
   14:15:23   2×  all      ValueError: sync boom SECRET-XYZ-123 in /sync-raise
   14:15:26   3×  all      view stopped by SIGSEGV
 latest
   view stopped by SIGSEGV
```

§5.2 compares the options. The recommendation is **B**; the owner chooses (#651, choice 1).

### 1.4 After: layer 3, the browser (prototypes from #614)

- **(a) Vite's overlay, relaying SSR runtime errors.** Screenshots: `shots/a-sveltekit-overlay-relay.png`, `shots/a-rr-overlay-relay.png`. This covers the Vite family only. Compile errors already reach the overlay today.
- **(b) A Blastit dev page for 5xx, on every runtime.** Screenshots: `shots/b-bin-py-flask-sync.png`, `b-bin-php-sync-throw.png` and `b-bin-node-segv.png`, against today's `b-bin-before-*`. The prototype page prints raw stderr; the design's page is built from the `error` event (§5.3).

§5.3 compares them. The recommendation is **both**; the owner chooses (#651, choice 2).

### 1.5 Pending owner choices (#651)

Three things the developer sees are **open questions for the owner in #651**. This
document writes the recommended options (1B, 2c, 3A) wherever an example or a
requirement needs a concrete form; that is a recommendation, not a decision. The
capture path, the `error` event, its provenance, the scheduler ownership,
the log layer (layer 1) and production behaviour are the same under every option. The
dependent slice is **S5** under every answer.

| Option | R8 / R9 / R15 / R16 | §5.2 / §5.3 (code) | §7 labs | §9 stories | dx page | S5 paths | ADR-0021 decisions 5–7, Consequences |
|---|---|---|---|---|---|---|---|
| **1A** log only | R8 withdrawn | no `Panel`, no `dev_errors/panel.rs` | the pty panel lab is withdrawn | "The current error stays in sight" is withdrawn | "In the terminal" section removed | drop `crates/blastit-term/src/panel.rs`, `crates/blastit/src/dev_errors/panel.rs`, `e2e_dev_errors_panel.rs` | 5(2) becomes "none"; no `Panel` in Consequences |
| **1B** sticky panel (recommended) | as written | as written | as written | as written | as written | as written | as written |
| **1C** `--ui` dashboard | R8 becomes: drawn only with `--ui` on a TTY stdout; **reads the keyboard** (raw mode); restored on exit, Ctrl-C and panic | `Dashboard` + an input module instead of `Panel` (~1 500 LOC); a new `--ui` flag | the pty lab adds key input and the raw-mode restore | reworded: "a full-screen error dashboard on request" | "In the terminal" rewritten for `--ui` | `crates/blastit-term/src/dashboard.rs`, `crates/blastit/src/dev_errors/{dashboard,input}.rs`, `e2e_dev_errors_ui.rs` | 5(2) and 7 rewritten. **1C reopens ADR-0020 / `cli-ux.md`'s non-goal "a TUI" and §5.1's "never reads the terminal"**: it needs an ADR-0020 amendment, which S5 proposes before any code |
| **2a** overlay relay only | R9 applies to the relay (dev, loopback bind); R15 (`Loopback` proof for `DevPage`) and R16's HTML half are withdrawn | no `blastit-devpage`, no head decision in the scheduler; the relay in `errors.mjs` only | the page lab is withdrawn; the CDP overlay lab stays | "Errors in the browser" reworded: "a Vite app shows server errors in its error overlay" | "In the browser" keeps only the overlay sentence; the warning admonition drops the page | drop `crates/blastit-devpage/**`, `scheduler/view_reply.rs`, `e2e_dev_errors_page.rs` | 5(3), 6 and 7 lose the page; Consequences lose `blastit-devpage` |
| **2b** Blastit page only | as written, minus the relay | the head decision + `blastit-devpage`; no relay | the CDP overlay lab is withdrawn | as written, without the overlay | the overlay sentence is removed | drop the relay part of `errors.mjs` | 5(3) loses the relay |
| **2c** both (recommended) | as written | as written | as written | as written | as written | as written | as written |
| **2d** neither | R9, R15 and R16's HTML half are withdrawn | no head decision, no `blastit-devpage`, no relay | the page and CDP labs are withdrawn | "Errors in the browser" withdrawn | "In the browser" removed; the warning admonition removed | S5 is the terminal view only | 5(3), 6 and 7 lose the page and relay; Consequences lose `blastit-devpage` |
| **3A** keep framework pages (recommended) | R9's last bullet as written | the §5.3 replacement rule as written | "React Router's and Django DEBUG's pages are kept" | as written | as written | — | 5(3) as written |
| **3B** always Blastit's page | R9's last bullet becomes "replaces every app 5xx whose error was reported before its head" | the replacement rule becomes that | that lab inverts: the framework page is replaced | as written | the "kept" sentence is removed | — | 5(3) reworded |

Choice 3 only matters under 2b or 2c.

## 2. Goals and non-goals

**Goals:**
- One `error` event schema for every error class and runtime.
- One capture path: a structured, request-tagged `NOTE` frame from each view crate, never re-parsed stderr text.
- The three layers.
- One crash authority: the scheduler reports crashes; it never pauses or delays a view.
- Production behaviour.
- The ordered migration, with #614's bugs linked.

**Non-goals.** These are separate issues:
- the #614 bugs #643–#650;
- the follow-ups listed in §8.2;
- a type checker (`tsc`/`svelte-check` are the app's tools);
- redacting the app's own messages;
- remote error reporting;
- a TUI library;
- any timer, hold, pause, backoff or throttle that acts on the app or its requests: in dev, Blastit reports; it never takes the app offline or withholds a request on its own.

## 3. Requirements

User-visible. Each maps to a §9 story and to an E2E test against the real binary.

- **R1** Every class in §4.3 gives **exactly one** `error` event per incident, on every runtime (Python WSGI, Flask, Django, PHP, raw Node, SvelteKit, React Router, plain Vite).
  - It names the class, the message, the frames as `file:line` (source-mapped where the runtime maps them), the request (method, path, status as sent), the route, `serving`, and a hint when Blastit has one.
  - A crash with a request in flight is one event, not a crash plus a request error (§4.2).
- **R2** A trace is never one log row per stack line.
  - The app frames come first, innermost (the raising one) first. Paths are relative to the project.
  - On a TTY, 3 or more consecutive library or runtime frames fold to one `… N library frames` line after them.
  - Non-TTY output and JSON keep every frame.
- **R3** A repeat (same route, kind, class and app frames, within one reload generation) prints its head plus `· same as HH:MM:SS.mmm (N×)`. JSON carries every occurrence with `repeat: N`.
- **R4** Six cases that print nothing useful today report the facts:
  - a raw Node `throw`: message and stack;
  - Django with DEBUG off: the exception;
  - PHP deprecations, in dev;
  - PHP `exit(N)`: `N`;
  - a first-boot Node import, syntax or top-level error: message and stack;
  - a first-boot Python import error: its traceback.
- **R5** A response that failed after its head was sent is reported as failed: `the response had started; the client got a cut body`. The status is shown as sent, never as a success (#647).
- **R6** A crash is reported (one `error {kind: crash}`), and the next request starts the view again, exactly as today. Blastit adds no pause, delay or `503` of its own, however often the view crashes; repeats collapse in the display (R3).
- **R7** *(removed by the owner ruling: no "still waiting" row. A request that runs past the existing request timeout is reported as `kind: timeout` when the timeout answers it, as today.)*
- **R8** The terminal view (#651 choice 1):
  - is drawn only when **stdout** (the event stream, §4.6) is a TTY, `TERM` is not `dumb`, `-q` is not set, and the terminal is at least 16 rows;
  - reads no keyboard input;
  - is restored on exit, Ctrl-C and panic.
- **R9** The browser layer (#651 choice 2):
  - exists only in `blastit dev` on a loopback bind, and only for requests whose `Host` is the bound loopback address or `localhost`;
  - never appears with `--host` exposure, in `check`, or in production;
  - never replaces a response whose head was already sent;
  - under #651 choice 3A, keeps a framework page that already shows the error.
- **R10** Production logs the same `error` event with every field. The client gets the app's own response, or Blastit's plain `500`/`502`/`504`, with no trace.
- **R11** `blastit check` lists the test run's `error` events in its human report and in `--json` under `errors`. They are not new findings: a suite that passes with an app error logged stays passing.
- **R12** A broken save keeps the last good version serving, and a broken first boot is refused, on every runtime (#643 and #644 carry the fixes, using the `reload` and `boot` kinds).

Internal, enforced by types, the wire codec and the lab:

- **R13** `NOTE` (`0x15`) is accepted on `view.chan` only; `http.chan` rejects it. It is bounded to `min(16 KiB, BLASTIT_FRAME_MAX)`, 64 frames, cause depth 3. String caps: class 256 B, message 4 KiB, file 1 KiB, function 256 B. One `blastit-frame` codec applies those caps on encode and checks them on decode. Decoding never panics, and a malformed NOTE is dropped and counted.
- **R13a** A NOTE may carry only `kind` `exception`, `warning` or `compile` on `view.chan`, and only `boot` on the load probe's socket. Anything else is rejected and counted. `crash`, `timeout`, `reload`, `refusal`, `exit`, `serving`, `after_head` and `dropped` are **Blastit facts**: the scheduler or init sets them, and `ErrorNote` has no field for them. A NOTE's `class` must match `[A-Za-z0-9_.:\\$<>-]{1,256}`, so it cannot pose as one of Blastit's sentences.
- **R13b** Every field a view supplied is marked as app-originated: it sits under `app` in the event (§4.4), and the renderer shows it in the app's `Class: message` form, never in Blastit's own wording.
- **R14** The **scheduler** enforces the rate of **error reports**: a token bucket per `ViewKey`, 50 NOTEs/s with a burst of 50. The excess reports are dropped and counted into the next `error`'s `dropped`. This limits only reports a view sends about itself (a forged flood); it never touches a request, a response or the view. The scheduler stamps `route`, `pid` and `request_id` from the channel. A NOTE naming a request id that is not in flight on that channel becomes an off-request NOTE.
- **R15** The dev page is constructible only with a `Loopback` value, which only `Loopback::from_bind(addr)` returns, for a loopback address. The dev composition alone holds one. The production composition has no `DevPage` value (ADR-0021).
- **R16** Error text reaches a terminal only through `blastit-term`'s `Text` (cli-ux R18, CWE-150). It reaches the dev page HTML-escaped, with no script, the CSP `default-src 'none'; style-src 'unsafe-inline'`, `Cache-Control: no-store` and `X-Content-Type-Options: nosniff`.

## 4. Architecture

### 4.1 Pipeline

```mermaid
flowchart LR
    subgraph views["view processes (untrusted)"]
        py["blastit-view-python<br/>WSGI wrapper · root logging handler<br/>Django signal · warnings · boot traceback"]
        php["blastit-view-php + shim<br/>zend_error_cb wrap · dev ini<br/>exit status · boot compile check"]
        node["blastit-view-node bootstrap/errors.mjs<br/>request catch · process hooks<br/>Vite logger · mapped stacks"]
    end
    py -- "NOTE 0x15 (request id)" --> sched
    php -- "NOTE 0x15" --> sched
    node -- "NOTE 0x15" --> sched
    init["init: reaps, sends Ctl::Exited<br/>(route, pid, status)"] -- "Ctl::Exited" --> sched
    sched["blastit-scheduler<br/>validate · rate · stamp · join<br/>crash owner · dev page decision at the head"] -- "error + request events" --> emit["init Emitter<br/>(single writer)"]
    emit --> log["1 · log rows / JSON log (stdout)"]
    emit --> panel["2 · terminal view (stdout TTY, dev)"]
    sched -- "5xx head + its error" --> page["3 · blastit-devpage (dev, loopback)"]
    node -. "3 · overlay relay (Vite views, dev)" .-> browser(["browser"])
    page --> browser
```

**One owner.** The scheduler emits every `error` event that belongs to a request or to
a view process: exceptions, warnings, crashes, timeouts and compile errors. It reports;
it never pauses, delays or holds anything. Respawn stays exactly as today: the next
request starts the view.

Init reaps and reports `Ctl::Exited { route, pid, status }`, as it does today. It also
emits the `boot` and `refusal` events of its own boot, and the `reload` events of the
reload cycle.

### 4.2 One request that fails

```mermaid
sequenceDiagram
    participant B as browser
    participant S as scheduler
    participant V as view (Flask)
    participant I as init
    B->>S: GET /sync-raise
    S->>V: REQ_HEAD id=7
    V->>V: raise (caught by the WSGI wrapper)
    V->>S: NOTE id=7 {exception, ValueError, msg, frames}
    V->>S: RESP_HEAD 500
    Note over S: dev + DevPage: decided at the head (no hold)
    S->>B: dev page (or the app's head and body, unchanged)
    V->>S: RESP_BODY…, RESP_END, DONE id=7 Errored
    S->>I: error {error_id, request_id, route, pid, app: {class, frames}, serving: yes}
    S->>I: request {status 500, error_id}
```

The NOTE travels on the same channel as its request, before that request's head in the
cases that matter (the WSGI wrapper, the logging handler, the PHP error callback and the
Node catch all report before the 500 is written), and always before its `DONE`. The
scheduler therefore already has the error when the head arrives. It needs no time
window, and it correlates nothing by pid.

The prototype's text grouping shows why this matters: in a single short run it attached
a PHP warning to the next `500`, and a `/gen-mid` trace to `GET /segv`.

**A crash with a request in flight.** The view's channel closes, or init's `Ctl::Exited`
arrives first; the scheduler already handles both orders (`views.rs` near "can reach the
scheduler first on the other channel"). When the request settles as `view_died`, the
scheduler emits one `error {kind: crash, request_id, exit}` and the `request` event
with the same `error_id`.

If `Ctl::Exited` has not arrived yet, the event says `exit: null`, and a later
`Ctl::Exited` for that pid does **not** emit a second `error`. Init's
`process.exited` remains a lifecycle event at `info`, not an error. A crash with no
request in flight is one `error {kind: crash}`, emitted from `Ctl::Exited`.

### 4.3 Error classes and how each maps to the event

| Class (#614) | `kind` | Python | PHP | Node / Vite | `serving` |
|---|---|---|---|---|---|
| exception in a request | `exception` | WSGI wrapper (call and body iteration); a root `logging` handler at ERROR with `exc_info` (Flask); Django `got_request_exception` | `zend_error_cb` wrap: uncaught exception with its trace frames, fatals, `memory_limit` | `errors.mjs` catch around the handler, `err.stack` parsed, mapped once (§4.6) | `yes` |
| app-logged error (`logging.exception`, `console.error(err)`) | `exception`, `severity: warning` when there is no exception object | the same root handler | `error_log` stays `app.output` (no structure) | `console.error` with an `Error` argument | `yes` |
| warning, notice, deprecation | `warning` | `warnings.showwarning` | `E_WARNING`/`E_NOTICE`/`E_DEPRECATED` (dev ini, §4.6) | `process.on('warning')` | `yes` |
| off-request throw (timer, unhandled rejection) | `exception`, no request | `threading.excepthook` | n/a | hooks send a NOTE, then `process.exit(1)` | `restarting` |
| error after the head was sent | `exception` + `after_head` | as above | as above | as above | `yes` |
| process death (signal, `exit(n)`, a clean `exit(0)` mid-request) | `crash` | `Ctl::Exited` status; in dev `faulthandler` prints the Python stack on SIGSEGV as `app.output` | `DONE{Bailed}` + exit status (spike, §4.6) | `Ctl::Exited` status | `restarting` |
| timeout (the existing request timeout, unchanged) | `timeout` | reported when the timeout answers the request | same | same | `yes` |
| first-boot load failure | `boot` (init) | the traceback, on the probe's NOTE socket | compile check of the entry, refused (#644) | boot NOTE (#645) | `no` |
| broken save while serving | `reload` (init) | keeps the last good version | keeps it too (#643) | keeps it too (#643) | `old_version` |
| compile / transform (Vite, server side) | `compile` | — | — | Vite logger at error level (`err.id`, `err.loc`, `err.plugin`); `vite.config` errors in full (#648) | `yes` |
| Blastit's own refusal (port, manifest, missing entry) | `refusal` (init) | — | — | — | `no` |
| denied SQL or store connection | existing `sql.denied`, `pg.refused` | shown as `refusal` rows in the panel | | | `yes` |

### 4.4 The `error` event

`blastit-events` gains `ErrorEvent`. It **supersedes in part ADR-0020 decision 8 and
`cli-ux.md` §5.10, R15, the §1.2 exception example and the S3 row's "exception event"**,
on these points (ADR-0021 lists the same; both files carry a pointer):
1. the event name: `error`, with `kind: exception`;
2. the repeat wording: `(N×)`, with the ASCII fallback `(Nx)`, instead of `(Nth time)`;
3. the frame order: app frames first;
4. the size rule: lossless `error.part` continuation events instead of dropping middle frames to fit `MAX_EVENT_BYTES`, which also changes `frames_omitted` (defined below);
5. the `component` and provenance: `component` is the emitting Blastit process, and the view's text sits under `app` (§5.10 had `component: view` for the whole event);
6. the `request` row: §5.10 had the `request` row "follow, as it does today"; here a failed request's `request` row folds into its `error` row in the human log (the JSON log keeps both events, joined by `error_id`).

The fold threshold (3 or more consecutive frames) is unchanged.

```json
{"ts":"…","level":"error","event":"error","component":"scheduler","error_id":"0000016800000002-1",
 "kind":"exception","severity":"error","runtime":"python","route":"all","pid":2533048,
 "request_id":"0000016800000002","request":{"method":"GET","path":"/sync-raise","status":500,"after_head":false},
 "app":{"source":"view","class":"ValueError","message":"sync boom …","cause":null,"frames_omitted":0,
        "frames":[{"function":"dispatch","file":"app.py","line":23,"column":null,"origin":"app"},
                  {"function":"dispatch_request","file":"…/flask/app.py","line":902,"column":null,"origin":"library"}, "… 3 more"]},
 "hint":null,"serving":"yes","repeat":1,"exit":null,"dropped":0,"truncated":[]}
```

(The `frames` array is abbreviated here; the event lists all five frames the view sent.)

**Provenance.** `component` names the Blastit process that emitted the event (the
scheduler, or init for `boot`/`reload`/`refusal`). Everything a view supplied (class,
message, cause, frames, `frames_omitted`) sits under **`app`**, with
`"source":"view"`, so a reader or a tool can always tell the app's words from Blastit's
facts (R13a, R13b). An event whose `kind` is Blastit's own (`crash`, `timeout`, `reload`,
`refusal`) has `app: null`, or, for a crash that interrupted an exception report, the
view's last NOTE under `app`.

**`frames_omitted`** is defined once: the number of frames the **view** could not send
because of the 64-frame cap of R13. They never reached Blastit. It is never a count of
frames folded for display (folding is a rendering choice, §5.1) or moved to
`error.part` (they are delivered). The JSON log therefore carries every frame Blastit
received (R2).

- **`kind`**: `exception | warning | crash | timeout | boot | reload | compile | refusal`.
- **`severity`**: `error | warning`.
- **`runtime`**: `python | php | node | vite | blastit`.
- **`app.frames[].origin`**: `app | library | runtime`. It is decided by one rule in `blastit-frame` (`note::origin`) that every view crate calls: inside the project and outside `site-packages`/`dist-packages`/`node_modules`/`vendor` means `app`; interpreter or runtime internals mean `runtime`; anything else means `library`.
- **`app.frames[].file`**: relative to the project root when it is inside it.
- **`exit`**: `{status | signal}`.
- **`request.status`**: as sent, with `after_head` (R5). The `request` event of a failed request carries `error_id`.
- **`hint`**: `{text, command?}`, from `blastit::dev_errors::hints`, never from the view. The minimum shipped table:

  | runtime + class + condition | hint |
  |---|---|
  | `PermissionError`/`EPERM`, `ECONNREFUSED` on connect | "this view has no egress grant for that address" |
  | `ModuleNotFoundError` / `ERR_MODULE_NOT_FOUND` / PHP `Failed opening required` | "install it in the environment Blastit runs (`<python>`, `node_modules`, `vendor`)" |
  | `crash` with `SIGSEGV` | "a native extension crashed; run the request again with `-v` for the stack" |
  | `timeout` | "the request ran past the request timeout" |
  | `boot` with a syntax error | the file and line, plus "fix and save: `blastit dev` restarts on its own" |

- **Size.** One JSON line stays at or under `MAX_EVENT_BYTES` (2048). The `error` line carries every field. Any string over its share is cut, by the existing `truncated` rule: `app.message`, `hint.text`, `app.cause.message`, a frame's `file` or `function`. Frames that do not fit move to `error.part` continuation events (same `error_id`, `part`/`parts`), which also carry the remainder of every cut string. Production therefore keeps everything (R10). This extends `split.rs`, which today splits only `app.output`.

**`serving` and its human text.** This is the only place the words are defined. The
renderer, the panel, the page and the user page all use these words:

| `serving` | Text | Shown when |
|---|---|---|
| `yes` | `still serving` | the panel and the page only (the log row omits it) |
| `old_version` | `serving the last version that loaded` | always |
| `restarting` | `restarting on the next request` | always |
| `no` | `not serving` | always |

### 4.5 The `NOTE` frame (wire)

`blastit-frame/src/frame/note.rs` adds `Frame::Note` (`0x15`) and `ErrorNote`. The
frame is a length-prefixed binary record; the view sends no JSON. Its fields:
- `id: u32`: the `view.chan` request id, or `0`;
- `kind: u8`, `severity: u8`;
- `class`, `message`, then `frames[]` of `{function, file, line: u32, column: u32, origin: u8}`;
- `cause: Option<ErrorNote>` (depth 3);
- `frames_omitted: u16` (frames the view could not send under the cap).

There is no field for `crash`, `timeout`, `reload`, `refusal`, `exit`, `serving`,
`after_head` or `dropped`. The scheduler knows whether the head was forwarded, and
counts drops itself (R13a).

The caps and `note::origin` live there, once (R13). The rules around it:
- `Frame::Done` gains an optional exit status. Existing matches use `..`.
- The channel table in `codes.rs` lists `0x15` as `view.chan` only, and `http.chan` refuses it.
- Each view crate writes through one `note::send`.
- **Boot.** The load probe reports a boot failure on a **new dedicated socketpair**, sized to the frame maximum, carrying `NOTE` frames. Its verdict comes from its exit code. The existing `LOADED` marker and its 8 KiB stderr tail stay as they are (`supervise/load_probe.rs`), so a NOTE never corrupts the verdict.

### 4.6 Per-runtime adapters (the only runtime-specific code)

All three run in dev **and** production, with the same code paths. A dev/prod split in
the view is what hid the Node sync throw (#614 finding 2).

| View crate | Hook | Notes |
|---|---|---|
| `blastit-view-python` (+ `blastit-py-shim`) | A WSGI wrapper around the call and the body iteration. A root `logging.Handler` at `ERROR`. Django's `got_request_exception`, when Django is importable. `warnings.showwarning`. `threading.excepthook`. `faulthandler.enable()` in dev only. The preload/import failure becomes a boot NOTE with `traceback.extract_tb` | **One report per exception.** The first hook that sees an exception object sets `exc.__blastit_reported__`, and the others skip it. The current request id lives in a `threading.local`, like `loaded.rs`'s pattern. **`lastResort`.** A root handler would silence Python's last-resort stderr output for an app that configured no logging, so the Blastit handler writes `WARNING`+ records to stderr itself whenever it is the root's only handler. The view stops printing raw tracebacks of its own. The app's own logging prints what it prints (`app.output`). |
| `blastit-view-php` (+ per-minor shim) | The shim wraps `zend_error_cb` (type, file, line, message). For an uncaught exception, it reads the trace frames while `EG(exception)` is still set. **Dev ini:** `error_reporting=E_ALL`, `display_errors=0`, `log_errors=1`, so nothing reaches the response body. Boot runs a compile check of the entry in the load probe (`zend_compile_file`, no execution) | **S3 opens with a spike on PHP 8.3–8.6.** Since 8.0, `exit()` unwinds through an unwind-exit exception rather than `zend_bailout`, while `blastit_php_sapi.c` documents the old path. The spike settles three things: where the exit status is read (`EG(exit_status)` after the unwind), whether `DONE{Bailed}` and `R19`'s retire logic still classify `exit()`, and the frame read. The design's facts (an exit status on `DONE`, structured frames) do not depend on the answer. |
| `blastit-view-node`: new `bootstrap/errors.mjs`, so `view.mjs` (1 130 LOC) does not grow | A `try/catch` around the handler call. `process.on('uncaughtException' \| 'unhandledRejection')`: send the NOTE, flush, then `process.exit(1)`, because installing a listener stops Node's default exit. `process.on('warning')`. The load's import, syntax or top-level error becomes a boot NOTE. For Vite views: Vite's logger at error level (compile errors), the stack mapping, and the overlay relay (§5.3) | The NOTE carries the **message and stack in production too**. `view.mjs` today deliberately prints only the class name; §6 records why that changes. **S4 opens with a spike on Vite 8.4** of `customLogger` (or wrapping `server.config.logger`) and of `server.ssrRewriteStacktrace(stack)`, whose name and behaviour are unverified in the bootstrap; the fallback is `ssrFixStacktrace`, called at most once per error. The rule: map once, and skip the mapping when Vite has already rewritten the error (React Router calls `ssrFixStacktrace` itself; #614 saw the "already rewritten" warning pasted into its overlay). |

### 4.7 Where the layers live (IoC, crate boundaries)

- **`blastit::dev_errors`**, each file under 500 LOC:
  - `hints.rs` and `collapse.rs` (fingerprints, per reload generation, at most 1024, LRU);
  - `panel.rs`, which redraws on events through `blastit-term`'s new `Panel` block. `blastit` is already a dependent of `blastit-term`, so the ADR-0020 graph rule holds.
- **`blastit-scheduler`**:
  - `notes.rs`: validation, the report-rate bucket, stamping and the join;
  - the dev page decision at the response head (§5.3), in `view_reply.rs`, with no new state on the request.
- **`blastit-devpage`**, a new small crate for the HTML page. It depends on nothing but `blastit-events` (for `ErrorEvent`), it does its own HTML escaping, and it does **not** depend on `blastit-term`. The scheduler therefore stays off `blastit-term`'s dependent list (ADR-0020's `cargo tree -i` rule).
- **Wiring.** The scheduler's `run` is at its 6-argument limit, so the emitter and the dev page are bundled into one `SchedulerWiring { emit, dev_page: Option<DevPage> }`, built by the composition root. Only the `BootMode::Dev` root with a `Loopback` builds `Some`.
- Nothing reads the environment below the root.

### 4.8 Budgets

- **NOTE:** at most `min(16 KiB, BLASTIT_FRAME_MAX)`, and 50/s per view (scheduler-enforced).
- **Collapse table:** 1024 fingerprints (display memory only).
- **Panel:** redrawn once per event; no timer.

## 5. The three layers

### 5.1 Layer 1: the log (always)

The `error` row is a `Row` + `Trace` of ADR-0020. Its parts, in order:
- **Head:** `ERROR error  <request> → <route>  <status>  <Class>: <message>`.
- **App frames:** `at <function>  <file>:<line>`, innermost first.
- **Folded frames:** library and runtime frames as `… N library frames` on a TTY, listed in full otherwise.
- **`hint:`, then `serving:`**, when they have something to say (§4.4).

A repeat is its head plus `· same as …`. On a TTY that line moves to a continuation row
when the head is wider than the terminal; at 80 columns the head is never cut either
(cli-ux R7).

All of these rows are part of the **event stream on stdout** (cli-ux §4.6). Blastit's own
CLI refusals stay on stderr. `app.output` stays what the app printed, at `info`
(cli-ux R9).

The JSON log (`BLASTIT_LOG_FORMAT=json`) carries §4.4. `blastit check` lists `errors`
(R11).

### 5.2 Layer 2: the terminal view (owner choice 1)

| | A: log only | **B: sticky panel (recommended)** | C: `--ui` dashboard |
|---|---|---|---|
| What it is | layer 1 only | 4 lines pinned at the bottom: open errors, total, the last error's class, message, `file:line` and `serving`; `✓ resolved` after the next good response on that route | full screen (alternate screen): views, error list, latest trace, log tail |
| Scrollback, copy-paste, grep | yes | yes; the log scrolls above in the normal buffer | no: alternate screen with a fixed tail |
| Keyboard input | none | none | needed (select, scroll), which breaks cli-ux §5.1 "never reads the terminal" |
| New code (estimate) | 0 | `Panel` ~250 LOC + `panel.rs` ~200, resize through the existing signal loop | ~1 500 LOC plus raw mode and input, or a TUI library (a dependency, and threads in a forking process) |
| Failure modes | none | a `SIGKILL`ed run leaves the scroll region set (`reset` fixes it); restored on exit, Ctrl-C and panic | the same, plus a stuck raw mode |
| Elsewhere (CI, pipes) | the log | the log | the log |

Panel rules: R8. It is redrawn on events only, never animated, and never shrinks the log
below 10 rows.

Refused whatever the owner picks:
- a full-screen takeover by default;
- mouse input;
- notifications or the bell;
- clearing the scrollback;
- animation;
- a timer redraw.

### 5.3 Layer 3: the browser (owner choice 2)

| | (a) Vite overlay relay | (b) Blastit dev page |
|---|---|---|
| Runtimes | Vite views (SvelteKit, React Router, plain Vite) | all |
| Clients | HTML pages with Vite's client loaded | any; `curl` and API callers get plain text |
| Crashes, timeouts | no (no page is served to carry it) | yes (Blastit's existing `502`/`504` answers become the page) |
| New code (estimate) | ~150 LOC in `errors.mjs` (ws sender, clear on fix) | the head decision ~80 LOC in `view_reply.rs` + `blastit-devpage` ~300 LOC |
| Failure modes | the first relay can fire before the page's HMR socket opens (#614 saw Vite replay it; the mechanism is not isolated); clear-on-fix by `full-reload` is designed, **not yet tested** | an error reported only after the head (after-head failures, a late log call) cannot change the response; the log still has it |
| Prototype | #614 idea (a) | #614 idea (b), from raw stderr |

**(a) relay.** The bootstrap owns Vite's startup, so it registers a sender. On a request
NOTE in a Vite view, it sends
`{type:'error', err:{message, stack, id: file, loc:{file,line,column}, plugin:'blastit'}}`
using the already-mapped frames. After the next `dev.reload` that loads, it sends
`{type:'full-reload'}`, so a server-side fix clears the overlay (#614: today it only
clears on a client HMR update).

**(b) page.** It is decided **at the response head**, from what the scheduler already
has, with no hold, no buffer and no timer; nothing waits for it:
- **Blastit's own answers.** The `502` of a crash and the `504` of the existing request timeout are written by the scheduler today; in dev on loopback they become the page.
- **The view crate's own fallback 5xx.** The 500 a view crate writes itself (PHP's bailout answer, Node's `handler failed`, Python's fallback 500) carries a flag on its `RESP_HEAD`, set by the view crate. When the request's error was already reported, the page replaces it.
- **An app-rendered 5xx** (the framework wrote the body), whose error was reported before its head: under #651 choice 3A the page replaces it only when the head declares a body of at most 4 KiB (`Content-Length`), so a framework page that shows the error (Django DEBUG, React Router's ErrorBoundary: larger or streamed) is kept; under 3B the page replaces it whatever its size.
- **Everything else** goes out unchanged, as it does today: no error reported before the head, a head already forwarded, or a non-5xx status.
- When the page replaces a response, the view's body frames that follow are consumed and discarded (window credit granted as usual), so the view is never stalled.
- **What the page shows.** Built from the `error` event: request, time, route, class, message, app frames first, folded library frames, hint, `serving`, and for a crash the exit status or signal plus "its last output is in the terminal".
- **Format.** `Accept: text/html` gets HTML (R16). Anything else gets plain text.
- **Host check.** A request whose `Host` is not the loopback address or `localhost` gets the plain body, which blocks DNS rebinding (R9).

**(c) both** is recommended, and **(d) neither** remains possible. The reason for (c)
rather than (b) alone: Vite developers already watch the overlay for compile errors, and
(a) puts runtime errors in the same place at a small cost.

### 5.4 Production

- The views send NOTE, and the scheduler emits `error` events into the JSON log in full, split if needed (§4.4).
- There is no panel, no page and no overlay: those values are not constructed (R15).
- Respawn behaviour is unchanged. Every crash is one `error` event.
- The client gets the app's response, or Blastit's plain status body.

## 6. Security analysis

- **An untrusted producer.** NOTE comes from a view, which may be compromised. The protections are the bounded, never-panic codec (R13), a bounded corpus replay and property tests, the scheduler-side rate bucket (R14), and stamping from the channel (R14). Together they mean a view cannot attribute errors to another route or request, flood the log, or crash the scheduler.
- **Terminal escape injection (CWE-150).** Messages, paths and function names are attacker-influenced, since an exception message can echo request data. Every one goes through `Text` (cli-ux R18). The panel writes only renderer-built bytes.
- **The dev page leaks traces.** Traces carry app internals and whatever the app put in its messages. #614's marker `SECRET-XYZ-123` was printed verbatim, because the app printed it. Redaction by variable name was rejected: it misses what the app prints. The page is therefore guarded several ways:
  - it exists only behind a `Loopback` proof, in the dev composition (R15);
  - it is served only for a loopback `Host` (DNS rebinding, R9);
  - it is HTML-escaped, with no script, a strict CSP, `no-store` and `nosniff` (R16).

  The views hold no real credentials (the stage-0 swap), so a database password cannot appear in a trace. A test asserts that the launch environment's password appears in no `error` event and no page.
- **Production never sends a trace** (R10). The production composition holds no `DevPage`.
- **Log data, and a reversal.** Today `view.mjs` deliberately prints only a Node error's class name. This design logs the full **message** in production, as `cli-ux.md` §5.10 already accepted. The reason: the message is the app's own words, in the same category as `app.output` lines, which production already logs. Frames carry no local variables. Blastit adds no request data beyond the `request` event's method and routed path (never the query or headers).
- **The overlay relay** only writes to the page's own Vite HMR socket, which Vite authenticates by origin. It adds no listener.

## 7. Lab-first validation

### Wire (proposed §7 focused surface)

- `ErrorNote` round-trips, with every cap tested at and past its bound.
- A NOTE that is malformed, truncated, over-long or below `BLASTIT_FRAME_MAX` is dropped and counted.
- `0x15` on `http.chan` is refused.
- A bounded corpus replay plus property tests run in-crate under `make fast-check` (no nightly `cargo fuzz`).
- **Against the real scheduler over `UnixStream::pair()`:**
  - a flood of 500 NOTEs in 1 s gives at most 50 reports forwarded and `dropped` counted, while the requests of that view are served normally;
  - a forged foreign request id becomes off-request;
  - a NOTE claiming `kind` `crash`, `timeout`, `reload` or `refusal`, or `boot` on `view.chan`, is rejected and counted, and emits nothing;
  - a NOTE whose `class` is a sentence (`view stopped by SIGSEGV`) is rejected;
  - a crash mid-request gives exactly one `error`;
  - a 5xx head whose error was reported first becomes the page; one with no earlier report goes out unchanged.

### Real-binary E2E, red first

New files `crates/blastit/tests/e2e_dev_errors_{python,php,node,vite,crash}.rs`, with
#614's apps as fixtures. They cover every #614 cell that drops facts:
- a raw Node throw;
- Django with DEBUG=0;
- a PHP deprecation;
- PHP `exit(1)`;
- a Node first-boot import error;
- a Python first-boot traceback;
- a response failing after its head;
- a clean `exit(0)` mid-request;
- the existing request timeout, reported as `kind: timeout`.

Each test asserts, from the JSON log:
- exactly one `error` per incident, with class, message, the app frame's `file:line`, and `serving`;
- `error_id` on the `request` event;
- `repeat: 2` for a repeat;
- the launch-environment password absent.

From the pretty log at `COLUMNS=120`, it asserts the exact rows.

The #614 bugs #643–#650 carry their own tests in their own tasks.

### Repeated crashes

Four `SIGSEGV` requests give four `crash` reports (collapsed as `(N×)` in the pretty log),
and each next request is served by a freshly started view, exactly as today: no `503`,
no delay (R6). In dev, `faulthandler` runs under the view's seccomp filter (`zygote.rs`),
and the test checks that its stack reaches `app.output`.

### Panel

A pty run (`script -qec` at a fixed size), asserted through ADR-0020's `vt100` lab:
- the panel rows, and `✓ resolved`;
- the scroll region restored after SIGINT;
- no panel when stdout is piped, or when stderr alone is a TTY.

### Dev page

- Loopback gives the page.
- A `--host` exposed bind, and a foreign `Host` header, give the plain body.
- Production gives the plain body (privileged leg).
- An app 5xx with no earlier error report, and an app 5xx whose head declares more than 4 KiB, go out unchanged (3A); React Router's and Django DEBUG's pages are kept.
- Adversarial messages render inert: `</pre><script>`, CSI and OSC sequences, U+202E.

### Overlay relay

Chrome driven over CDP (the #614 harness) shows the overlay for a SvelteKit `load`
throw, and clears it after a server-side fix save.

There are no mocks: real views, real sockets, real pipes and a real pty.

## 8. Slices and migration

The work depends on `blastit-term` (#610 S1) and on `Row`/`Trace` (#610 S3). There is
one Cargo writer at a time. No `critical_*` file is expected to change: they assert
existing behaviour. A slice that does edit one lists it by name, with its reason.

| # | Slice | Paths | Blocked by |
|---|---|---|---|
| **S1** | **Wire and scheduler.** `Frame::Note` + `ErrorNote` + `note::origin` + caps; `Done` exit status; the channel table; the `ErrorEvent` + split (`error.part`) in `blastit-events`; the scheduler's `notes.rs` (validation, rate bucket, stamping, join, the crash owner, `error_id` on `request`); the corpus replay and the `UnixStream::pair()` tests. | `crates/blastit-frame/src/**`, `crates/blastit-frame/tests/note.rs`, `crates/blastit-events/src/**`, `crates/blastit-scheduler/src/scheduler/{notes,frames,views,view_reply}.rs`, `crates/blastit-scheduler/tests/notes.rs`, `docs/reference/log-events.md` | the TESTING_PLAN validation |
| **S2** | **Log and check.** `blastit::dev_errors::{hints, collapse}`; `SchedulerWiring`; the log rendering through `Trace`; `check --json` `errors` (R11); the repeated-crash E2E (four crash reports, four fresh views, no `503`). | `crates/blastit/src/{dev_errors/**,logs/**,check/**,stage1/**}`, `crates/blastit-scheduler/src/scheduler/run.rs`, `crates/blastit/tests/e2e_dev_errors_crash.rs` | S1, #610 S3 |
| **S3.0** | **Spike, PHP 8.3–8.6 `exit()` (its own task; blocks the rest of S3).** On each minor: does `exit()` unwind (unwind-exit exception) or bail out; where the exit status is read (`EG(exit_status)` after the unwind); whether `DONE{Bailed}` and the `R19` retire logic still classify it; reading the uncaught exception's frames while `EG(exception)` is set. Output: a research note and the exact hook points. | `docs/research/php-exit-unwind.md`, throwaway branch | S1 |
| **S3** | **Python and PHP adapters.** It builds on S3.0's findings. Python: the WSGI wrapper, root handler (`lastResort` kept), the Django signal, warnings, the boot NOTE on the probe socketpair, the report-once marker. PHP: the `zend_error_cb` wrap, the dev ini, the exit status, the boot compile check. Red-first E2E. | `crates/blastit-view-python/src/**`, `crates/blastit-py-shim/**`, `crates/blastit-view-php/src/**`, `crates/blastit-php-sapi/**`, `crates/blastit/src/supervise/load_probe.rs`, `crates/blastit/src/stage1/load_probe.rs`, `crates/blastit/tests/e2e_dev_errors_{python,php}.rs` | S3.0 (PHP half); S1 (Python half) |
| **S4.0** | **Spike, Vite 8.4 APIs (its own task; blocks the rest of S4).** Whether `customLogger` (or a wrap of `server.config.logger`) sees every compile error with `err.id`, `err.loc` and `err.plugin`; whether `server.ssrRewriteStacktrace(stack)` exists and returns a mapped string without mutating the error; how to detect an error Vite already rewrote. **Fallback** if `ssrRewriteStacktrace` does not exist: `server.ssrFixStacktrace(err)`, called at most once per error and skipped when the error is already rewritten. Output: a research note. | `docs/research/vite-error-apis.md`, throwaway branch | S1 |
| **S4** | **Node and Vite adapters.** It builds on S4.0's findings. `bootstrap/errors.mjs`: the catch, the hooks with `process.exit(1)`, the boot NOTE, the Vite logger, mapping once. Red-first E2E. | `crates/blastit-view-node/bootstrap/errors.mjs`, `crates/blastit-view-node/bootstrap/view.mjs` (import only), `crates/blastit-view-node/src/**`, `crates/blastit-node-shim/**`, `crates/blastit/tests/e2e_dev_errors_{node,vite}.rs` | S4.0 |
| **S5** | **Terminal view and browser, as answered in #651** (paths per option in §1.5). `Panel` + `dev_errors/panel.rs` (1B) or the dashboard (1C, after an ADR-0020 amendment); `blastit-devpage` + the head decision (2b/2c) and/or the relay (2a/2c). The pty and CDP tests. Publish `docs/reference/dev-errors.md`: drop the Draft note, rebase the links. | `crates/blastit-term/src/panel.rs`, `crates/blastit/src/dev_errors/panel.rs`, `crates/blastit-devpage/**`, `crates/blastit-scheduler/src/scheduler/view_reply.rs`, the view crates' fallback-500 flag (`crates/blastit-frame/src/frame/**`, `crates/blastit-view-{python,php}/src/**`), `crates/blastit-view-node/bootstrap/errors.mjs`, `Cargo.toml`, `Cargo.lock`, `crates/blastit/tests/e2e_dev_errors_{panel,page}.rs`, `docs/reference/**`, `docs/design/dx-dev-errors.md`, `zensical.toml` | S2, S3, S4, #651 |

### 8.1 Migration table: today → the model, with the #614 bugs

| Today (#614 evidence) | In the model | Where |
|---|---|---|
| A trace is 10–20 `app.output` rows, separate from its request | One `error` row, joined by `request_id` | S1, S2 |
| A raw Node `throw` prints `stream 2 failed: Error` | A NOTE with message and stack | S4 |
| Django with DEBUG off prints nothing | The Django signal and the root handler | S3 |
| PHP deprecations are silent; `exit(1)` is logged as `status=0` | Dev ini; exit status on `DONE` | S3 |
| Node first-boot error "not copied here" | Boot NOTE | S4 + **#645** |
| PHP broken entry served as an empty 500 | Boot compile check, refused | S3 + **#644** |
| A broken save kills the view on Node and PHP | `reload`, `serving: old_version` everywhere | **#643** |
| `200 view_died` / `outcome: ok` after the head | `after_head`, the status as sent, `error_id` | S1 + **#647** |
| `vite.config` error cut off; respawn per request | `compile` in full; each respawn reported once, repeats collapsed | S4 + S2 + **#648** |
| A planned reload logged as `WARN process.exited signal=9`; `RETIRE … not a live view` | `info process.retired reason=reload`; an unplanned SIGKILL (OOM) stays a `crash` | **#649** |
| Port in use and missing entry worn as `app.output` | A `refusal` (ADR-0020 `Refusal`) | **#650** |
| A Node project with no entrypoint refused in WSGI wording | A runtime-neutral refusal | **#646** |
| A crash respawns on every request, with nothing but `signal=11` | Unchanged respawn; one `crash` report each time, repeats collapsed | S1, S2 |
| A clean `exit(0)` mid-request is a bare 502 | A `crash` with `status 0` | S1 |
| A hang is silent until the 30 s / 120 s timeout | Unchanged timeout; reported as `kind: timeout` when it answers | S1 |

### 8.2 Out of scope from #614 (follow-ups the planner files)

- A **plain client-side syntax error** (vanilla Vite) shows no overlay and no `file:line`. This is in Vite's client, not on Blastit's server path.
- A **SvelteKit `vite.config` save** prints `listen EPERM ::1:5173` and a storm of `403 no upgrade export`s.
- A **missing `entrypoint node` file under Vite** is silent.
- **`--no-reload`** silently stops Vite's HMR too.
- **Denied egress** is a silent `EPERM` on every runtime. It needs an `egress.denied` event from the egress side, which the hint table then names.
- **`dev.reload.unavailable`** was not reproduced. It stays a `warn` event, shown as a `warning` row in the panel.

## 9. Proposed `TESTING_PLAN.md` update (human gate, not applied here)

These are added to §4 "Local Development". They refine the existing stories "An app that cannot start does not hang the browser" and "Live reload with syntax-error resilience".

- **One readable error per failure:** When the app raises, crashes, times out or fails to load, the log shows it once, as one entry, and the app keeps being served exactly as it is today. The entry names the error, the file and line in the developer's own code first, the request it broke, and whether the app still serves. A repeat is one line with a count.
- **The same error looks the same in every language:** Python, PHP and Node apps that fail the same way produce the same kind of entry with the same facts. That includes the cases that print nothing useful today: a bare Node throw, Django with debug off, PHP `exit(1)`, and a first-boot import error.
- **A broken save keeps the app up, and a broken start is refused:** A save that breaks the app leaves the last working version serving, in every language. An app that cannot load at start is refused, with the error shown.
- **A failed response is never reported as a success:** When a response fails after it started, the log says so, even though the browser already received a success status.
- **The current error stays in sight** *(depends on #651 choice 1: withdrawn under 1A, reworded under 1C)*: While the log scrolls, the latest unresolved error stays visible in the terminal, and is marked resolved once the route answers again.
- **Errors in the browser, only on the developer's machine** *(depends on #651 choice 2: reworded under 2a, withdrawn under 2d)*: A page that fails shows what went wrong while developing locally. It never does so when the server is reachable from other machines.

This is added to §5 "CI/CD Completeness & Formatting":

- **Errors from the test run are listed:** `blastit check` lists the application errors its run produced, in both human and machine-readable output, without failing a run that passes.

This is added to §6 "Production Deployment & Zero-Trust Isolation":

- **Errors are logged, never shown:** In production, the same error entry goes to the log with every detail. The client gets a plain error, never a trace.

This is added to §7:

- **Error reports from application processes:** Size and rate limits are enforced. Malformed, forged or flooding reports are dropped without effect on other routes.

## 10. Alternatives considered

- **Parse stderr text into traces** (the prototype's method). Rejected. It misattributes (§4.2), it cannot recover what was never printed, and it can be spoofed.
- **#614's `Ctl::Output` ring of stderr, with a 100 ms hold, as the page's source.** Rejected. It races, it correlates by pid and time, and it shows raw output.
- **Init as the crash owner.** Rejected. It would race the scheduler's `view_died` and give two events per crash (review). The scheduler already receives `Ctl::Exited`.
- **A dev-only NOTE.** Rejected. The production log would lose facts, and a dev/prod split is what hid the Node throw.
- **A TUI library for C.** Rejected (§5.2).
- **Redacting by variable name.** Rejected: it misses what the app prints.
- **A dev crash pause with backoff, `503` holds, a held 5xx response state, a "still waiting" row.** Proposed in the first accepted version, **rejected by the owner** (2026-12-07): Blastit never takes the app offline or withholds a request on its own in dev.

## 11. Review Resolution

**Owner ruling (2026-12-07), applied:** the crash pause and backoff (old R6), the
`503`/`Retry-After` holds, the `Held` response state, the 10 s "still waiting" row (old
R7), the dev 5xx delay and the production crash-loop `warn` per minute are removed. The
browser page is decided at the response head. The report-rate limit stays: it drops
reports only.

**Strategist (first acceptance pass, #616 comment 7485399673)**, all six fixed:
(1) §1.5 maps every #651 option to R8/R9/R15/R16, the page decision and
`blastit-devpage`, the labs, the §9 stories, the dx page, S5's paths and ADR-0021
5–7, and says 1C reopens ADR-0020's "no TUI" and "never reads the terminal"; #651's
body names the slice S5. (2) Provenance: the view's fields sit under `app`, a NOTE's
kinds are limited (R13a), `dropped`/`after_head` leave `ErrorNote`, the class charset
is restricted, and the forged-kind test is in §7. (3) The supersession list has six
points (§4.4), and ADR-0020 and `cli-ux.md` carry the pointer. (4) `frames_omitted` is
defined once, and the JSON example agrees with R2. (5) S3.0 and S4.0 are their own
blocking spike tasks, with `ssrFixStacktrace` named as the fallback. (6) The dx page's
Draft note says its outputs are the target form drawn by a stand-in renderer.

One parallel round: `review-arch` returned FAIL with 4 blockers and 10 majors, and
`review-ux` returned FAIL with 1 blocker and 12 majors. Everything was resolved in one
pass.

**review-arch**

- [BLOCKER] No mechanism for the page existed. Fixed then with a `Held` state; **that state was removed by the owner ruling**, and the page is now decided at the response head (§5.3).
- [BLOCKER] The 50/s cap was enforced only by the view. **Fixed:** a scheduler token bucket (R14), with raw-socket tests.
- [BLOCKER] The load probe has no report pipe. **Fixed:** a new socketpair, with the verdict from the exit code (§4.5).
- [BLOCKER] A crash produced two events. **Fixed:** the scheduler is the single owner, `Ctl::Exited` arrives in either order, and there is no second event (§4.2).
- [MAJOR] The backoff owner. **Moot:** the owner ruling removed the backoff.
- [MAJOR] `run` would take 7 arguments. **Fixed:** `SchedulerWiring`.
- [MAJOR] Python reported twice. **Fixed:** the report-once marker and the thread-local request id.
- [MAJOR] PHP `exit` unwinding, `display_errors`, and the frames. **Fixed:** the dev ini, and the S3 spike.
- [MAJOR] Node hooks stop the exit. **Fixed:** `process.exit(1)` after the NOTE.
- [MAJOR] `view.mjs` size and unverified Vite APIs. **Fixed:** `errors.mjs`, and the S4 spike.
- [MAJOR] Splitting covered frames only. **Fixed:** every string, by the `truncated` rule (§4.4).
- [MAJOR] The production-message reversal was not acknowledged. **Fixed** in §6.
- [MAJOR] Paths and slice size. **Fixed:** five slices, test files named, the `critical_*` rule stated.
- [MAJOR] Lab gaps. **Fixed:** flood and forged-id tests, the password check, `faulthandler` under seccomp, and an in-crate corpus (the held-response test went with the `Held` state).
- [MINOR] `0x15` on `http.chan`, `Done` matching with `..`, caps and `origin` defined once, `blastit-devpage` kept off `blastit-term`, the `Loopback` proof, the frame-max floor, the dangling references: **all fixed**.

**review-ux**

- [BLOCKER] #651's premise. **Fixed:** the issue body now says the terminal pictures come from a stand-in renderer, that clear-on-fix is untested, and that the app frame comes first.
- [MAJOR] The stream and the panel gate. **Fixed:** stdout carries the event stream, and the gate is on stdout (R8, §5.1).
- [MAJOR] The layout width. **Fixed:** the 23-wide name column, examples at 120 columns, and the overflow rule.
- [MAJOR] App frame first. **Fixed** in R2, §1.2 and §5.1.
- [MAJOR] The hidden misattribution. **Fixed:** cited in §1.2.
- [MAJOR] The unproven Node claim. **Fixed:** §1.2 says it is not prototyped.
- [MAJOR] The browser comparison. **Fixed:** the §5.3 table.
- [MAJOR] Unaddressed #614 findings. **Fixed:** §8.1 and §8.2.
- [MAJOR] Missing stories. **Fixed:** added for R5, R11 and R12.
- [MAJOR] Supersession. **Fixed:** ADR-0020 decision 8 and cli-ux §5.10, on three points (§4.4).
- [MAJOR] `--json` on `dev`. **Fixed:** `BLASTIT_LOG_FORMAT=json`.
- [MAJOR] The dx steps. **Fixed:** two terminals and a named app.
- [MAJOR] Vocabulary. **Fixed:** the `serving` table and the hint table.
- [MINOR] Counts and the capture row, the cli-ux R-number references, the Vite API names, the ASCII glyphs (ADR-0021), the layer/choice naming, the `refusal` kind on the dx page, the Draft note removed in S5, the dead link, the story wording and section names, Host-header validation, and S5 blocked by `blastit-term`: **all fixed**.
