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

!!! note "Extended by #667 (ADR-0022): the log stream"
    The human dev log is now a **log stream**: all of the app's output in a classified
    lane between request rows, with chronology annotations and an error tree under its
    request row (§12). §12 replaces the human layout of §1.2 and §5.1; the `error`
    event, the NOTE, provenance and production are unchanged.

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

*The human layout below is superseded by §12 (the log stream). The JSON content stays as written.*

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

*The human layout below is superseded by §12 (the log stream). The JSON content stays as
written.*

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

## 12. The log stream (#667, ADR-0022)

The owner widened the design from errors to **all of the app's output** in dev.
- Request rows stay as they are.
- Between them, everything the app writes is shown in a **lane** on the left, under a mark coloured by class: grey for output and info, orange for warnings and unlabelled stderr, red for errors.
- Annotations make the order of arrival visible.
- **Nothing is attributed to a request, and nothing is reordered:** the order is the order of arrival at the one writer.

This section replaces the human layout of §1.2 and §5.1. The `error` event, NOTE, provenance and production (§3–§6) are unchanged. The standing rule applies throughout: Blastit never takes the app offline, and never pauses, holds, delays or reorders it in dev.

**Prototype.** Branch `667-log-stream-proto` @ `6d9bc10b`, `docs/spikes/667-log-stream/` (README: how to read every file).
- **What ran.** The real binary served Flask, Django (with and without a `django.request` handler), structlog, loguru, raw Node, pino and winston, SvelteKit, Express, plain PHP and Monolog. uvicorn was captured standalone, because FastAPI is ASGI.
- **How it was drawn.** The binary's JSON events were drawn by a stand-in renderer, `tools/logview.py`, in **arrival order**, at 80 and 120 columns, in dark, light and ASCII.
- **Simulations, all labelled.**
  - Where the design has a hook (an uncaught exception, a standard-library `logging` record, loguru's sink, PHP's error callback, Node's `console.error`), the stand-in turns a printed traceback into a tree under the **very next** row of its view, and only if that row is a 5xx; otherwise it is discarded. This simulates the adapter's request-tagged NOTE. Blastit never joins by route or position.
  - Two `*-sim-adapter` casts fill data gaps that only the adapters close: Django with DEBUG off, and a raw Node `throw`.
- **Python chains.** The decision table was run on real exception objects (`lab/chain_lab.py`, `casts/python-chains.txt`).

### 12.1 Before and after

Today (`casts/flask-today`): one Flask session is about 140 rows, 96 of them
`WARN app.output`, with one row per traceback line. Here is the proposal for the same
run, at 80 columns (`casts/flask-proposal-80-{dark,light}.png`):

```text
   15:36:45 ● ready  1 view(s)
│ listing 3 products
│ INFO:shop:served 3 products
┗▶ 15:36:46 ✓ 200 GET /products → shop  1.4ms
┃ WARNING:shop:price missing for sku 1042, using 0
┗▶ 15:36:47 ✓ 200 GET /cart → shop  4.4ms
▌ ERROR:app:Exception on /checkout [GET]
┗▶ 15:36:48 ✗ 500 GET /checkout → shop  3.2ms
            ╰─ ValueError: price is missing
               at price_of  ./app.py:11  ← your code
               caused by KeyError: 'price' · ./app.py:9
               … 4 library frames
▌ ERROR:app:Exception on /checkout [GET] · same lines as before (2×)
┗▶ 15:36:49 ✗ 500 GET /checkout → shop  15.4ms
            ╰─ ValueError: price is missing · same as before (2×)
```

Django with DEBUG off prints nothing today. With the adapter's NOTE
(`casts/django-sim-adapter-proposal-80`, simulated) it gives this:

```text
┗▶ 16:00:45 ✗ 500 GET /checkout → shop  47.8ms
            ╰─ ValueError: price is missing
               at price_of  ./shop/views.py:13  ← your code
               caused by KeyError: 'price' · ./shop/views.py:11
```

A logged error that **no NOTE carries** stays in the lane, without a tree glyph. Here is
Monolog writing to `php://stderr` (`casts/monolog-proposal-80`):

```text
▌ [2026-12-07T15:44:46.606890+00:00] shop.ERROR: checkout failed
▌   RuntimeException: price is missing
▌   at ./public/index.php:20  ← your code
▌   caused by OutOfBoundsException: cart has no price · ./public/index.php:16
```

**An order that looks wrong is left as it arrived** (`casts/structlog-proposal-80`).
structlog wrote `checkout failed` through a pipe, and it arrived after its request's row:

```text
   15:37:11 ✗ 500 GET /checkout → shop  2.1ms
▌ 2026-12-07 16:37:11 [error    ] checkout failed
```

The adapters remove most of these cases (§12.2). What remains is shown as it is, and the
owner judges it from this capture.

### 12.2 The stream model

```mermaid
flowchart LR
    subgraph view["view process (dev)"]
        cap["adapter: language-level output and NOTEs<br/>(print, logging, console, error_log)"] --> ring["one FIFO ring, 256 KiB<br/>OUT · NOTE · end frames<br/>threads only append;<br/>full → drop oldest OUT, count"]
        fd["raw fd 1/2: C code, subprocesses,<br/>pino via sonic-boom, Monolog to php://stderr"]
    end
    ring -- "I/O thread drains in FIFO order,<br/>non-blocking view.chan;<br/>WINDOW at the next frame boundary" --> sched["scheduler"]
    sched -- "ONE ordered non-blocking event queue<br/>(bounds: item 5)" --> init["init: always drains every pipe"]
    fd -- "pipe, always drained" --> init
    init -- "non-blocking sink, POLLOUT;<br/>full → drop oldest app lines, count" --> term["terminal or JSON stdout"]
```

**The chronology guarantee, stated plainly.**
- The order on screen is the order in which lines **arrive at init**, the single writer. Nothing is guessed, attributed or reordered.
- A request's row is written **when its response ends** (`RespEnd`/`RespEndCost`), or at the timeout or the client's disconnect.
- Output the adapter captured while that request was running travels on the same `view.chan`, ahead of the response's end, so it **shows above the row**.
- Output written after the response ends shows after the row: a WSGI `close()`, a PHP shutdown function, a Node `'finish'` handler.
- Output from another view, or output that bypasses the adapter through a raw pipe, shows in its own arrival order. It can therefore look out of order (§12.1, structlog). It is never moved.

**`OUT` frame** (`0x16`, `view.chan`, dev only):

| Field | Wire |
|---|---|
| id | always `0`; added to `requires_zero_id` beside ctl and `READY` |
| `stream` | `u8`: out or err |
| `log_level` | `u8`: 0 for none, then debug, info, warning, error, critical |
| `logger` | at most 128 B |
| `text` | at most `MAX_LINE_BYTES`; longer lines are split the way `app.output` splits |
| `note_seq` | `u32`, 0 for none. It pairs a logged line with the NOTE that carries its exception, in the same view only. It is never a request id |

**Gating.** The view learns dev mode from its boot configuration. The scheduler refuses
`OUT` in production and on `http.chan`: it is counted and dropped, failing closed. S2.0
adds the channel table to `codes.rs`.

**Never blocking the app** (the owner's ruling). These rules are checked against `crates/blastit-view/src/wire.rs`, where today's writer is a blocking `UnixStream` behind one `Mutex`, shared by the request threads and the I/O thread's WINDOW sends.

1. **One FIFO ring per view process** (256 KiB) carries, in order, every `OUT` line, every NOTE, and every request's **end frames**: `RespEnd`/`RespEndCost`/`RespAbort`, then `Cost`, then `Done`, appended in the order the request thread produces them, so a `Cost` never overtakes the `RespEndCost` it belongs to (`view_reply.rs` charges at the view's end). App and request threads **only append** to it:
   - end frames are small and bounded by the requests in flight. They use a **reserved share** of the ring (16 KiB), so they always fit;
   - NOTEs are bounded in the view by ADR-0021's rate bucket. A NOTE that does not fit degrades to its `OUT` line with `noted: false`, and the drop is counted;
   - when the ring is full, the oldest `OUT` lines are dropped, and one `… N lines of app output dropped` line says so when there is room again. End frames and NOTEs are never dropped.
2. **`view.chan` becomes `O_NONBLOCK`.**
   - The socket and its **parked partial frame** sit behind one `Mutex`, as the socket does today (`wire.rs`). The ring has its own lock, held only to pop an entry, never across a socket write.
   - `try_write_frame` returns `WouldBlock` instead of waiting, and parks the rest of a frame it has started. Ring entries are capped at `MAX_LINE_BYTES` plus their header, so a parked frame is at most about 2 KiB.
   - **A direct frame always finishes the parked frame first, unconditionally and with no timeout.** Direct frames are `RespHead`/`RespBody` from a request thread and WINDOW from the I/O thread. Frames never interleave.
   - Direct frames wait for writability and **never park**: a `RespBody` write returns only when its whole frame is on the socket. That is the response's own backpressure, as today.
   - A request thread appends its end frames only after its last `RespBody` has returned. All of this happens on one thread, so the socket order is body, then end, then `Cost`, then `Done`.
3. **The view's existing I/O thread drains the ring strictly in FIFO order**, with `try_write_frame`. On `WouldBlock`, the frame parks and the thread moves on.
   - WINDOW, the I/O thread's own frame, is the only frame that jumps the FIFO, at the next frame boundary: behind at most one parked frame.
   - **Wake-up.** The I/O thread `poll`s three sources:
     - `POLLIN` on `view.chan`, as today;
     - `POLLOUT` on `view.chan`, armed only while the ring holds entries or a frame is parked, so an idle view never spins;
     - an `eventfd` that an append signals when the ring goes from empty to non-empty. The `eventfd` write is non-blocking and never waits.

     Before it sleeps, the thread clears the `eventfd` and checks the ring again, so no wake-up is lost. An end frame appended while the scheduler is silent therefore still leaves at once, and the worker slot frees.
   - No new thread is added.
4. **Ordering at a response's end follows from the FIFO.** A request's `OUT` lines and NOTE were appended before its end frames, so they go out first. That is how a NOTE precedes its `Done` (§4.2), and a request's output precedes its row.
   - **This is protocol order only, not an added wait.** The request row is emitted when `RespEndCost`, then `Cost`, then `Done` arrive, as today. Those frames simply sit behind the lines queued before them on the same socket.
   - This design adds no wait, window, hold or timer. `print()`, logger calls and the request handler never wait on the ring.
5. **The scheduler routes every event through one ordered, non-blocking queue to init:** rows, `error` events, `app.output` from `OUT`, and lifecycle events. That keeps arrival order, and removes today's blocking write in the scheduler loop (`crates/blastit/src/roles.rs`, `Emit`'s contract in `scheduler/mod.rs`). The queue does not reuse `logs/lines.rs`'s `write_line`, whose first write error marks the sink dead forever.
6. **Init always drains every pipe, and never blocks on the terminal.** Today init writes with a blocking `write_bytes` (`logs/lines.rs`). A paused `blastit dev | less`, or an XOFF, would stop init's loop; the raw pipes would then fill, and the app's direct writes would block: pino via sonic-boom, Monolog to `php://stderr`, C code, subprocesses. In dev, therefore:
   - init's poll loop reads the scheduler's pipe and every view's raw pipes on every wake-up, and only **appends** formatted lines to a bounded **sink queue**;
   - the sink writes to the terminal (or the JSON stdout) with non-blocking writes when `poll` reports `POLLOUT`, which is armed only while the queue is non-empty. A partly written line is finished first;
   - to stay non-blocking without changing the file description the shell shares, the sink opens its own description of fd 1: `/proc/self/fd/1` with `O_NONBLOCK` for a terminal, pipe or file, or `send` with `MSG_DONTWAIT` for a socket. Only if neither is possible does it set `O_NONBLOCK` on fd 1, restoring the flag at exit.
