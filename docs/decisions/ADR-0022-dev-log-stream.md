# ADR-0022: The Dev Log Stream: the App's Output Is Captured by the Adapters, Shipped Without Ever Blocking the App, and Drawn in Arrival Order in a Classified Lane Between Request Rows

- **Status:** Proposed
- **Date:** 2026-12-07
- **Node:** #667. It extends ADR-0021 (the `error` event and NOTE, both unchanged) and ADR-0020 (`blastit-term`). It supersedes, in the human dev log only, the dev-errors §1.2/§5.1 layout, and cli-ux's 23-column event-name layout for request rows.
- **Owner:** architect
- **Design:** `docs/design/dev-errors.md` §12, `docs/design/dx-dev-errors.md`. **Prototype:** branch `667-log-stream-proto` @ `6d9bc10b` (first cut `041c9a94`): real-binary captures of 13 framework setups, stand-in renderings in arrival order (80/120 columns, dark, light, ASCII), two labelled simulated-adapter variants, the owner-option variants, and the Python chain lab.

## Context

The owner widened #616 from errors to **all** of the app's output in dev. He asked for:
- the request rows kept;
- the app's stdout, stderr and exceptions between them, under grey, orange and red bars;
- chronology made clear;
- no line attributed to a request;
- no double output between a logged traceback and Blastit's error entry.

His standing rule: Blastit never takes the app offline, and never pauses, holds, delays or reorders it in dev.

The captures showed:
- one Flask session is about 140 rows today, 96 of them `WARN app.output`;
- uvicorn, Python `logging` and loguru write `INFO` to stderr;
- apps write colour codes into pipes;
- a pino error line is split by the 2048-byte cap;
- output written through a pipe can arrive after its request's row;
- Django with DEBUG off prints nothing;
- a raw Node `throw` prints only its class;
- Express 4 and 5 crash under the Node view (a separate bug).

## Decision

1. **Capture at the language level, in dev, onto `view.chan`.**
   - The adapters capture the app's output where the language produces it:
     - Python, in the forked child: `sys.stdout`/`sys.stderr`, plus `logging.StreamHandler.emit` patched at class level;
     - Node: `console.*` and `process.stdout/stderr.write`. Blastit's own lines use the saved original `write`;
     - PHP: the shim's `log_message`, with a view-scoped sink for lines outside a request.
   - Each line becomes a dev-only **`OUT` frame (`0x16`, id always 0)**: `stream`, `log_level`, `logger`, `text`, and `note_seq`.
   - Raw fd writes stay on the pipes, which init always drains (Decision 2).
   - Production is unchanged.
2. **The app is never blocked by its output.**
   - **One FIFO ring per view process** (256 KiB) carries `OUT`, NOTE and each request's end frames (`RespEnd`/`RespEndCost`/`RespAbort`, `Cost`, `Done`), in production order.
     - Threads only append to it.
     - End frames have a reserved share, and NOTE is rate-bounded; neither is ever dropped.
     - When the ring is full, the oldest `OUT` lines are dropped, with one `… N lines dropped` line.
   - `view.chan` becomes `O_NONBLOCK`. The socket and its parked partial frame sit behind one `Mutex`.
     - The view's existing I/O thread drains the ring in FIFO order with `try_write_frame`, parking at most one frame of about 2 KiB.
     - A direct frame (`RespHead`/`RespBody`, WINDOW) always finishes a parked frame first, with no timeout, and never parks itself, so frames never interleave.
     - WINDOW jumps the FIFO at the next frame boundary.
     - The I/O thread `poll`s on `POLLIN`, on `POLLOUT` (armed only while there is work) and on an `eventfd` signalled by each append to an empty ring, so an end frame never waits for scheduler traffic.
   - So a request's output and NOTE precede its end frames, in protocol order on one socket. The row is emitted when `RespEndCost`, `Cost` and `Done` arrive, as today. There is no added wait, window or timer, and `print()` and logger calls never wait.
   - The scheduler routes every event through **one ordered non-blocking queue** to init.
   - **Init always drains every pipe** and only appends to a bounded sink queue. The sink writes the terminal or the JSON stdout with non-blocking writes on its own file description (`/proc/self/fd/1` with `O_NONBLOCK`, or `MSG_DONTWAIT` on a socket). So a paused pager or an XOFF never fills the raw pipes, and never blocks the app's direct writes.
   - **Bounds**, in the scheduler and in init:
     - app output lines: 1 MiB, the oldest dropped with one `app.output.dropped`;
     - rows, errors and lifecycle events: 4 MiB, the oldest dropped with one `log.dropped`. This happens only after app lines are gone, and after a stall of about 15,000 rows. It is a dev-only memory safety rule: it drops only lines Blastit has not yet written, it never drops, delays or refuses a request, and it never touches the app.
   - These dropping sinks are dev only; production keeps its blocking writes and logs everything.
   - There is no backpressure from logs onto the app, no rate limit on `OUT`, and no timer.
