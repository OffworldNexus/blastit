# #616 prototypes: the dev error layers on the real binary (throwaway, not merged)

`errview.py` is a stand-in for init's renderer. It reads the real binary's event stream
(`BLASTIT_LOG_FORMAT=json blastit dev`) and prints what the design's `error` event, the
sticky error panel and a `--ui` dashboard would show. `live.sh RUNTIME MODE OUTDIR` runs
it in `tmux` at 110×32, with scripted requests, and captures the pane.

The binary is the #614 debug build (`614-errors-matrix` @ `2f3dfa12`), which already
contains idea (b)'s dev error page. The apps are #614's `a/*/tpl` apps (Flask, PHP,
raw Node).

| File | What |
|---|---|
| `captures/<rt>-log-end.txt` | layer 1: grouped log, at the end of the run |
| `captures/<rt>-panel-{mid,end}.txt` | layer 2, option B: sticky panel during the errors, then after a good request |
| `captures/<rt>-ui-{mid,end}.txt` | layer 2, option C: full-screen dashboard |
| `captures/*.ansi` | the same panes, with colour (`cat` them in a terminal) |
| `shots/a-*.png` | layer 3, idea (a): an SSR error relayed to Vite's overlay (SvelteKit, React Router; from #614) |
| `shots/b-*.png` | layer 3, idea (b): Blastit's dev page (`b-bin-*`) and today's page (`b-bin-before-*`) (from #614) |

## What the prototype proved

1. **One grouped event per incident is readable.** The class, the message and `./app.py:23` are on one screen, library frames fold to `… 4 library frames`, and a repeat becomes one line: `· same as 14:15:11.874 (2×)`. A crash loop shows its count: `view stopped by SIGSEGV … (3×)`.
2. **Rebuilding a trace from stderr text is unreliable, so the design does not do it.** In the captures:
   - an unrelated line (`blastit dev: request 6: …`) split a Python traceback in two;
   - a PHP warning was attached to the next `500` (`GET /sync-throw`);
   - a Python trace from `/gen-mid` was attached to `GET /segv`.

   The stderr pipe and the request channel are not ordered relative to each other, and an `app.output` line carries no request id. The design sends a structured, request-tagged frame on the request's own channel instead.
3. **Some errors print nothing useful at all.**
   - A raw Node `throw` prints only `Error`.
   - PHP `exit(1)` produces no line, and its exit is logged as `status=0`.

   No renderer can fix these; the view has to send the facts.
4. **The sticky panel needs no input handling and keeps scrollback.** It uses a scroll region over a 4-line panel, redrawn only when an event arrives. It turns to `✓ resolved` after the next good response on that route. Its cost: resize handling, and restoring the scroll region on exit.
5. **The dashboard (`--ui`) hides the log behind a fixed tail.** It loses scrollback and copy-paste, and to be useful it needs keyboard input (select an error, scroll a trace).