7. **Honest bounds**, the same in the scheduler's queue (item 5) and init's sink queue (item 6):

   | Kind | Bound | When it is full |
   |---|---|---|
   | app output lines, from `OUT` or a pipe | 1 MiB | the oldest are dropped; one `app.output.dropped {route, count, where}` takes their place |
   | rows, `error` events, lifecycle events | 4 MiB, about 15,000 rows | the oldest are dropped; one `log.dropped {count}` takes their place |

   - Rows are dropped only after app lines are gone, and only when the reader has stalled for about 15,000 rows. A terminal that keeps reading loses nothing but what it falls behind on.
   - **The 4 MiB row bound is a dev-only memory safety rule.** It drops only lines Blastit has not yet written. It never drops, delays or refuses a request, and it never touches the app.
   - Memory is bounded in every case, and the app never waits.
   - **These bounded, dropping sinks exist in dev only.** In production, init keeps today's blocking writes, because production logs everything.

**What each adapter captures** (dev only):

| Runtime | Captured at | Notes |
|---|---|---|
| Python | In the **forked child**, before it enters the request loop: `sys.stdout`/`sys.stderr` re-pointed to line-buffered writers into the ring, and **`logging.StreamHandler.emit` patched at class level**, so handlers created before the fork (`basicConfig` at import) and after it (`django.setup()`'s `LOGGING`) are both covered. A record carries `levelname` and logger name, formatted by the app's own formatter | Output printed at import time in init (preload) stays on the pipe, as today. So does a writer that kept a reference to the original stream object before the fork (a structlog `PrintLogger` built at import): it arrives as `source: pipe` |
| Node | `console.*` (`log`/`info`/`debug` → out; `warn`/`error` → err) and `process.stdout/stderr.write`, overridden in the bootstrap | Blastit's own `blastit view:` lines use the **saved original** `write` and become event rows, never lane lines. A NOTE from an async continuation is attributed with `AsyncLocalStorage` |
| PHP | The shim's `log_message`: diagnostics with their level, and `error_log` with none | A line outside a request (`bt_current == NULL`: shutdown functions, `error_log` after the response) goes to a **view-scoped sink with id 0** instead of being dropped as today |

**Bounds.**
- An `OUT` text is at most `MAX_LINE_BYTES`. Joined `part`s are capped at the same, with a `…` marker.
- The pretty-printing of a JSON log line goes at most 4 levels deep and produces at most 2 KiB.
- A lane tree has at most 8 lines.
- Pipe lines keep `LineBuffer`'s bound.

**Production is unchanged:** pipes, JSON `app.output`, no `OUT`, no new fields. The NOTE
path (§4) stays in dev and production.

### 12.3 Classification

The first rule that applies wins:

| # | Rule | Class |
|---|---|---|
| 1 | A line whose exception went out as a NOTE (`note_seq` paired, NOTE accepted) | **red**, the log message only (§12.5) |
| 2 | The adapter's structured level | `debug`/`info`/`notice` → **grey**; `warning`/`deprecated` → **orange**; `error`/`critical`/`fatal` → **red** |
| 3 | A recognised line format, anchored at the start of the line (pipe lines, unhooked loggers) | its level, mapped as in rule 2 |
| 4 | A framework access-log line (`500 GET /checkout`, uvicorn's `"GET /x HTTP/1.1" 200`) | **grey** |
| 5 | Otherwise | stdout → **grey**, stderr → **orange** |

**Recognised formats** (all seen in the captures):
- Python's default `LEVEL:logger:`;
- uvicorn's `INFO:     `;
- `LEVEL logger:`;
- Flask's `[time] LEVEL in module:`;
- loguru's `date time [offset] | LEVEL |`;
- structlog's console `date [level ]`;
- Monolog's `[date] channel.LEVEL:`;
- PHP's `PHP Warning:`/`Notice:`/`Deprecated:`/`Fatal error:`;
- JSON lines with a `level` (pino 10–60, winston and structlog strings).

So uvicorn's `INFO:` on stderr is grey (`casts/fastapi-sim-proposal-80`). PHP `error_log`
carries no level and stays orange.

**Text rules.**
- The app's words are never rewritten, with two exceptions: a JSON log line shows as `LEVEL msg  key=value`, with the keys dimmed; and a PHP diagnostic shows the project-relative `file:line` instead of `in /abs/path on line N`.
- The app's own SGR codes are stripped. Every other control sequence is escaped (`Text`, cli-ux R18).
- Blastit's own lines are event rows, never lane lines: `blastit view: …` lines, and the Vite startup line.
- **One write call is one record, with one class:** the class of its first line. A `print`, a `console.error` or a logger's single write with embedded newlines (structlog's message plus traceback) stays one colour. The adapter knows the call's boundary. Pipe bytes do not carry it, so pipe lines are classed one by one.
- Identical consecutive lane blocks collapse to the block's strongest line plus `· same lines as before (N×)`, in the strongest class, so a repeated error still shows its message. Identical consecutive single lines inside a block collapse to `line  (N×)`.

### 12.4 Chronology annotations

- **The lane.**
  - Every app line starts with its class mark in column 0: `│` grey, `┃` orange, `▌` red.
  - Consecutive lane lines form a block.
  - When the next event row arrives, it is drawn with the connector `┗▶` and one space in its gutter. **Its meaning is chronology only: "the lines above arrived before this row".** It never claims that a line belongs to that request. A block that arrived while nothing ran still joins the next row; the legend says so.
  - A row with no block above it starts with three spaces.
- **Event rows.** Requests (`✓`/`✗ status METHOD /path → view duration`), `● ready`, `✗ view … stopped (exit N) · restarts on next request`, and `· view …: …` for Blastit's own notes.
- **Row times.** Rows show `HH:MM:SS` in UTC, as cli-ux §5.3 decided, and the JSON `ts` stays UTC. A time printed inside an app line is the app's own words: structlog prints local time.
- **A request's own error** hangs under its row as a `╰─` tree, joined exactly by `error_id` (§4.2):
  - the core error;
  - `at function  ./file:line  ← your code`, or `at (none in your code, inside <library>)` when there is no app frame;
  - the cause or context;
  - `… N library frames`.

  A logged error with no NOTE is drawn in the lane **without** the tree glyph, so `╰─` always means "this request's error".

  A repeated tree is `Class: message · same as before (N×)`. Repeats are counted **per method and path**, so the first failure of each path always shows its full tree.
- **Refused:**
  - attributing a lane line to a request, by time, pid, route or text;
  - any reorder window, timer, hold or sleep;
  - a request-start row;
  - a "trace below" pointer that implies a join.

**ASCII fallback** (`TERM=dumb`, a locale that is not UTF-8):

| Unicode | ASCII | | Unicode | ASCII |
|---|---|---|---|---|
| `│` | `|` | | `✓` | `ok` |
| `┃` | `!` | | `✗` | `!!` |
| `▌` | `#` | | `●` | `*` |
| `┗▶` | `` `> `` | | `→` | `->` |
| `╰─` | `` `- `` | | `·` `…` `×` | `-` `...` `x` |

With `NO_COLOR` (or `--color never` once #617 choice 2 is answered), colour goes and the
shapes stay. The marks `│ ┃ ▌` still tell the classes apart.

### 12.5 Dedup: a logged traceback versus the structured error

- **Python.** A `logging` record with `exc_info` is handled in one call. Such records come from Flask's `app.logger.exception`, Django's `django.request`, `logging.exception`, and structlog through the standard library.
  - The adapter emits the request's NOTE (the exception).
  - It then emits the record's message as one `OUT` line with the same `note_seq`, formatted from a copy of the record without `exc_info`.
- **Pairing in the scheduler.** The scheduler sets `noted: true` on that line only if it accepted the NOTE. If the rate bucket or a cap dropped the NOTE, the line goes out with `noted: false` and the text the record would have printed, so nothing is lost.
- **The report-once marker** is keyed by exception-object identity per process, and cleared when the request ends. A second report of the same exception is a plain line marked `shown above`.
- **Node.** `console.error(err)` with an `Error` argument works the same way. **PHP:** a fatal or an uncaught exception goes to the shim's error callback as a NOTE, and its `log_message` echo is not shipped twice.
- **A handled `logger.exception` whose request still answers 200** keeps its tree under the `✓ 200` row, labelled `logged; the request still answered 200`.
- **Loggers that write past the language layer** (pino via sonic-boom, Monolog to `php://stderr`, an unhooked loguru or structlog sink) produce no NOTE.
  - **Single-line** structured payloads (pino's `err.stack`, Monolog's `{"exception": …}`) are parsed with a bounded parser (at most 64 frames, 16 KiB) into the §12.6 model and drawn as a lane tree.
  - A **multi-line** text traceback on a pipe is not parsed: it stays as plain lane lines.

### 12.6 Python chains and groups: the decision table

Proven on real exception objects (`casts/python-chains.txt`).
- "App" means a frame under the project root (the manifest's `dir`) and outside `site-packages`/`dist-packages`/`node_modules`/`vendor`.
- "Folded" counts the head's library frames.

| Case (real trace) | Head | Your code | Secondary line | Folded |
|---|---|---|---|---|
| plain raise | the exception | innermost app frame | — | library frames |
| `raise B from A` (`/explicit-cause`) | **B**, `ValueError: price is missing` | B's innermost app frame, `shop_flask.py:14 in price_of` | `caused by KeyError: 'price' at :12` | 11 |
| `raise B from A`, **different message** (`/config-cause`, the review's counterexample) | `RuntimeError: bad config 'DB_URL'` | `:62` | `caused by KeyError: 'DB_URL' at :60`: the cause is kept | 11 |
| implicit context (`/implicit-context`) | **B**, `NameError …` | `:27` | `while handling KeyError: 'price' at :25` | 11 |
| `raise B from None` | B | B's app frame | — | 11 |
| nested `ExceptionGroup`, 4 leaves | `ExceptionGroup: 4 cart checks failed (3 sub-exceptions)` | `:46` | up to 3 leaves depth-first, `[path] Class: msg at file:line`, then `… N more` | 11 |
| raised in a library (`json.loads`) | `JSONDecodeError …` | the app's call site, `:53` | — | 14 |
| user middleware logs and re-raises | the original exception | the **raise site** `:14`, never the middleware | the original cause | 5 |
| Starlette's ServerErrorMiddleware re-raise | the original | `shop_fastapi.py:10` | `caused by KeyError` | 41 |
| Django DB wrapper (**same message** and a **driver** cause: `sqlite3`, `psycopg`, `MySQLdb`, …) | `OperationalError: no such table … (wraps sqlite3.OperationalError)` | the `execute` call, `urls.py:9` | — | 13 |

When the head has no app frame, the innermost app frame down the chain is used. With none
at all, the line is `at (none in your code, inside <library>)`. Node uses the same table
(`err.cause`, or the second block SvelteKit prints), and so does PHP (`getPrevious()`,
printed first and then as `Next …`).

### 12.7 Rendering through `blastit-term`

`blastit-term` does not exist on develop yet; #610 S1 creates it, and S2 is blocked by it.
It gains three generic blocks, which know no Blastit noun:
- **`Lane { class: LaneClass, text: Text }`**, with `LaneClass { Out, Warn, Err }`. The renderer owns the mark, its colour, the block collapse, and the wrap: a continuation keeps the mark.
- **`Join`**, the renderer's own state. A `Row` that follows a `Lane` gets the connector.
- **`Tree { head: Line, lines: Vec<Line>, folded: Count, repeat: Option<RepeatOf>, attached: bool }`**. `attached` draws `╰─` under a row; otherwise the tree has no glyph and sits in the lane.

Glyphs live in the `Glyphs` table (§12.4); the S2 paths include `cli-ux.md`'s glyph
table. Request rows use a dev `RowSpec`, `time · glyph · status · method path → view ·
duration`. Lane and tree lines wrap at word boundaries with their mark or hanging indent,
and tokens wider than the width are split. **Request rows never wrap** (cli-ux R7). A `·` note row, which carries Blastit's own sentence (`view shop: vite dev server …`), wraps at word boundaries under its text column, never mid-word. This amends R7 for note rows only.

### 12.8 The JSON log

In dev only, `app.output` gains four fields:
- `log_level`, lowercase or `null` (not `level`, which is the event's own level);
- `logger`, or `null`;
- `source`: `frame` or `pipe`;
- `noted`, a boolean.

There is also one new event, `app.output.dropped {route, count, where}`. The JSON log
carries every line that reached the scheduler or init. Production JSON is unchanged.

### 12.9 Fallbacks and width

| Condition | Rendering |
|---|---|
| `NO_COLOR` | no colour; the marks `│ ┃ ▌` and the level words still tell lines apart |
| `TERM=dumb`, or a locale that is not UTF-8 | the ASCII table of §12.4 |
| non-TTY | no colour, no wrapping, no folding (all frames listed), no truncation |
| TTY at 80 or 120 columns | as in the casts; `file:line` is never cut |

### 12.10 Pending owner choices added to #651

Choices 1–3 keep their numbers (§1.5). The capture and the JSON do not depend on any answer.

| Choice | Recommended | Others (with captures) | Depends on it |
|---|---|---|---|
| **4. marks and colours** | 4A: `│` grey / `┃` orange / `▌` red (`casts/flask-proposal-80-*`) | 4B: one mark `┃`, colour only (`casts/flask-option-one-glyph-80-*`); 4C: a coloured tag `out`/`err`/`ERR` (`casts/flask-option-tag-80-*`) | §12.3, §12.4, `Glyphs`, goldens, dx page |
| **5. stdout shown by default** | 5A: yes | 5B: warnings, errors and stderr only, with stdout under `-v`, and one `N output lines hidden (-v shows them)` line where lines were hidden, so a `┗▶` never points at nothing (`casts/flask-option-quiet-stdout-80-*`) | the renderer's filter (never the capture), dx page |

The dx page shows the recommended answers, marked as pending #651.

### 12.11 Slices: what the planner re-files

| Slice | Content | Paths | Blocked by |
|---|---|---|---|
| **S2.0** (new) | The `OUT` frame codec, `requires_zero_id`, dev gating, refusal on `http.chan` and in production, the `codes.rs` channel table; the view `Writer` made non-blocking (`try_write_frame`, one parked partial frame, WINDOW at the next frame boundary), and the FIFO ring for `OUT`, NOTE and the end frames (`RespEnd`/`RespEndCost`/`RespAbort`, `Cost`, `Done`) with its reserved share; a parked frame always finished before a direct frame; the scheduler's single ordered non-blocking event queue to init and init's non-blocking sink, with the §12.2 item 7 bounds (app lines from `OUT` or a pipe are dropped first; rows only as the last resort), plus `app.output.dropped` and `log.dropped`. Red first, against the real binary: **stdout stops reading** (a pipe that nobody reads, like a paused pager) while the app floods a **raw fd** (a C-level write to fd 2). The app's writes return, its requests still answer 200, memory stays bounded, and once the reader resumes, one drop notice appears. Then, over `UnixStream::pair()` with a peer that stops reading: an `OUT` flood never blocks the print loop or the request handler (both return); once the peer reads again, it receives a byte stream that decodes cleanly (no interleaved frame), that request's `OUT` lines and NOTE before its `RespEndCost`, `Cost` and `Done` in that order, the queued WINDOW within one frame, and one drop notice. A second case parks an `OUT` frame and then writes a `RespBody` once the socket has room: the frames arrive whole and in order. A third case appends a request's last end frame while the scheduler sends nothing: its `Done` arrives with no further scheduler traffic. Also: a forged `OUT` in production is refused | `crates/blastit-frame/src/frame/{codes,message}.rs`, `crates/blastit-frame/tests/out.rs`, `crates/blastit-view/src/{wire,flow}.rs`, `crates/blastit-view/tests/out_ring.rs`, `crates/blastit-scheduler/src/scheduler/{mod,run,view_reply}.rs`, `crates/blastit-scheduler/tests/out.rs`, `crates/blastit/src/roles.rs`, `crates/blastit/src/stage1/boot.rs`, `crates/blastit/src/{logs/**,supervise/**}`, `crates/blastit/tests/e2e_dev_log_stall.rs` | S1 |
| **S2** (#660, reworked) | The log stream renderer: `Lane`/`Join`/`Tree`, classification, the dev `RowSpec`, block collapse, the ASCII table, the §12.8 JSON fields, `check --json` `errors`, the repeated-crash E2E | `crates/blastit-term/src/{lane,tree}.rs`, `crates/blastit-events/src/{app.rs,json/**}`, `crates/blastit/src/{logs/**,dev_errors/**,check/**}`, `crates/blastit/tests/e2e_dev_log_stream.rs`, `crates/blastit/tests/e2e_dev_errors_crash.rs`, `docs/design/cli-ux.md` (glyph table), `docs/reference/log-events.md` | S2.0, #610 S3 |
| **S3 / S4** (extended) | The §12.2 output capture and the §12.5 dedup per runtime. Red-first E2E: one lane line per `print`/`console.log`/`error_log`, before its request row when written during the request; a line from a PHP shutdown function shown after the row; the Python handler created before and after the fork; Blastit's own Node lines as event rows | as in §8, plus `crates/blastit-view-python/src/zygote.rs`, `crates/blastit-view-node/bootstrap/{errors,view}.mjs`, `crates/blastit-php-sapi/c/blastit_php_sapi.c` | S2.0, and S3.0 / S4.0 |
| **S5** (#665) | Adds #651 choices 4 and 5 | as in §8 | #651 |

**Follow-ups** (triage): Express 4 and 5 crash on every request under the Node view
(`removeListener` of undefined on `IncomingMessage`, `casts/express-today.cast`).

**Proposed `TESTING_PLAN.md` additions** (human gate #657, §4 "Local Development"):
- **The app's output between request lines:** Everything the app prints or logs while developing appears between the request lines, in the order it reached Blastit. Output the app wrote through its own printing or logging while a request was being answered appears before that request's line. Output that bypasses the app's logging (native code, subprocesses, loggers writing straight to the output) may appear a moment later, and is never reordered.
- **Information is not alarming:** Lines a logging library marks as informational are shown quietly, even when the library writes them to standard error. Only warnings and errors stand out.
- **A logged error appears once:** When the app logs an error and the request fails with it, the error is shown once, with the file and line in the developer's own code.
- **Readable without colour:** With colour off, each kind of output is still told apart by its mark on the left. On a plain terminal the marks are plain characters.
- **The app is never held up by its output:** However much the app prints, and even when the terminal is paused or cannot keep up, the app's writes return and its requests are still answered. Blastit drops the oldest lines and says how many.

### 12.12 Security additions

- **Lane text is untrusted.** It is escaped by `Text` after SGR stripping.
- **JSON pretty-printing is bounded:** at most 4 levels deep, 2 KiB of output, keys and values escaped.
- **Lane trees are parsed only from single-line structured payloads**, with bounded frames and size. A parse failure falls back to plain lines.
- **loguru's default `diagnose=True` prints variable values inside tracebacks.** They can be secrets or personal data, and in production they land in the log. The dx page tells developers to set `diagnose=False` outside dev. Blastit does not change the app's logger configuration.

### 12.13 Legibility test, review resolution

**Legibility, after the fix pass.** The verdicts are `review-ux`'s round 2, re-checked on
the v4 renders (`6d9bc10b`) at 80 and 120 columns, dark and light. Columns: (1) request
path and view, (2) where in your code, (3) core error. "Data gap" means the binary sends
no such data today; the S3/S4 adapters close it, as the simulated casts show.

| Framework | (1) | (2) | (3) | Note |
|---|---|---|---|---|
| raw WSGI | ✓ | ✓ | ✓ | |
| Flask | ✓ | ✓ | ✓ | the logged header is one red line; a repeated block stays `▌` |
| Django, DEBUG off, today | ✓ | ✗ | ✗ | data gap: nothing is printed today |
| Django, DEBUG off, simulated adapter | ✓ | ✓ | ✓ | in-request lines ahead of their row; `wraps sqlite3.OperationalError` |
| Django with `django.request` | ✓ | ✓ | ✓ | |
| structlog (its own printer) | ✓ | ~ | ✓ | **no tree**: structlog's printer has no hook and the app handles the error, so no NOTE exists. Its traceback stays plain lines with absolute paths, and over a pipe it arrived after its row. Through the stdlib integration it goes through `logging` and gets the tree |
| loguru | ✓ | ✓ | ✓ | its verbose format wraps to 2 lines at 80 columns |
| uvicorn (FastAPI, standalone) | n/a | n/a | n/a | classification only: `INFO` is grey; FastAPI cannot run as a WSGI view |
| raw Node `throw`, today | ✓ | ✗ | ✗ | data gap: the view sends only the class name |
| raw Node `throw`, simulated adapter | ✓ | ✓ | ✓ | each path's first failure carries its full tree |
| pino / winston | ✓ | ✓ | ✓ | a lane tree with no tree glyph; pino writes past the adapter, so its lines can follow their row |
| SvelteKit | ✓ | ✓ | ✓ | the `·` note row wraps at words (request rows never wrap); Vite's four `404 GET /ok` probes collapse to one `(4×)` line |
| plain PHP | ✓ | ✓ | ✓ | `error_log` lines are orange (no level) |
| Monolog | ✓ | ✓ | ✓ | a lane tree; its core error can follow its row (written straight to `php://stderr`) |
| Express 4 / 5 | ✓ | ✗ | ✓ | `at (none in your code, inside node:internal/http/incoming)`: the crash is a Blastit bug (follow-up) |
| 5B (`flask-option-quiet-stdout`) | ✓ | ✓ | ✓ | `2 output lines hidden (-v shows them)` stands where lines were hidden |

The remaining ✗ and ~ marks are data gaps, a logger with no hook, or the separate Express
bug. No rendering defect is left open.

**review-arch** (FAIL, 2 blockers and 11 majors), with the conductor's rulings:
- **[BLOCKER] "never stalls" was false.** The app could block on the view's writer. **Fixed** in round 2, after the re-check showed that a ring drained through today's blocking `Writer` could still stall WINDOW: `view.chan` becomes non-blocking, with a control queue drained first, frame-atomic writes, and one FIFO ring for `OUT` and NOTE that the app's thread never writes to the socket. The scheduler gets one ordered non-blocking event queue in which only `OUT` is droppable (§12.2, items 1–5). This follows the conductor's ruling 1. The control queue was replaced in round 3 (below).
- **[MAJOR, round 2] Two paths into init broke arrival order.** **Fixed:** one ordered queue for every scheduler event (§12.2, item 5).
- **[BLOCKER] The chronology premise** (a row at `DONE`) was wrong. **Fixed:** the guarantee is restated as arrival order at the one writer: a row comes when its response ends, and output after it shows after it (§12.2). The story is rewritten. This follows ruling 2.
- **[MAJOR] `settle()` was a time-window reorder.** **Deleted.** All casts were re-rendered in arrival order, and the wrong-looking structlog case is shown. This follows ruling 3.
- **[MAJOR] `OUT` spec, JSON collision, Python fork, Node self-capture and async attribution, PHP's silent drop, dedup pairing, the wrapper rule, the pipe-traceback parser, bounds, slice paths:** **fixed** in §12.2–§12.6, §12.8, §12.11, §12.12.
- **[MINOR]** `blastit-term` does not exist yet, the channel table, the lab roots, the `write_line` hazard, the connector's meaning: **fixed**.

**review-ux** (FAIL, 2 blockers and 16 majors):
- **B1** (legibility evidence): fixed by the table above.
- **B2** (the story contradicted the design): fixed (§12.11).
- **M1** (the Draft note): kept, because the strategist's #616 ruling requires it to say the outputs are drawn by a stand-in. Removed at publish time (S5).
- **M2, M3, M4** (dx page): fixed.
- **M5 to M16:** fixed:
  - the ASCII table;
  - `noted` is a boolean;
  - no join pointer;
  - the dropped-lines event;
  - the ordered-writer requirement;
  - the no-app-frame rule;
  - no tree glyph in the lane;
  - the block collapse, word wrapping and a short crash row;
  - Blastit's own lines become rows;
  - the clock rule;
  - `settle` deleted;
  - captures for 4B, 4C and 5B.
- **Minors:** fixed. The §1.2 supersession marker, #617 for `--color`, both prototype SHAs, the S2 paths (the glyph table, `log-events.md`), the Express follow-up, the loguru row, the connector spacing, and the idle-block sentence.

**review-ux round 2** (FAIL, 7 majors, all in the stand-in or the table). Fixed in the v4 stand-in (`6d9bc10b`):
- a tree is never attached by position: structlog now has none, and its row is marked `~`;
- a collapsed block keeps its strongest class;
- the django simulation delivers in-request lines ahead of their row, as `OUT` frames would;
- the wrapper rule is drawn as `wraps …`;
- repeats are counted per path (§12.4);
- event rows wrap at words, and identical single lines collapse (§12.3, §12.7);
- 5B shows a hidden-lines line (§12.10).

**review-arch round 2** (FAIL, 1 blocker and 1 major on the write path): fixed in §12.2, items 1–5. These are the two round-2 entries in the review-arch list above.

**review-ux round 3** (2 majors):
- **A** (a collapsed repeat hid the error): fixed. The collapsed line keeps the block's strongest line (§12.3).
- **B** (structlog's traceback took two classes): fixed. One write call is one record with one class (§12.3).
- **Declined:** folding library frames inside a plain-text traceback in the lane. It needs a text grammar for untrusted multi-line output, which round 1 rejected (arch-11). The lines stay as the app wrote them.

**review-arch round 3:**
- **[BLOCKER]** The request thread flushed the ring before `RESP_END`, so a response waited on log volume. **Fixed:** the end frames are ring entries, so the request thread only appends. The I/O thread drains in FIFO order (§12.2, items 1, 3, 4).
- **[MAJOR]** Frame atomicity contradicted "WINDOW never waits". **Fixed:** WINDOW waits behind at most one parked frame of about 2 KiB, and the S2.0 test asserts exactly that.
- **[MINOR]** Never-dropped entries had no bound. **Fixed:** a reserved share for the end frames, a rate-bounded NOTE, and the `noted: false` degradation.

**review-arch round 4:**
- **[BLOCKER]** A direct frame could land inside a parked frame. **Fixed:** a parked frame is always finished first, under the socket's one `Mutex`, and direct frames never park (§12.2, item 2).
- **[MAJOR]** The frame names were wrong. **Fixed:** the ring carries `RespEnd`/`RespEndCost`/`RespAbort`, then `Cost`, then `Done`, in production order.
- **[MINOR]** "No thread waits" was too strong. **Fixed:** item 4 states that the end frames follow the earlier lines in protocol order on one socket. There is no added wait, window or timer.
- **Confirmed by the reviewer:** a body frame cannot arrive after its end or after `Done`.

**review-arch round 5** ([MAJOR] the I/O thread's wake-up was unspecified): **fixed.** It `poll`s on `POLLIN`, on `POLLOUT` armed only while there is work, and on an `eventfd` signalled by each append to an empty ring. An S2.0 red case covers it (§12.2, item 3).

**Strategist, acceptance pass 1** (#667 comment):
- **[MAJOR]** The last hop could still block the app, and rows had no real bound. **Fixed:**
  - init always drains every pipe, and its sink writes with non-blocking writes to its own file description (§12.2, item 6);
  - honest bounds apply in the scheduler and in init: app lines at 1 MiB, rows at 4 MiB, the oldest dropped with a count (item 7);
  - the false "bounded by work in flight" claim is gone, and the stall test and the `logs/**`, `supervise/**` paths are in S2.0;
  - the claims in the TESTING_PLAN story, the dx page and #651 now say what is true.
- **[MINOR]** Row wrapping disagreed. **Fixed:** request rows never wrap (cli-ux R7), and only `·` note rows wrap at words (§12.7, ADR-0022 Decision 8).
