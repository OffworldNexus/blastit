# ADR-0021: Errors Travel as a Request-Tagged `NOTE` Frame and Become One `error` Event, Owned by the Scheduler; the Dev Layers Exist Only in the Dev Composition

- **Status:** Accepted (strategist, 2026-12-07). The terminal view, the browser layer and framework pages stay pending owner decision #651 (design §1.5). **Amended 2026-12-07** by the owner's ruling (see Amendment): no dev pause, hold or timer acts on the app.
- **Date:** 2026-12-07
- **Node:** #616. The evidence is #614 (branch `614-errors-matrix` @ `2f3dfa12`). This builds on ADR-0020 (`blastit-term`, `Row`/`Trace`) and **supersedes in part ADR-0020 decision 8 and `cli-ux.md` §5.10, R15, the §1.2 exception example and the S3 row**, on six points:
  1. the event name: `error`, with `kind: exception`;
  2. the repeat wording: `(N×)`;
  3. the frame order: app frames first;
  4. the size rule: lossless `error.part` instead of dropping middle frames, which redefines `frames_omitted`;
  5. `component` and provenance: the emitting process, with the view's text under `app`;
  6. `request`-row folding.

  ADR-0020's Status and `cli-ux.md` §5.10/R15 carry the pointer.
- **Owner:** architect
- **Design:** `docs/design/dev-errors.md`, `docs/design/dx-dev-errors.md`.
- **Prototypes:**
  - branch `616-dev-errors-proto` @ `ec8c8011`: the real binary's event stream, rendered by a stand-in for the log, the panel and the dashboard;
  - branch `614-errors-matrix`: the dev page and the overlay relay.

## Context

#614 ran every error class on every runtime against the real binary. Its findings:

- **The facts mostly exist, but the pipeline scatters or drops them.** A trace arrives as 10–20 `app.output` rows, not linked to its request.
- **Some failures print nothing useful:**
  - a raw Node `throw` gives `stream 2 failed: Error`;
  - Django with DEBUG off prints nothing;
  - PHP filters out deprecations;
  - PHP `exit(1)` is logged as `status=0`;
  - a first-boot Node error is "not copied".
- **The same bug ends differently per runtime:** a broken save keeps the old app on Python and kills it on Node and PHP.
- **A crash respawns the view on every request.**
- **A response that failed after its head was sent is logged as `200`.**

#614's dev-page prototype correlated by pid and time window, needed a 100 ms hold, and could show only what the view printed. #616's stand-in, which grouped stderr text, attached a PHP warning and a Python trace to the wrong requests in one short run.

## Decision

1. **One capture path: `Frame::Note` (`0x15`), on `view.chan` only.**
   - It carries an `ErrorNote`: kind, severity, class, message, frames, cause (≤ 3 deep), `frames_omitted`.
   - **Provenance.** A NOTE may carry only the kinds `exception`, `warning` and `compile` on `view.chan`, and `boot` on the probe socket only. The rest are Blastit facts that `ErrorNote` cannot express: `crash`, `timeout`, `reload`, `refusal`, `exit`, `serving`, `after_head` and `dropped`. A NOTE carrying any other kind is rejected and counted. Its `class` must match an identifier charset.
   - It is tagged with the request id, or `0`, and sent before that request's `DONE` on the same channel.
   - The record is binary and bounded: at most `min(16 KiB, BLASTIT_FRAME_MAX)`, 64 frames, with caps on every string.
   - One codec in `blastit-frame` owns the caps and the `origin` rule. It never panics, and it ships with a corpus replay.
   - `Done` gains an optional exit status.
   - A boot failure travels on a new socketpair of the load probe, whose verdict comes from its exit code.