3. **Order is arrival order at the one writer.**
   - A request's row is written when its response ends.
   - Output the adapter captured while the request was running travels ahead of the response's end on the same channel, so it shows above the row.
   - Output written after the response ends (`close()`, shutdown functions, `'finish'`) shows after the row.
   - Output from another view, or through a raw pipe, shows as it arrived, even when that looks out of order.
   - Nothing is attributed, guessed, reordered, held or timed.
4. **Classification, first match wins:**
   1. a line paired with an accepted NOTE: red;
   2. the adapter's level;
   3. a recognised line format anchored at the start (Python, uvicorn, Flask, loguru, structlog, Monolog, PHP diagnostics, JSON with `level`);
   4. a framework access-log line: grey;
   5. otherwise stdout grey, stderr orange.

   Also:
   - The app's SGR codes are stripped, and other controls are escaped.
   - Parts are joined (capped at `MAX_LINE_BYTES`).
   - Blastit's own lines are event rows.
   - Identical lane blocks collapse.
5. **Annotations.**
   - Each lane line has a class mark: `│` grey, `┃` orange, `▌` red; ASCII `|` `!` `#`.
   - A lane block joins the next row with `┗▶`, which means "arrived before this row" and nothing more.
   - A request's own error (joined exactly by `error_id`) hangs under its row as a `╰─` tree: the core error, `at … ← your code` (or `at (none in your code, inside …)`), the cause, and the folded frames.
   - A logged error with no NOTE sits in the lane with no tree glyph. Only single-line structured payloads are parsed into it, with bounds; multi-line text tracebacks on a pipe stay plain lines.
6. **Dedup.**
   - A logged exception emits the NOTE and its message line, paired by `note_seq` within one view.
   - The scheduler marks the line `noted` only if it accepted the NOTE. Otherwise the full text is kept.
   - The report-once marker is keyed by exception identity per process.
7. **Python chains and groups** follow the design §12.6 table, proven on real objects. A "wrapper" requires the **same message** and a **database-driver** cause; anything else keeps its `caused by` line. Node and PHP use the same table.
8. **`blastit-term` gains** `Lane`, `Join` and `Tree { attached }`, all generic. The `Glyphs` table has ASCII fallbacks, and request rows use a dev `RowSpec`. Lane and tree lines wrap with their mark or indent. Request rows never wrap (cli-ux R7); only a `·` note row wraps at word boundaries.
9. **JSON, dev only:** `app.output` gains `log_level`, `logger`, `source` and `noted` (a boolean), and there is a new `app.output.dropped`. Production JSON is unchanged.
10. **Owner choices, added to #651:**
    - **4.** Marks and colours. Recommended: three marks, three colours. Captures exist for one mark and for a tag.
    - **5.** Stdout shown by default. Recommended: yes. A capture exists for the quiet variant.

## Consequences

- New:
  - one dev-only frame (`OUT`) and its channel-table entry;
  - a non-blocking `view.chan` writer, and a FIFO ring in the view crate;
  - one ordered non-blocking event queue in the scheduler, and a non-blocking, bounded sink in init that always drains the pipes;
  - output capture in the three view adapters;
  - `Lane`/`Join`/`Tree` in `blastit-term`;
  - the classifier;
  - four dev JSON fields and one event.
- The planner re-files:
  - S2.0 (new): the `OUT` frame and the queue;
  - #660 (S2) becomes the log-stream renderer;
  - S3/S4 gain the capture and the dedup;
  - #665 (S5) adds choices 4 and 5.
- In dev, `print()` is line-buffered, and lines from PHP shutdown functions are no longer silently dropped.
- A follow-up: Express crashes under the Node view.

## Rejected alternatives

- **Attributing lines to requests** (time, pid, route, text): the owner ruled it out.
- **A reorder or "settle" window:** a timer, which the owner ruled out. The prototype's simulation of one was deleted.
- **Backpressure from the log path onto the app:** the owner ruled it out, so overflow drops lines and says so.
- **Colour-only marks:** unreadable with `NO_COLOR` (offered as option 4B).
- **Shipping all output as NOTEs:** NOTE is rate-limited against forged floods, and logs must never be dropped by rate.
- **Parsing multi-line text tracebacks from pipes:** an unbounded, untrusted text grammar.

## Review Resolution

See `dev-errors.md` §12.13.