2. **One event: `error`** (`blastit-events::ErrorEvent`). `component` is the emitting Blastit process. Every view-supplied field (class, message, cause, frames, `frames_omitted`) sits under `app`, with `source: view`, and is rendered in the app's `Class: message` form. `frames_omitted` counts only the frames the view could not send.
   - `kind`: `exception | warning | crash | timeout | boot | reload | compile | refusal`.
   - It also carries the request (status as sent, `after_head`), `serving` (`yes | old_version | restarting | no`, with one table of human words), a `hint` from Blastit's table, `repeat`, `exit` and `dropped`.
   - The `request` event of a failed request carries `error_id`.
   - Every string over its share is cut by the existing `truncated` rule. The remainder, and any frames that do not fit, go into `error.part` events, so production keeps everything within `MAX_EVENT_BYTES`.
3. **The scheduler is the single owner** of request and view errors.
   - It decodes NOTE, enforces 50 error reports/s per `ViewKey` (excess reports are dropped and counted; requests are never touched), and stamps `route`, `pid` and `request_id` from the channel. A foreign request id becomes off-request.
   - It emits **one** `error {kind: crash}` per crash, whether `Ctl::Exited` or the channel close comes first.
   - It reports; it never pauses, delays or holds a view or a request. A crash is reported, and the next request starts the view again, exactly as today.
   - Init reaps and reports `Ctl::Exited`. It emits only its own `boot`, `reload` and `refusal` events.
4. **Adapters are the only runtime-specific code.** There is one per view crate, and each runs in dev **and** production.
   - **Python.** A WSGI wrapper; a root `logging` handler that keeps `lastResort`; Django's `got_request_exception`; `warnings`; `threading.excepthook`; the boot traceback. A marker on the exception means each one is reported once.
   - **PHP.** A `zend_error_cb` wrap with the frames of the exception. A dev ini of `E_ALL`, `display_errors=0`, `log_errors=1`. The exit status. A boot compile check. S3 opens with a spike on 8.3–8.6 of `exit()` unwinding.
   - **Node.** In `bootstrap/errors.mjs`: the handler catch; hooks that send, then `process.exit(1)`; the boot NOTE; Vite's error logger; stacks mapped once. S4 opens with a spike on Vite 8.4's APIs.
5. **The layers.**
   - **(1) The log, always.** A `Row` + `Trace` on the stdout event stream: app frames first, library frames folded on a TTY, repeats as `· same as … (N×)` (ASCII `(Nx)`).
   - **(2) A terminal view** (owner choice 1 in #651). A sticky panel is recommended. It is drawn only when stdout is a TTY, reads no input, and redraws on events only.
   - **(3) The browser** (owner choice 2 in #651). The recommendation is both:
     - a Blastit dev page from the new `blastit-devpage` crate, decided by the scheduler **at the response head** from what it already has: its own `502`/`504`, a view crate's flagged fallback 5xx, or an app 5xx whose error was reported before its head (3A keeps an app page whose head declares more than 4 KiB). No hold, no buffer, no timer;
     - the Vite overlay relay, cleared by `full-reload` after a fixing reload.
   - Whether framework error pages are kept is owner choice 3.

   This ADR fixes the constraints on the layers, not which of them ship.

   **Pending owner choices (#651).** Decisions 5(2), 5(3), 6 and 7 and the Consequences hold for the recommended options 1B, 2c and 3A. Under the others:
   - **1A** drops `Panel`.
   - **1C** replaces it with a keyboard-driven `--ui` dashboard. That **reopens ADR-0020 / `cli-ux.md`'s non-goal "a TUI" and §5.1's "never reads the terminal"**, so it needs an ADR-0020 amendment first.
   - **2a** drops `blastit-devpage`, the head decision and the `Loopback` page proof, and keeps only the relay.
   - **2b** drops the relay.
   - **2d** drops both.
   - **3B** replaces every app 5xx whose error was reported before its head, framework pages included.

   The full per-option map, covering requirements, labs, stories, the dx page and S5's paths, is in `dev-errors.md` §1.5. The capture path, the event, provenance, scheduler ownership and the log layer are the same under every option.
6. **Dev-only parts are absent from production by construction.**
   - `DevPage::new` requires a `Loopback` proof, which only `Loopback::from_bind` returns, for a loopback address.
   - Only the `BootMode::Dev` root builds `SchedulerWiring { dev: Some(..) }`. That struct also keeps `run` at 6 arguments.
   - The page is served only for a loopback `Host` header, against DNS rebinding.
   - Production logs the full event and answers with the app's response or a plain status body.
7. **Text safety and crate boundaries.**
   - Terminal text goes through `blastit-term`'s `Text` (CWE-150), and `Panel` joins `blastit-term`.
   - `blastit-devpage` escapes HTML itself (no script, strict CSP, `no-store`, `nosniff`). It does not depend on `blastit-term`, so ADR-0020's rule that only `blastit` and `blastit-lsp` depend on it still holds.
   - The ASCII glyph table of `cli-ux.md` §5.3 gains `●`→`*`, `✓`→`ok`, `─`→`-` and `×`→`x`.

## Consequences

- New: one frame code, one event, and one probe socketpair; `notes.rs` and the head decision in the scheduler; `blastit::dev_errors`; `Panel`; the `blastit-devpage` crate.
- The views change in all three runtime crates.
- The JSON log gains `error` and `error.part`, plus `error_id` on `request`.
- The production log carries the full Node error message. `view.mjs` printed only the class name; this reverses it, consistently with `cli-ux.md` §5.10.
- Respawn and timeouts are unchanged in dev and production; every crash and timeout is reported once.
- Five slices, plus two spike tasks that block the rest of their slice:
  - S1 wire and scheduler;
  - S2 log and `check` (needs #610 S3);
  - S3 Python and PHP, after **S3.0**, the PHP 8.3–8.6 `exit()` spike;
  - S4 Node and Vite, after **S4.0**, the Vite 8.4 API spike (fallback: `ssrFixStacktrace`, at most once per error, if `ssrRewriteStacktrace` does not exist);
  - S5 the terminal view and browser (needs #651).
- #643–#650 stay separate fixes, and the follow-ups in design §8.2 go to the planner.

## Rejected alternatives

- **Grouping stderr text.** It misattributes, cannot recover what was never printed, and can be spoofed.
- **#614's stderr ring with a 100 ms hold as the page source.** It races, and it correlates by pid and time.
- **Init as the crash owner.** It would produce two events per crash.
- **A NOTE in dev only.** The production log would lose facts, and a dev/prod split is what hid the Node throw.
- **A dev crash pause with backoff, `503` holds, a held 5xx response state, a "still waiting" row.** Rejected by the owner (see Amendment).
- **A full-screen TUI by default, or a TUI library.** Either loses scrollback, needs input, and brings threads into a forking process.
- **Redacting secrets by variable name.** It misses what the app itself prints.

## Amendment (2026-12-07, owner ruling)

> "The error reporting through scheduler, yes. The auto unplug absolutely not."

**Rule:** in dev, Blastit never takes the app offline or withholds a request on its own. A crash is **reported**, and the next request starts the view again, exactly as today.

**Removed from decisions 2, 3 and 5–7 and the Consequences:**
- the dev crash pause and its backoff (1 s doubling to 30 s);
- `503` with `Retry-After` and "saving resumes it";
- the `paused` value of `serving`;
- the 10 s "still waiting" row;
- the scheduler's `Held` response state and the dev 5xx delay;
- the production crash-loop `warn` once per minute.

**Kept:**
- the structured NOTE through the scheduler;
- the uniform `error` event;
- one entry per failure, with the developer's own `file:line` first;
- repeats collapsed with a count (a display rule, no timer);
- after-head failures logged as failures;
- the production plain error;
- the `blastit check` listing;
- the forgery rules;
- the loopback-only dev surface.

**Changed:** the dev page (option 2b/2c) is decided at the response head (decision 5(3)), with no hold. The report-rate limit (50 NOTEs/s) stays, because it only drops error reports and never touches a request or the view.

## Review Resolution

See `dev-errors.md` §11.
