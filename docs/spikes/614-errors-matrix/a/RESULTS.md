# #614 "Exceptions in dev": error matrix, investigation results

Scope: reproduce and record only. No product code was changed; nothing in the worktree was edited, built or committed.
Binary: `/home/remy/offworld-nexus/blastit/.worktrees/614-errors-matrix/target/debug/blastit` (`blastit 0.2.1`).
Host: Linux, 8 cores, **load average 33–43 during the runs** (other builds on the box). Timings are noisy; one driver-side 11 s gap sat between two of my own curls with no blastit event in between.
Every case was run **twice**: `NO_COLOR=1` pretty, and `NO_COLOR=1 BLASTIT_LOG_FORMAT=json`, each on a fresh copy of the app, each with its own port (20000+), each stopped by PID/session only (`setsid` session, no name-based kills). No blastit or listener process from the runs is left alive (checked).

## Blockers (read first)

1. **Python and PHP runtime cases are NOT reproduced.** The worktree's `target/` has only `debug/` and `node-shim/`. The Python view needs `libblastit_py313-x86_64-gnu.so` and the PHP view needs `libblastit_php84-x86_64-gnu.so`; both are absent, and blastit refuses before any view starts:
   - Python: `blastit dev: CPython 3.13 is ready, but no libblastit_py313-x86_64-gnu.so shim was found (looked in …/target/debug, …/target/py-sapi); build one with make py-sapi, or point BLASTIT_PY_SHIM_DIR at a directory that holds it`
   - PHP: `blastit dev: route "app": entrypoint php "public/index.php": no shim libblastit_php84-x86_64-gnu.so was found for the NTS libphp /usr/lib/libphp8.4.so … install the PHP embed package … or set BLASTIT_LIBPHP=/path/to/libphp.so`
   Sibling worktrees have built shims (a `find` I ran listed them), but my later access to those directories was refused by the permission layer (`external_directory`). I did not work around that refusal, and the brief forbids cargo/make, so these rows stay open. Once a shim is reachable, the Python and PHP rows below can be run with the same harness.
2. **Denied SQL grant / postgres** not reproduced: the raw Node handler has no Postgres client, and no store is configured for it (the local `:5433` listener was not used).
3. **Watcher unavailable** (`dev.reload.unavailable`) not reproduced: provoking a fanotify `EPERM` needs a seccomp/capability setup I could not create harmlessly here.
4. **Memory blow-up / OOM** not reproduced safely: `grep RLIMIT_AS` finds no per-view memory limit in the dev path, so a bounded allocation would just succeed and prove nothing.

## Baseline (every Node run starts with this, so it is not repeated per row)

Pretty, verbatim (ANSI stripped; a `boot` line and a `runtime` line come first):
```
blastit dev · single-uid simulation · http://127.0.0.1:20000
Not a sandbox. Production `blastit` refuses to run like this.
http · scheduler · dbproxy · 1 route
view  app  GET, HEAD, POST  /.*
12:06:10.963 INFO  boot   stage0  seccomp=on  privilege=unprivileged-dev
12:06:10.963 INFO  runtime  node 26.14.0  binary /home/remy/.nvm/versions/node/v26.14.0/bin/node
```
Process tree: supervisor `/proc/self/exe --stage=1` (3 children: two stage-1 helpers and one node view `node … --mode=serve … --entry=…/handler.mjs`). The view pid is stable across OK requests.

## Verdict vocabulary (column e)

`G=` what the developer got in the terminal, for: **F** file · **L** line · **M** exception class+message · **S** full stack · **H** fix hint. `yes`/`partial`/`no`. `N ev` = how many terminal events (log lines) one incident produced. `serves after` = whether the next request is answered by a working app.

---

## Node (raw `handler.mjs`) — 31 cases, all run

Capture files: `node/captures/<class>-<case>.txt` (each holds the pretty log, the JSON log, the client status/headers/body and the process trees).

### Class 1: request-time

| Case | (a) terminal pretty | (b) terminal JSON | (c) client | (d) process tree | (e) verdict |
|---|---|---|---|---|---|
| sync throw `/sync-throw` [`c1-sync_throw.txt`] | `WARN app.output stderr blastit view: stream 2 failed: Error`<br>`WARN request GET /sync-throw → app 500 2.3ms` | `app.output … line:"blastit view: stream 2 failed: Error"`; request `status:500, outcome:"ok"` | `500`, no content-type, body `handler failed` | view pid unchanged; supervisor up | G: F **no** L **no** M **partial** (`Error`, no text) S **no** H **no** · **2 ev** · serves after **yes** |
| rejected promise (unhandled) `/reject` [`c1-rejected_promise.txt`] | `file:…handler.mjs:16` / source line / caret / `Error: rejected promise SECRET-XYZ-123` / 3 frames / `Node.js v26.14.0` (10 lines); `request GET /reject → app 502 view_died`; `process.exited status=1` | same content, one event per line (~10 events) | `502 text/plain` body `bad gateway` | view pid changed on next request (respawn) | G: F **yes** L **yes** M **yes** S **yes** H **no** · **~10 ev** · serves after **yes** |
| async throw swallowed by app `.then(noop)` `/async-throw` [`c1-async_swallowed.txt`] | nothing about the error; `request GET /async-throw → app 200` | same | `200` body `returned` | n/a | G: **no** (app swallowed it; expected) · **0 ev** · serves **yes** |
| handled, logged by app (`console.error`) `/logged` [`c1-handled_logged.txt`] | `WARN app.output Error: handled, logged by the app …` + 3 frames; `request GET /logged → app 500` | per line | `500` body `handled by app` | unchanged | G: F **partial** (frames only) L **partial** M **yes** S **yes** H **no** · **4 ev** · serves **yes** |
| uncaught in timer, off request path `/timer-throw` [`c1-timer_throw.txt`] | `request GET /timer-throw → app 200` (response already sent); then ~10 lines `file:…handler.mjs:32` / `Error: timer boom SECRET-XYZ-123 (off request path)` / frames; `process.exited app status=1` with **no request attached** | per line | `200 text/plain` body `scheduled` (the crash is invisible to this client) | view died between requests; respawned on the next request | G: F **yes** L **yes** M **yes** S **yes** H **no** · **~10 ev** · serves after **yes** |
| unhandled rejection in timer `/timer-reject` [`c1-timer_reject.txt`] | as timer-throw with `Error: background rejection SECRET-XYZ-123` | per line | `200` body `scheduled` | as above | as timer-throw |
| error after headers `/after-headers` [`c1-after_headers.txt`] | `request GET /after-headers → app 200 view_died 325.7ms`; trace (file:line, `throw new Error("after headers boom SECRET-XYZ-123")`, 3 frames) | per line | `200` headers sent, body `part1`, then cut (curl rc 18, truncated chunked) | respawn on next request | G: F **yes** L **yes** M **yes** S **yes** H **no** · **~10 ev** · serves after **yes**. **Logs 200 for a request that failed** |

Framework error page (Flask/Django-style): **n/a**: the raw Node handler has no framework page; the "handled error page" is `handler failed` (sync case) or `bad gateway` (crash case).

### Class 4: view process failures

| Case | (a) pretty | (b) JSON | (c) client | (d) process tree | (e) verdict |
|---|---|---|---|---|---|
| SIGSEGV `process.kill(pid,'SIGSEGV')` `/segv` [`c4-segv.txt`] | `request GET /segv → app 502 view_died`; `process.exited app pid=… signal=11` | 2 events, `signal:11` | `502` `bad gateway` | pid changes on the next request | G: F **no** L **no** M **no** S **no** H **no** · **2 ev** · serves after **yes** |
| restart loop, 4 × `/segv` [`c4-segv_loop.txt`] | 4 × `process.exited … signal=11` each followed by `GET /segv → 502 view_died` | same | `502` each; the `/ok` between each respawns the view | a new pid each time; supervisor stays up | G: **no** · **4 restarts, no backoff, no loop warning** · serves after **yes** |
| `process.abort()` `/abort` [`c4-abort.txt`] | `----- Native stack trace -----` (3 frames) + `----- JavaScript stack trace -----` (`handler (handler.mjs:53:15)` + 2 frames) (~15 lines); `request GET /abort → 502 view_died`; `process.exited signal=6` | per line | `502` | respawn on next request | G: F **partial** (JS frame only) L **partial** M **no** (no message) S **partial** H **no** · **~15 ev** · serves **yes** |
| `process.exit(1)` mid-request `/exit1` [`c4-exit1.txt`] | `request GET /exit1 → 502 view_died`; `process.exited status=1` | 2 events | `502` | respawn | G: **no** (nothing said about the exit) · **2 ev** · serves **yes** |
| `process.exit(0)` mid-request `/exit0` [`c4-exit0.txt`] | `INFO process.exited app status=0`, then `WARN request GET /exit0 → 502 view_died` | same | `502` | respawn | G: **no** · **2 ev** · serves **yes**. A clean exit is reported as a 5xx |
| hang `/hang`, client gives up at 45 s [`c4-hang.txt`] | nothing until the request ends | nothing | curl rc 28 at 45 s (driver limit, not blastit's) | supervisor `DNs`(D) at the snapshot, see below | G: **no** (no in-flight line) · **0 ev while stuck** · serves **yes** |
| hang, full 120 s window [`c4-hang_120.txt`] | `request GET /hang → app 504 timeout 120470.5ms` (only at the end) | `outcome:"timeout", duration_ms:120718` | `504` after **120 s** | supervisor pid `DNs` (uninterruptible) at the snapshot in both runs; **run 1 needed SIGKILL (exit 137)**, run 2 exited 0 on TERM | G: **no** · **1 ev** at the end · serves **yes** |
| spawn `/bin/true` via `execFileSync` `/spawn` [`c4-seccomp_spawn.txt`] | `request GET /spawn → app 200` | same | `200` body `spawned: 0` | unchanged | no SIGSYS: **fork/exec allowed** in dev even though boot says `seccomp=on` (not reproduced as a kill) |
| connect to `192.0.2.1:9` `/net` [`c4-seccomp_net.txt`] | **nothing about the denied egress** `request GET /net → app 200` | same | `200` body `refused: EPERM` (the app's own text) | unchanged | G: **no**. A denied outbound connect is **silent in the terminal** (`sql.denied` exists for SQL; there is no egress equivalent) · serves **yes** |

### Class 2: boot / import

First boot (the process must refuse to start):

| Case | (a) pretty (entire terminal output) | (b) JSON | (c) client | (d) tree | (e) verdict |
|---|---|---|---|---|---|
| syntax error `export function (((` [`c2-syntax_first.txt`] | `ERROR app.output stderr Node entry "<path>/handler.mjs": the view stopped (exit code 1) before it reported READY while loading the entry; its own error is not copied here, so run \`node <entry file>\` from the project to see what it prints` | the same one line, `level:"error"` | no port bound (curl rc 7) | none; `exit code=1` | G: F **partial** (path) L **no** M **no** S **no** H **partial** (`run node <entry>` by hand) · **1 ev** · serves **no** (refused at boot, as designed) |
| `import 'nope'` (missing module) [`c2-missing_first.txt`] | the same one-line refusal | same | no port | none | G: **no**. `Cannot find package 'nope'` is **never printed** · **1 ev** |
| top-level `throw` [`c2-toplevel_first.txt`] | the same one-line refusal | same | no port | none | G: **no**. The thrown message and stack are **never printed** · **1 ev** |
| `handler` is a number (bad export) [`c2-bad_export_first.txt`] | `ERROR app.output … "handler" is not a (req, res) function or an object with fetch` | same | no port | none | G: F **partial** M **yes** H **partial**: the **best** first-boot message in this matrix · **1 ev** |

Broken save while serving (the file is changed with `sed -i` under a running app, then fixed with `sed -i '1d'`):

| Case | (a) pretty | (b) JSON | (c) client | (d) tree | (e) verdict |
|---|---|---|---|---|---|
| syntax error [`c2-broken_syntax.txt`] | `process.retired app reason=reload` → `process.exited signal=9` (**old view killed before the new code was checked**) → `file:…handler.mjs:1` / `export function (((` / caret / `SyntaxError: Function statements require a function name` / ~9 frames / `Node.js v26.14.0` (~16 lines); `GET /ok → 502 view_died`. Fix save → `serving the handler export` → `GET /ok → 200` | same, one event per line | during the broken window `502 text/plain` (≈4 s); after the fix `200` | old pid retired; new pid after the fix | G: F **yes** L **yes** M **yes** S **yes** H **no** · **~16 ev** · serves after broken save **NO** · recovers on fix **yes** |
| `import 'nope'` [`c2-broken_missing.txt`] | same retire/kill; `Error [ERR_MODULE_NOT_FOUND]: Cannot find package 'nope' imported from …/handler.mjs` + frames (~17 lines); `GET /ok → 502` | same | `502` during the window; `200` after the fix | same | G: F **yes** L **partial** M **yes** S **yes** H **no** · **~17 ev** · serves after **NO** · recovers **yes** |
| top-level `throw` [`c2-broken_toplevel.txt`] | same retire; `Error: top-level boom SECRET-XYZ-123` + frames (~13 lines); `502`; fix → `200` | same | `502` then `200` | same | G: F **yes** L **yes** M **yes** S **yes** H **no** · **~13 ev** · serves after **NO** · recovers **yes** |

Note: the first-boot failure hides the error. The same error during a broken save is printed in full. Same runtime, same bug, two different outcomes.

### Class 5: reload / watcher

| Case | (a) pretty | (b) JSON | (c) client | (d) tree | (e) verdict |
|---|---|---|---|---|---|
| save during an in-flight request `/slow` (4 s), save at t=1 s [`c5-save_inflight.txt`] | `request GET /slow → app 200 4024.2ms` completes; then `process.retired reason=reload`, `process.exited signal=9`; new view serves `/ok` 200 | same | in-flight `200` complete (chunked), `/ok` `200` | old pid retired **after** the in-flight request finished (not dropped) | G: fine · serves **yes**. **A planned reload is logged as `process.exited … signal=9` at WARN** |
| `--no-reload`, broken save then fix [`c5-no_reload.txt`] | no event at all; `/ok` `200` throughout | same | `200` throughout | unchanged, the broken save is **ignored** and the fix is ignored | G: n/a (watch off, no `dev.reload.unavailable` line printed, as documented) · serves **yes** (old version, silently stale) |
| watcher unavailable (`fanotify` EPERM) | not reproduced (see blockers) | | | | |

### Class 6: manifest / infrastructure (Node)

| Case | (a) pretty | (b) JSON | (c) client | (d) tree | (e) verdict |
|---|---|---|---|---|---|
| Blastfile syntax error (unclosed block) [`cm-bf_bad_syntax.txt`] | `blastit dev: manifest ./Blastfile: 6:1: the block opened on line 5 is not closed before the end of the file` | not a JSON event (plain stderr line) | no port | none | G: F **yes** L **yes** M **yes** H **partial** · **1 line** · serves **no** |
| unknown directive `frobnicate on` [`cm-bf_unknown.txt`] | `blastit dev: manifest ./Blastfile: 5:1: \`frobnicate\` is not a keyword; the sections are \`app\`, \`entrypoint\`, …` | plain line | no port | none | G: F **yes** L **yes** M **yes** H **yes** · **1 line** |
| `entrypoint node "nope.mjs"` (missing file) [`cm-bf_missing_entry.txt`] | `ERROR app.output stderr entrypoint node "nope.mjs": entry …/nope.mjs: No such file or directory (os error 2)` | same, under `component:"init"` as `app.output` | no port | none | G: F **yes** M **partial** (OS error) H **no** · blamed on `app.output` (the app did not print it) |
| views and **no entrypoint**, Node project [`cm-bf_no_entry.txt`] | `blastit dev: BLASTIT_APP: the WSGI callable (\`module:attribute\`) is required` | plain line | no port | none | G: M **wrong runtime** (WSGI wording for a Node project) · H **wrong** · **surprise** |
| port already in use (busy listener started by us on `:20054`) [`cm-port_in_use.txt`] | `ERROR app.output stderr binding 127.0.0.1:20054: Address already in use (os error 98)`; exit 1 | same | our busy listener swallowed the curl (rc 28): harness artifact, **not a blastit result** | none | G: M **partial** (raw OS error, no `--port` hint) H **no** |
| TypeScript `handler.ts` with a type error [`cm-ts_type_error.txt`] | no diagnostic; `GET /ok → 200` | | `200` | | n/a: Node 26 strips types, **no type check**, so a type error runs |
| running without privileges | `boot … privilege=unprivileged-dev` and `Not a sandbox. Production blastit refuses to run like this.` | `"privilege":"unprivileged-dev"` | | | G: yes (explicit notice) |
| denied SQL grant | not reproduced (blockers) | | | | |
| redis / outgoing http refusal | Node egress EPERM is silent (see `/net` above); redis: n/a (no redis grant in this app) | | | | |

---

## Python (raw WSGI, Flask, Django) — NOT reproduced beyond the Blastfile level

Every view-level case (class 1 request-time, class 4 process failures, class 5 reload, class 2 first boot and broken save) is **not reproduced**: the CPython 3.13 shim is missing (blocker 1), and the boot refuses before any view starts.

| Case | Result | Evidence |
|---|---|---|
| raw WSGI / Flask / Django, all request-time (sync raise, logged, generator raise before first chunk, generator raise after headers `/gen-mid`, segv `ctypes.string_at(0)`, exit 1/0, hang, `/net`) | NOT REPRODUCED | shim refusal (blocker 1) |
| Django `DEBUG=True` / `DEBUG=False` technical 500, `handler500` | NOT REPRODUCED | Django not installed in the scratch venv; same shim blocker |
| Flask debug-off 500 | NOT REPRODUCED | same |
| syntax / import / top-level / Django missing setting, first boot and broken save | NOT REPRODUCED | same |
| `BLASTIT_APP` bad form, `entrypoint python "myshop.wsgi.application"` (dots) | NOT REPRODUCED | not reached; the shim check comes first |
| Blastfile syntax error [`python/captures/cm-bf_syntax.txt`] | `blastit dev: manifest ./Blastfile: 6:1: the block opened on line 5 is not closed before the end of the file` (same as Node) | |
| Blastfile unknown directive [`python/captures/cm-bf_unknown.txt`] | `blastit dev: manifest ./Blastfile: 3:1: \`frobnicate\` is not a keyword …` | |
| missing entrypoint module [`python/captures/cm-missing_entry.txt`] | **shim error first**: `CPython 3.13 is ready, but no libblastit_py313-x86_64-gnu.so shim was found …` (the missing-module check is never reached) | |
| port in use / privilege notices | not run for Python (blocked by the shim at the same point) | |

## PHP (embedded NTS libphp 8.4) — NOT reproduced beyond the Blastfile level

| Case | Result | Evidence |
|---|---|---|
| uncaught exception, fatal (undefined fn, memory limit), warning, notice, deprecation, `posix_kill(SIGSEGV)`, `exit(1)`, after-headers throw, hang, `fsockopen` | NOT REPRODUCED | shim refusal (blocker 1): `no shim libblastit_php84-x86_64-gnu.so was found for the NTS libphp /usr/lib/libphp8.4.so` |
| entry `public/index.php` missing | NOT REPRODUCED (refused on the shim first) [`php/captures/cm-missing_entry.txt`] | |
| Blastfile syntax error [`php/captures/cm-bf_syntax.txt`] | `blastit dev: manifest ./Blastfile: 6:1: …` (same) | |
| Blastfile unknown directive [`php/captures/cm-bf_unknown.txt`] | `blastit dev: manifest ./Blastfile: 3:1: \`frobnicate\` is not a keyword …` | |
| PHP shim message itself | clear: names the library, the host tuple, the package to install and `BLASTIT_LIBPHP` (good DX) | `php/captures/cm-missing_entry.txt` |

---

## Surprises (things that look like bugs)

1. **A sync throw in a Node handler loses the error.** The terminal shows `blastit view: stream 2 failed: Error`: no message, no file, no line, no stack, no hint. The same error from a rejected promise or a timer prints the full stack. Node sync-throw is the one place where the trace is discarded. (`node/captures/c1-sync_throw.txt`)
2. **A first-boot import/syntax/top-level error is hidden.** `the view stopped (exit code 1) … its own error is not copied here, so run node <entry file>` drops the real error. The same error during a *broken save* is printed in full. (`c2-missing_first.txt`, `c2-syntax_first.txt`, `c2-toplevel_first.txt` vs `c2-broken_*.txt`)
3. **A broken save takes a Node app down.** On `reload` the old view is SIGKILLed **before** the new file is checked; the next request is `502 view_died` until the fix save. The Python docs promise that `blastit dev` "keeps serving the last version that loaded" (`docs/frameworks/python/index.md`). For Node, `docs/frameworks/node/dev.md` says a file that fails to load answers `500` and the next request retries the load; this run gives `502 view_died` and a retired old view instead. (`c2-broken_syntax.txt`, `c2-broken_missing.txt`, `c2-broken_toplevel.txt`)
4. **A Node project with views and no entrypoint is refused with Python wording**: `BLASTIT_APP: the WSGI callable (module:attribute) is required`. (`cm-bf_no_entry.txt`)
5. **A denied outbound connection is silent.** `connect` to an ungranted address returns `EPERM` to the app, and the terminal logs nothing. (`c4-seccomp_net.txt`)
6. **A hang gives no sign while it lasts.** The request line appears only at `504 timeout 120470ms`. The 120 s window is the probe timeout, not the 30 s `BLASTIT_REQUEST_TIMEOUT` the settings table gives. In the process snapshot taken right after the 504, the supervisor was in `D` (uninterruptible sleep) in both runs, and in run 1 the stop needed SIGKILL (exit 137). I did not sample the supervisor during the hang, so I cannot say whether it was stuck for the whole window. Unexplained. (`c4-hang_120.txt`)
7. **No crash-loop backoff and no loop warning.** Four `/segv` in a row = four respawns, each on the next request, each logged only as `process.exited … signal=11`. (`c4-segv_loop.txt`)
8. **A planned reload looks like a crash.** The old view is retired with `process.retired reason=reload`, then logged as `WARN process.exited … signal=9`. (`c5-save_inflight.txt`, `c2-broken_*.txt`)
9. **Request status lies after a mid-stream death**: `GET /after-headers → app 200 view_died`. JSON for the sync-throw 500 says `outcome:"ok"`, `status:500`. (`c1-after_headers.txt`, `c1-sync_throw.txt`)
10. **Stack traces are scattered.** Each line of a Node trace is its own `app.output` event, in pretty and in JSON, so one crash is 10–17 events. Nothing groups them. (`c1-rejected_promise.txt`, `c2-broken_syntax.txt`)
11. **Blastit's own errors are tagged as app output.** `binding 127.0.0.1:20054: Address already in use (os error 98)` and the missing-entry error both appear as `app.output`, so they look like the app's fault. (`cm-port_in_use.txt`, `cm-bf_missing_entry.txt`)
12. **Port-in-use gives a raw OS error** with no `--port` or `PORT` hint. (`cm-port_in_use.txt`)
13. **`seccomp=on` is printed, yet `fork`/`exec` worked** (`execFileSync('/bin/true')` succeeded), and egress fails with `EPERM`, not `SIGSYS`. Either exec is meant to be allowed in dev, or the wall is not applied: worth checking against `BLASTIT_SECCOMP` in the settings reference. (`c4-seccomp_spawn.txt`)
14. **Timestamps are UTC with no marker**, in pretty and JSON alike (`12:06` when the shell's local clock says `13:06`). Consistent, but easy to misread.
15. **A `.ts` handler with a type error runs** (no type check on the Node 26 type-stripping path). Probably intended; the docs should say so. (`cm-ts_type_error.txt`)

---

## Reproduction

All commands from `/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-a`:

```bash
# one case (both formats; writes node/captures/<class>-<case>.txt)
bash node/run.sh c1_sync_throw

# the whole Node matrix, in groups (each group under ~10 min)
bash node/run.sh c1_sync_throw c1_rejected_promise c1_async_swallowed c1_handled_logged c1_timer_throw c1_timer_reject c1_after_headers
bash node/run.sh c4_segv c4_segv_loop c4_abort c4_exit1 c4_exit0 c4_seccomp_spawn c4_seccomp_net
bash node/run.sh c4_hang c4_hang_120            # the 120 s window: ~5 min
bash node/run.sh c2_syntax_first c2_missing_first c2_toplevel_first c2_bad_export_first
bash node/run.sh c2_broken_syntax c2_broken_missing c2_broken_toplevel c5_save_inflight c5_no_reload
bash node/run.sh cm_bf_bad_syntax cm_bf_unknown cm_bf_missing_entry cm_bf_no_entry cm_port_in_use cm_ts_type_error

# Blastfile-level cases for the other runtimes (they need no shim)
bash manifest.sh python bf_syntax bf_unknown missing_entry
bash manifest.sh php bf_syntax bf_unknown missing_entry
```

Apps (kept tiny, one route per case): `node/tpl/app/handler.mjs` and `node/tpl/app/Blastfile`; `python/tpl/raw/{app.py,Blastfile}`; `php/tpl/app/public/index.php` and `php/tpl/app/Blastfile`. The harness is `lib.sh` (boot in its own session, curl, `ps` tree, stop by PID/session only). Driver variable: `BLASTIT_PYTHON=/usr/bin/python3.13` is exported by default; set `EXTRA_ARGS=--no-reload` to change the boot flags.

## Files

- Results: this file.
- Captures: `node/captures/*.txt` (31 cases), `python/captures/cm-*.txt` (2 captures + 2 refusals), `php/captures/cm-*.txt` (2 captures + 1 refusal).
- Harness: `lib.sh`, `node/run.sh`, `manifest.sh`; apps in `node/tpl`, `python/tpl`, `php/tpl`.

---

## Report

**STATUS:** partial. Node: complete (31 cases, both formats). PHP and Python: Blastfile-level only (view-level blocked by missing shims). Not done: denied SQL grant, watcher unavailable, memory OOM, all Flask/Django/Python and PHP view-level cases.

**SUMMARY:** On Node, the terminal drops the message and stack of a sync `throw` (`stream 2 failed: Error`) and drops the error of a first-boot import/syntax/top-level failure. A broken save takes the app down with `502 view_died` until the fix (the old view is killed before the new code is checked). A Node project with views and no entrypoint is refused with Python wording. A denied outbound connect is silent. Hangs show nothing until the 120 s `504`. Crashes respawn on the next request with no backoff. Unhandled rejections, off-path timer throws and after-headers failures print full stacks, in one event per line. The app keeps serving after a crash, and secret markers never reached a client body.

**EVIDENCE:** `node/captures/*.txt` (31 cases: pretty log, JSON log, client, process trees); `python/captures/cm-*.txt`, `php/captures/cm-*.txt` (Blastfile-level and shim refusals). Blocker evidence: the shim refusal text quoted in the Blockers section.

**FILES:** `/tmp/claude-1000/-home-remy-offworld-nexus-blastit/9aa88aaf-86cc-42be-88e6-c5f61029eb33/scratchpad/matrix-a/RESULTS.md` (this report), `…/matrix-a/node/captures/`, `…/matrix-a/python/captures/`, `…/matrix-a/php/captures/`, `…/matrix-a/lib.sh`, `…/matrix-a/node/run.sh`, `…/matrix-a/manifest.sh`.

**FOLLOWUPS** (for triage issues; nothing filed by me):
1. Node sync-throw discards message and stack (`stream N failed: Error`).
2. Node first-boot import/syntax/top-level errors are not printed ("its own error is not copied here").
3. Node broken save → `502 view_died`: the old view is retired before the new file is checked. Decide whether a failed reload should keep the last working view (as the Python docs promise).
4. Node project with no entrypoint refused with `BLASTIT_APP: the WSGI callable…` wording.
5. Denied egress (`connect` → `EPERM`) is silent in the terminal.
6. Hang: no in-flight line; 120 s probe window vs the 30 s request-timeout wording; supervisor observed in `D` and needed SIGKILL once.
7. No crash-loop backoff or warning; planned reload logged as `WARN process.exited … signal=9`.
8. Request log: `status 200 view_died` on a mid-stream death; JSON `outcome:"ok"` with `status:500`.
9. Blastit's own errors (port in use, missing entry) are tagged `app.output`; port-in-use shows a raw `os error 98` with no `--port` hint.
10. `seccomp=on` is printed, but `fork`/`exec` succeeds in dev. Confirm whether that is intended.
11. Re-run the Python and PHP view-level rows once `libblastit_py313` and `libblastit_php84` shims are reachable from this worktree (they are not built here, and the brief forbids building).

**BLOCKER:** Python and PHP view-level cases need `libblastit_py313-x86_64-gnu.so` / `libblastit_php84-x86_64-gnu.so` in `target/debug` or `target/py-sapi` (or `BLASTIT_PY_SHIM_DIR`). Neither exists in this worktree, and access to sibling worktrees' shims was refused by the permission layer. I did not build them (no cargo/make per brief) and did not route around the refusal. Denied SQL grant needs a Postgres client plus a store, which the raw Node handler does not have.

---
---

# Part 2: Python (raw WSGI, Flask, Django) and PHP

Run after the shims were built in the worktree (`target/py-sapi/libblastit_py313-x86_64-gnu.so`, `target/php-sapi/libblastit_php84-x86_64-gnu.so`). No environment variable was needed: blastit found both shims in its own `target/` on its own. Python ran on a scratch venv (`uv venv --python /usr/bin/python3.13`, with flask 3.1.3 and django 6.1.4) and blastit reports `python 3.13.5 environment …/python/venv`. PHP ran on the host libphp 8.4.28 NTS with `/etc/php/8.4/embed/php.ini`.

Same cell format as Part 1 (a)–(e). Each case ran twice (pretty, `NO_COLOR=1`; JSON, `BLASTIT_LOG_FORMAT=json`). Captures: `python/<rt>/captures/<class>-<case>.txt` and `php/captures/<class>-<case>.txt`. Where the JSON line is the same event as the pretty one, the cell says "same, JSON"; the full JSON is in the capture.

Process trees for every row: the view pid changes on the next request after a crash, the supervisor stays up, and there is no zombie. Only the differences are written in the cells.

Cell verdict key, as in Part 1: `F` file, `L` line, `M` exception class+message, `S` full stack, `H` fix hint: yes/partial/no. `ev` = terminal events per incident. `serves` = whether the next request reaches a working app.

## Part 2 blockers and non-runs

- **Denied SQL grant / Postgres:** not reproduced. The apps have no DB driver wired (psycopg and pdo_pgsql not configured) and no `DATABASE_URL` was set. The host's `:5433` listener was not used.
- **Watcher unavailable (`dev.reload.unavailable`):** not reproduced (same reason as Node). `--no-reload` was run for Node only.
- **Memory blow-up, Python:** not reproduced safely. No per-view memory limit in the dev path, so an unbounded allocation would just succeed. PHP is bounded (see `c4-memory`).
- **Django default `handler500`:** not run separately. The app defines `handler500`, so the DEBUG=0 case runs the custom page. The DEBUG=1 case runs the technical page.
- **PHP native segfault:** not reproduced. The view has no `posix_kill` and no exec family, and FFI is disabled (see the probe below). Recursion hits PHP's own `memory_limit` first, which gives a clean fatal instead of a signal.
- **Stale captures:** `python/captures/` and `php/captures/cm-*.txt` are from the shim-less first run (the shim refusals). They are superseded by `python/<rt>/captures/m-*.txt` and `php/captures/m-*.txt`.

## What the PHP view has (probe, `php/captures/probe-view-functions.txt`)

Inside a real blastit PHP view: `shell_exec`, `exec`, `system`, `passthru`, `proc_open`, `popen`, `posix_kill` and `pcntl_fork` are **undefined**. `getmypid` and `fsockopen` exist. `ffi.enable=0`, and `open_basedir` is set to the project and the view's runtime dir. The posix extension is listed as loaded, yet `posix_kill` is absent, so blastit removes it. `disable_functions` in the ini is empty. So the process-spawn and signal wall in PHP is a removed-function wall, not a syscall kill. That is why no SIGSYS shows up for PHP.

---

## Python: raw WSGI (`python/raw/captures/`)

| Case | (a) terminal pretty | (b) terminal JSON | (c) client | (d) process tree | (e) verdict |
|---|---|---|---|---|---|
| sync raise `/sync-raise` [`c1-sync_raise.txt`] | `WARN app.output Traceback (most recent call last):` … `ValueError: sync boom SECRET-XYZ-123 in /sync-raise`, then `WARN request GET /sync-raise → 500` | same, one event per line | `500 text/plain` body `Internal Server Error` | pid unchanged | G: F **yes** L **yes** M **yes** S **yes** H **no** · **~5 ev** · serves **yes** |
| `logging.exception` + 500 `/logged` [`c1-logged.txt`] | `handled failure logged by the app` + traceback `KeyError: 'handled key missing SECRET-XYZ-123'` | same | `500` body `handled by app` | — | G: yes/yes/yes/yes/no · **~5 ev** · serves **yes** |
| generator raises before first chunk `/gen-raise-first` [`c1-gen_raise_first.txt`] | traceback `RuntimeError: generator boom before first chunk …`, `request → 500` | same | `500 text/plain` | — | G: yes/yes/yes/yes/no · **~5 ev** · serves **yes** |
| generator raises after headers `/gen-mid` [`c1-gen_mid.txt`] | traceback `RuntimeError: mid-stream boom after headers …`; `request GET /gen-mid → 200 view_died` | same | `200`, body `part1`, then cut (curl rc 18) | respawn on next request | G: yes/yes/yes/yes/no · **~4 ev** · serves **yes**. The request line says `200` for a failed response |
| SIGSEGV `ctypes.string_at(0)` `/segv` [`c4-segv.txt`] | `request GET /segv → 502 view_died`; `process.exited signal=11` | same, `signal:11` | `502 text/plain` | pid changes on next request | G: no/no/no/no/no · **2 ev** · serves **yes** |
| restart loop, 4× `/segv` [`c4-segv_loop.txt`] | 4× `process.exited … signal=11` + `502 view_died` | same | `502` each time | 4 new pids | G: **no** · **no backoff, no loop warning** · serves **yes** |
| `os._exit(1)` `/exit1` [`c4-exit1.txt`] | `process.exited status=1`; `request → 502 view_died` | same | `502` | respawn | G: **no** · **2 ev** · serves **yes** |
| `os._exit(0)` `/exit0` [`c4-exit0.txt`] | `process.exited status=0`; `502 view_died` | same | `502` | respawn | G: **no** · **2 ev** · serves **yes** |
| mount(2) `/mount` (a seccomp candidate) [`c4-seccomp_mount.txt`] | none; `request → 200` | none | `200` body `mount rc=-1 errno=1` | unchanged | not killed: the kernel returned EPERM. **No SIGSYS** |
| `subprocess.run(['/bin/true'])` `/spawn` [`c4-seccomp_spawn.txt`] | none; `request → 200` | none | `200` body `spawned rc=0` | unchanged | exec **allowed** in dev. No SIGSYS |
| `socket()` / connect `192.0.2.1:9` `/net` [`c4-seccomp_net.txt`] | traceback `PermissionError: [Errno 1] Operation not permitted`; `request → 500` | same | `500 text/plain` | unchanged | the denied `socket()` **is visible** in the terminal. G: F **yes** L **yes** M **yes** S **yes** H **no** · serves **yes** |
| hang `/hang`, client to 130 s [`c4-hang_120.txt`] | nothing until the end; `request GET /hang → 504 timeout 30013ms` | `outcome:"timeout"` | `504` after **30 s** | supervisor up | G: **no** (no in-flight line) · **1 ev** · serves **yes** |
| first boot, syntax error [`c2-syntax_first.txt`] | `ERROR app.output BLASTIT_APP (app:application): SyntaxError: invalid syntax (app.py, line 1)`; exit 1 | same, one line | no port (curl rc 7) | none | refused at boot. G: F **partial** (`app.py, line 1`, no full path) L **partial** M **yes** S **no** H **no** · **1 ev** · serves **no (refused)** |
| first boot, missing module [`c2-missing_first.txt`] | `BLASTIT_APP (app:application): ModuleNotFoundError: No module named 'nope_missing_mod_xyz'` | same | no port | — | G: F **no** L **no** M **yes** S **no** · **1 ev** |
| first boot, top-level raise [`c2-toplevel_first.txt`] | `BLASTIT_APP (app:application): RuntimeError: top-level boom SECRET-XYZ-123` | same | no port | — | G: F **no** L **no** M **yes** S **no** · **1 ev** · no traceback at all |
| broken save, syntax [`c2-broken_syntax.txt`] | `manifest.warning …/app.py: SyntaxError: invalid syntax (app.py, line 1)`; `the last working version still serves`; the fix → `dev.reload reason=loaded` | same | `200` throughout (old version) | old view retired with `status=0` (clean, no SIGKILL) | G: F **yes** L **partial** M **yes** S **no** H **partial** · **~2 ev** · serves **yes (old)** · recovers **yes** |
| broken save, missing module [`c2-broken_missing.txt`] | `manifest.warning BLASTIT_APP (app:application): ModuleNotFoundError: No module named 'nope_missing_mod_xyz'; the last working version still serves, and the next save that loads is applied` | same | `200` throughout | fix → reload, old retired `status=0` | G: F **no** L **no** M **yes** S **no** H **partial** · serves **yes** |
| broken save, top-level raise [`c2-broken_toplevel.txt`] | `manifest.warning … RuntimeError: top-level boom SECRET-XYZ-123; the last working version still serves` | same | `200` throughout | as above | G: M **yes** F **no** L **no** S **no** · serves **yes** |
| in-flight `/slow` (4 s), save at t=1 s [`c5-save_inflight.txt`] | `reload.check`, then the reload applies after the in-flight request finishes | same | in-flight `200` complete | — | G: fine · serves **yes** |
| Blastfile unclosed block [`m-bf_syntax.txt`] | `blastit dev: manifest ./Blastfile: 7:1: the block opened on line 6 is not closed before the end of the file` (line numbers vary by file) | plain line | no port | — | G: F **yes** L **yes** M **yes** H **partial** · **1 line** |
| Blastfile unknown directive [`m-bf_unknown.txt`] | `manifest ./Blastfile: 2:1: \`frobnicate\` is not a keyword; the sections are …` | plain line | no port | — | G: F **yes** L **yes** M **yes** H **yes** |
| `entrypoint python "nope:application"` (missing module) [`m-missing_entry.txt`] | `BLASTIT_APP (nope:application): ModuleNotFoundError: No module named 'nope'` | same | no port | — | G: M **yes** F **no** H **no** · **1 ev** |
| port already in use [`m-port_in_use.txt`] | `ERROR app.output binding 127.0.0.1:20164: Address already in use (os error 98)`; exit 1 | same | our busy listener answered (harness artifact) | — | G: M **partial** H **no** |

## Python: Flask (`python/flask/captures/`)

Same app shape as raw, `app.py` with `app:app` and the same route set. Differences only:

| Case | (a) terminal pretty | (b) terminal JSON | (c) client | (d) process tree | (e) verdict |
|---|---|---|---|---|---|
| sync raise (debug off) [`c1-sync_raise.txt`] | `ERROR:app:Exception on /sync-raise [GET]` + full traceback incl. flask frames (~20 lines), `request → 500` | same, one event per line | `500 text/html` (Flask's own page, 265 bytes) | pid unchanged | G: F **yes** L **yes** M **yes** S **yes** H **no** · **~20 ev** · serves **yes** |
| debug **on** (`APP_DEBUG=1`) [`c1-debug_on_sync.txt`] | traceback, no `ERROR:app` header (Flask re-raises in debug) | same | `500 text/plain` body `Internal Server Error`; **no trace** | — | G: yes/yes/yes/yes/no · **~12 ev**; the client gets no trace · serves **yes** |
| `logging.exception` + 500 `/logged` [`c1-logged.txt`] | `ERROR:app:handled failure logged by the app` + traceback | same | `500` body `handled by app` | — | G: yes/yes/yes/yes/no · serves **yes** |
| generator raise before chunk [`c1-gen_raise_first.txt`] | traceback `RuntimeError: generator boom before first chunk …` | same | `500 text/plain` | — | G: yes/yes/yes/yes/no · serves **yes** |
| generator raise after headers [`c1-gen_mid.txt`] | traceback; `200 view_died` | same | `200` `part1`, cut (rc 18) | respawn | G: yes/yes/yes/yes/no · serves **yes** |
| segv, loop, exit1, exit0, mount, spawn | same as raw | same | same as raw | same | same as raw |
| `/net` egress | `ERROR:app:Exception on /net [GET]` + `PermissionError: [Errno 1] Operation not permitted` | same | `500 text/html` | unchanged | G: yes/yes/yes/yes/no · serves **yes** |
| hang [`c4-hang_120.txt`] | nothing until `504 timeout 30 s` | `outcome:"timeout"` | `504` after **30 s** | — | G: **no** · serves **yes** |
| first boot syntax / missing / top-level [`c2-*_first.txt`] | `BLASTIT_APP (app:app): SyntaxError …` / `ModuleNotFoundError …` / `RuntimeError …` | same | no port | — | as raw; M **yes**, F/L **partial/no**, S **no** |
| broken save syntax / missing / top-level [`c2-broken_*.txt`] | `manifest.warning BLASTIT_APP (app:app): …; the last working version still serves, and the next save that loads is applied` | same | `200` throughout | old view retired `status=0` | as raw · serves **yes** |
| in-flight save [`c5-save_inflight.txt`] | `dev.reload reason=loaded`, then the in-flight request finishes | — | `200` | old retired after the request | fine |
| manifest: syntax, unknown, missing entry, port in use [`m-*.txt`] | `manifest ./Blastfile: …` / `BLASTIT_APP (nope:app): ModuleNotFoundError: No module named 'nope'` / `binding … Address already in use` | — | — | — | as raw |

## Python: Django (`python/django/captures/`)

App: `myshop` with `entrypoint python "myshop.wsgi:application" { preload "myshop.urls" }`. Views in `myshop/views.py`, `handler500` set in `urls.py`. `DJ_DEBUG=1` switches DEBUG on.

| Case | (a) terminal pretty | (b) terminal JSON | (c) client | (d) process tree | (e) verdict |
|---|---|---|---|---|---|
| sync raise, **DEBUG=0** (custom `handler500`) [`c1-sync_raise.txt`] | **nothing about the exception**: only `WARN request GET /sync-raise → 500` | only the `request` event (`status:500`), no `app.output` | `500 text/plain` body `custom handler500 page` | pid unchanged | G: F **no** L **no** M **no** S **no** H **no** · **1 ev** · serves **yes**. **Silent: Django's default logging drops unhandled errors when DEBUG is off** |
| sync raise, **DEBUG=1** (technical page) [`c1-debug_on_sync.txt`] | `Internal Server Error: /sync-raise` + `Traceback` (django frames: `myshop/views.py`, `get_response`, …) | same | `500 text/html` Django technical page, **with the exception text (4×) and source**. `dev-only-not-secret` is masked (0×) | — | G: F **yes** L **yes** M **yes** S **yes** H **no** · **~12 ev**. Trace reaches the client by design of DEBUG |
| `logging.exception` + 500 `/logged` [`c1-logged.txt`] | `handled failure logged by the app` + `Traceback` `KeyError` | same | `500 text/plain` `handled by app` | — | G: yes/yes/yes/yes/no · serves **yes** |
| generator raise before chunk [`c1-gen_raise_first.txt`] | `Traceback`, `RuntimeError: generator boom …` | same | `500 text/plain` `Internal Server Error` | — | G: yes/yes/yes/yes/no · serves **yes** |
| generator raise after headers [`c1-gen_mid.txt`] | `Traceback`, `RuntimeError: mid-stream boom …`; `200 view_died` | same | `200`, `part1`, cut (rc 18) | respawn | G: yes/yes/yes/yes/no · serves **yes** |
| segv, loop | `process.exited signal=11`; `502 view_died` | same | `502` | new pids | G: **no** · serves **yes** |
| exit1 / exit0 | `process.exited status=1` (or `0`); `502 view_died` | same | `502` | respawn | G: **no** · serves **yes** |
| mount(2) [`c4-seccomp_mount.txt`] | none | none | `200` `mount rc=-1 errno=1` | — | not killed: EPERM by the kernel. **No SIGSYS** |
| spawn [`c4-seccomp_spawn.txt`] | none | none | `200` `spawned rc=0` | — | exec **allowed** |
| `/net` egress [`c4-seccomp_net.txt`] | **nothing**: `request GET /net → 500`, no traceback | only `request` (`status:500`) | `500 text/plain` | — | G: F **no** L **no** M **no** S **no** H **no** · **1 ev**. **Silent, unlike Flask and raw** |
| hang [`c4-hang_120.txt`] | nothing until `504 timeout 30 s` | `outcome:"timeout"` | `504` after **30 s** | — | G: **no** · serves **yes** |
| first boot, syntax (in views.py) [`c2-syntax_first.txt`] | `ERROR app.output BLASTIT_PRELOAD (myshop.urls): SyntaxError: invalid syntax (views.py, line 1)`; exit 1 | same | no port | — | refused. F **partial** (file in parens) L **partial** M **yes** S **no** H **no** · **1 ev** |
| first boot, missing module | `BLASTIT_PRELOAD (myshop.urls): ModuleNotFoundError: No module named 'nope_missing_mod_xyz'` | same | no port | — | refused. M **yes** · **1 ev** |
| first boot, top-level raise | `BLASTIT_PRELOAD (myshop.urls): RuntimeError: top-level boom SECRET-XYZ-123` | same | no port | — | refused. M **yes**, no traceback |
| first boot, **missing `SECRET_KEY`** (settings) [`c2-settings_missing_first.txt`] | nothing: **boots, `ready`** | — | `200` `ok` | — | **not refused**: Django reads the key only when it is used. Served `200` with no key |
| first boot, settings ImportError [`c2-settings_import_first.txt`] | `ERROR app.output BLASTIT_APP (myshop.wsgi:application): ModuleNotFoundError: No module named 'nope_settings_mod_xyz'` | same | no port | — | refused. M **yes**; the message names the settings import, not the file |
| broken save, syntax in views.py [`c2-broken_syntax.txt`] | `manifest.warning …/views.py: SyntaxError: invalid syntax (views.py, line 1)`; `the last working version still serves` | same | `200` throughout | old retired `status=0`; fix → `dev.reload loaded` | G: F **yes** L **partial** M **yes** S **no** · serves **yes**, recovers **yes** |
| broken save, missing module [`c2-broken_missing.txt`] | `manifest.warning BLASTIT_PRELOAD (myshop.urls): ModuleNotFoundError: No module named 'nope_missing_mod_xyz'; the last working version still serves` | same | `200` throughout | fix → reload | G: F **no** M **yes** S **no** · serves **yes** |
| broken save, top-level raise [`c2-broken_toplevel.txt`] | `manifest.warning BLASTIT_PRELOAD (myshop.urls): RuntimeError: top-level boom SECRET-XYZ-123; the last working version still serves`; on the fix: `manifest.warning RETIRE for pid …, which is not a live view of route 0; ignored` | same | `200` throughout | old view exited `status=0` **before** its retire call (race) | G: M **yes** · a bookkeeping warning leaks to the developer · serves **yes** |
| in-flight save [`c5-save_inflight.txt`] | `dev.reload reason=loaded`, then `process.retired` after `GET /slow → 200 4024ms` | — | `200` | — | fine |
| manifest: unclosed block, unknown directive, missing entry, port in use [`m-*.txt`] | `manifest ./Blastfile: 10:1: …` / `2:1: frobnicate …` / `BLASTIT_APP (nope.wsgi:application): ModuleNotFoundError: No module named 'nope'` / `binding … Address already in use (os error 98)` | — | — | — | as above |

Django hang: the `/ok` that followed the 504 took 11.9 s in one run, unexplained. The host was loaded. It was not reproduced in the second run (2.2 s, still not instant).

## PHP (embedded NTS libphp 8.4, `php/captures/`)

Same routes as Node (`index.php`, one front controller). The exec family, `posix_kill` and FFI are not usable in the view (see the probe above). Node's "silent" and "sync-throw" cases have PHP equivalents below.

| Case | (a) terminal pretty | (b) terminal JSON | (c) client | (d) process tree | (e) verdict |
|---|---|---|---|---|---|
| uncaught `RuntimeException` `/sync-throw` [`c1-sync_throw.txt`] | `PHP Fatal error:  Uncaught RuntimeException: uncaught boom SECRET-XYZ-123 in …/public/index.php:11`, `Stack trace: #0 {main}`, `thrown in … on line 11`; `request → 500 bailed` | same, one event per line | `500 text/html`, **empty body** | view exits `status=0`, respawns on next request | G: F **yes** L **yes** M **yes** S **partial** (`#0 {main}` only) H **no** · **~4 ev** · serves **yes** |
| undefined function `/undef-fn` [`c1-undef_fn.txt`] | `PHP Fatal error: Uncaught Error: Call to undefined function undefined_function_xyz() in …:13` | same | `500` empty body | `status=0` exit | G: F **yes** L **yes** M **yes** S **partial** · serves **yes** |
| memory, bounded by `ini_set('memory_limit','32M')` `/memory` [`c4-memory.txt`] | `PHP Fatal error: Allowed memory size of 33554432 bytes exhausted (tried to allocate 67112960 bytes) in …` | same | `500` empty body | `status=0` exit | G: F **yes** L **yes** M **yes** S **n/a** · **bounded, host safe** · serves **yes** |
| warning: undefined variable `/warn-undef-var` [`c1-warn_undef_var.txt`] | `PHP Warning:  Undefined variable $nope_xyz in …` | same | `200` body `before\nafter`. **The warning is not in the body** | — | G: F **yes** L **yes** M **yes** · **1 ev** · serves **yes** |
| notice: undefined array key `/notice-undef-key` [`c1-notice_undef_key.txt`] | `PHP Warning:  Undefined array key "missing_key" in …` | same | `200` blank line; **no leak** | — | G: F **yes** L **yes** M **yes** · serves **yes** |
| deprecated `strlen(null)` `/deprecated` [`c1-deprecated.txt`] | **nothing** | **nothing** | `200` body `0` | — | G: **no**. `E_DEPRECATED` is excluded by the distro `embed/php.ini` (`error_reporting = E_ALL & ~E_DEPRECATED`), so blastit dev is silent |
| `error_log` + 500 `/logged` [`c1-logged.txt`] | `WARN app.output handled failure logged by the app SECRET-XYZ-123` (no file, no line, no trace) | same | `500 text/plain` `handled by app` | — | G: M **yes**, F/L/S **no** · serves **yes** |
| caught exception, `error_log` `/caught` [`c1-caught.txt`] | `caught: caught SECRET-XYZ-123` | same | `500 text/html` `caught by app` | — | G: M **yes**, F/L/S **no** · serves **yes** |
| throw after headers `/after-headers` [`c1-after_headers.txt`] | `PHP Fatal error: Uncaught RuntimeException: after headers boom …` on `index.php` line 64 + `Stack trace`; **`request GET /after-headers → 200`** | same | `200`, body `part1` (the response is closed, rc 0) | `status=0` exit | G: F **yes** L **yes** M **yes** S **partial** · **~4 ev**. **Logs 200 for a failed response** · serves **yes** |
| SIGSEGV via recursion `/segv` [`c4-segv.txt`] | `PHP Fatal error: Allowed memory size of 268435456 bytes exhausted (tried to allocate 2097152 bytes)`; `request → 500 bailed` | same | `500 text/html` empty | `status=0` | **no native crash**: recursion hits `memory_limit` first (clean). G: F **yes** L **yes** M **yes** · serves **yes** |
| restart loop, 4× `/segv` [`c4-segv_loop.txt`] | 4× `500 bailed` with the memory fatal | same | `500` each | exits `status=0` each | G: yes · no backoff · serves **yes** |
| `exit(1)` `/exit1` [`c4-exit1.txt`] | `request GET /exit1 → 500 bailed`; `process.exited app status=0` | same | `500 text/html` empty | `status=0` | G: **no**. **The exit code 1 is logged as `status=0`**; no message · serves **yes** |
| spawn `/spawn` [`c4-seccomp_spawn.txt`] | `PHP Fatal error: Uncaught Error: Call to undefined function shell_exec()` at `index.php:53` | same | `500 text/plain` | `status=0` | the exec family is **removed** in the view. Not a SIGSYS. G: F **yes** L **yes** M **yes** · serves **yes** |
| FFI mount `/mount` [`c4-seccomp_mount.txt`] | none | none | `200` `mount unavailable: FFI\Exception: FFI API is restricted by "ffi.enable" configuration directive` | — | refused by PHP, not killed. **No SIGSYS** |
| `fsockopen` egress `/net` [`c4-seccomp_net.txt`] | **nothing** | nothing | `200` body `refused: ` (**errstr empty**) | — | G: **no**. The denial is silent, and the message is blank. · serves **yes** |
| hang `/hang`, 130 s client [`c4-hang_120.txt`] | nothing until the end; `request GET /hang → 504 timeout 30001ms` | `outcome:"timeout"` | `504` after **30 s** | after the 504: `process.cap estimate_bytes=1154421540 cap=15` (was 35 MB) | G: **no** · serves **yes**. The view memory estimate jumps to 1.15 GB after the timeout, unexplained |
| **first boot, parse error** `index.php` line 2 [`c2-syntax_first.txt`] | `PHP Parse error: syntax error, unexpected token ";" in …/index.php on line 4`; `request GET / → 500 bailed` | same | `500 text/html` **on every request** | `status=0` exit per request | **NOT refused**: boot prints `ready`, then 500 for every request. F **yes** L **yes** M **partial** · **1 ev per request** · serves **broken** |
| **first boot, missing `require`** [`c2-missing_first.txt`] | `PHP Warning: require(nope_missing_file_xyz.php): Failed to open stream` + `PHP Fatal error: Uncaught Error: Failed opening required …` | same | `500` every request | — | **NOT refused**, as above. F **yes** L **yes** M **yes** |
| **first boot, top-level throw** [`c2-toplevel_first.txt`] | `PHP Fatal error: Uncaught RuntimeException: top-level boom SECRET-XYZ-123 in …` | same | `500` every request | — | **NOT refused**. F **yes** L **yes** M **yes** |
| broken save, parse error [`c2-broken_syntax.txt`] | `PHP Parse error: … on line 4` (new view); the **old view was killed with `signal=9`** before the new one loaded (`WARN process.exited … signal=9`) | same | `200` → **`500 bailed` until the fix** → `200` after the fix save (`dev.reload loaded`) | old view SIGKILLed, new view respawned | G: F **yes** L **yes** M **yes** · **old app does not keep serving**; recovers on the fix save **yes** (no restart needed; the docs' "changed since boot" message did **not** appear) |
| broken save, missing `require` [`c2-broken_missing.txt`] | same pattern | same | `200` → `500` → `200` | same | same as above |
| broken save, top-level throw [`c2-broken_toplevel.txt`] | same pattern | same | `200` → `500` → `200` | same | same as above |
| in-flight `/slow` (4 s), save at t≈1 s [`c5-save_inflight.txt`] | `dev.reload reason=loaded`, `GET /slow → 200 4001ms`, `process.retired reason=reload` after the in-flight request | — | in-flight `200` complete | — | fine: in-flight request not dropped |
| Blastfile unclosed block / unknown directive [`m-bf_syntax.txt`, `m-bf_unknown.txt`] | `blastit dev: manifest ./Blastfile: 8:1: the block opened on line 7 is not closed …` / `2:1: \`frobnicate\` is not a keyword` | — | no port | — | F **yes** L **yes** M **yes** |
| `entrypoint php "public/nope.php"` [`m-missing_entry.txt`] | `ERROR app.output route "app": entrypoint php "public/nope.php" is not a file (…)` | same | no port | — | F **yes**; M is the path, not an exception; H **no** |
| port already in use [`m-port_in_use.txt`] | `ERROR app.output binding 127.0.0.1:20272: Address already in use (os error 98)` | same | our busy listener answered (artifact) | — | M **partial**, H **no** |

PHP's first-boot and broken-save captures show the view-level 500 page is **empty** to the client in every PHP case. No secret marker reached a client body in the PHP runs, though the Django DEBUG=1 page did carry the exception text (by design).

---

## Part 2 surprises

1. **Django with DEBUG off: an unhandled exception is silent in the terminal.** Only `request … → 500` is printed. With no `LOGGING`, Django's default config doesn't log to console when DEBUG is off, and blastit does not add a handler. The Flask and raw apps print their traceback. (`django/captures/c1-sync_raise.txt`)
2. **Django's egress denial is silent**, the same as Node. Flask and raw print the `PermissionError` traceback. (`django/captures/c4-seccomp_net.txt`)
3. **PHP first boot does not refuse a broken entry.** A parse error, a missing `require`, or a top-level throw leaves blastit at `ready`, and every request gets `500`. Python and Node refuse the same class of error at boot. (`php/captures/c2-*_first.txt`)
4. **A broken save kills the working view first** (PHP and Node: `process.retired` + `signal=9`), so the app is down until the fix. Python keeps serving the last working version and says so in a `manifest.warning`. The two behaviours contradict each other, and the Python one is the documented one. (`php/captures/c2-broken_syntax.txt`, `node/captures/c2-broken_syntax.txt`, `python/*/captures/c2-broken_syntax.txt`)
5. **PHP deprecations are silent.** The distro `embed/php.ini` sets `error_reporting = E_ALL & ~E_DEPRECATED`, and blastit dev runs with that ini. (`php/captures/c1-deprecated.txt`)
6. **PHP `exit(1)` is logged as `status=0`**, and the request is `500 bailed` with no message. (`php/captures/c4-exit1.txt`)
7. **PHP `fsockopen` denial returns an empty `errstr`**, so the app's own message reads `refused: ` with nothing after it. No terminal event. (`php/captures/c4-seccomp_net.txt`)
8. **After a timeout, the PHP view-memory estimate jumps** from 35 MB to 1.15 GB and the cap drops to 15. Unexplained. (`php/captures/c4-hang_120.txt`)
9. **Django: deleting `SECRET_KEY` does not stop the boot.** The app is `ready` and serves `200`; Django reads the key lazily. Not refused. (`django/captures/c2-settings_missing_first.txt`)
10. **Django's top-level broken save, then the fix, prints `RETIRE for pid …, which is not a live view of route 0; ignored`** as a `manifest.warning`: an internal race (the old view had already exited `status=0`) shown to the developer. (`django/captures/c2-broken_toplevel.txt`)
11. **Python and PHP have no SIGSYS anywhere.** Mount and spawn are either allowed or refused by the kernel with EPERM (raw, Flask, Django), or the functions are removed in the PHP view. The `seccomp=on` boot line does not mean a kill on those calls. (`python/*/captures/c4-seccomp_*.txt`, `php/captures/probe-view-functions.txt`)
12. **Flask debug on, and the client gets no trace.** Flask re-raises in debug mode and the WSGI layer answers `500 text/plain Internal Server Error`; the traceback stays in the terminal. A good outcome to keep. (`python/flask/captures/c1-debug_on_sync.txt`)
13. **Mid-stream failures log `200 view_died`** for the same request in Python (generator), PHP (after-headers) and Node. The status in the request line is the status at first byte, so a broken response looks successful. (`python/*/captures/c1-gen_mid.txt`, `php/captures/c1-after_headers.txt`)
14. **Python hang: `504` at 30 s** (`BLASTIT_REQUEST_TIMEOUT`), and PHP too. Node dev waited 120 s (the probe-timeout rule). The docs say so for Node; the terminal does not show it while the request is hanging.

---

## Part 2 reproduction

From `…/scratchpad/matrix-a`:

```bash
# Python, one runtime at a time (RT=raw|flask|django); both formats per case
RT=flask bash python/run.sh c1_sync_raise c1_debug_on_sync c1_logged c1_gen_raise_first c1_gen_mid
RT=flask bash python/run.sh c4_segv c4_segv_loop c4_exit1 c4_exit0 c4_seccomp_mount c4_seccomp_spawn c4_seccomp_net c4_hang_120
RT=flask bash python/run.sh c2_syntax_first c2_missing_first c2_toplevel_first c2_broken_syntax c2_broken_missing c2_broken_toplevel c5_save_inflight m_bf_syntax m_bf_unknown m_missing_entry m_port_in_use
# django also takes the settings cases: c2_settings_missing_first c2_settings_import_first

# PHP
bash php/run.sh c1_sync_throw c1_undef_fn c1_warn_undef_var c1_notice_undef_key c1_deprecated c1_logged c1_caught c1_after_headers
bash php/run.sh c4_memory c4_segv c4_segv_loop c4_exit1 c4_seccomp_spawn c4_seccomp_mount c4_seccomp_net c4_hang_120
bash php/run.sh c2_syntax_first c2_missing_first c2_toplevel_first c2_broken_syntax c2_broken_missing c2_broken_toplevel c5_save_inflight m_bf_syntax m_bf_unknown m_missing_entry m_port_in_use
```

Apps: `python/tpl/{raw,flask,django}` (the `django` one is a project directory), `php/tpl/app`. The venv: `python/venv` (flask 3.1.3, django 6.1.4 on CPython 3.13.5). The shim check passed on its own; no env var or path was set beyond `BLASTIT_PYTHON` (the venv interpreter, a documented run-time variable).

Captures: `python/raw/captures/`, `python/flask/captures/`, `python/django/captures/`, `php/captures/`. The Part 1 Node captures are unchanged.

---

## Part 2 report

**STATUS:** done for Python (raw, Flask, Django) and PHP, with the non-runs listed in the Part 2 blockers section.

**SUMMARY:** Python request errors are printed with the traceback in raw and Flask, but silent in Django with DEBUG off, and Django's egress denial is silent too. A first-boot error in Python is refused with class and message but no traceback. Django's missing `SECRET_KEY` is not caught at boot. A broken save keeps serving the last working version in Python, but kills the working view in PHP and Node. A first-boot PHP error is not refused: it serves 500 on every request. PHP's deprecations are silent under the distro ini, and `exit(1)` is logged as `status=0`. No SIGSYS appears for any runtime. The exec family, `posix_kill` and FFI are removed or disabled in the PHP view, and raw Python exec and mount are allowed or refused with EPERM. No secret marker reached a client body in the PHP and Python runs; the Django DEBUG page showed the exception text by design.

**EVIDENCE:** the Part 2 tables above and the captures under `python/<rt>/captures/` and `php/captures/`; the PHP view probe is `php/captures/probe-view-functions.txt`.

**FILES:** `…/scratchpad/matrix-a/RESULTS.md` (this section, appended after the Node report); `…/matrix-a/python/run.sh`; `…/matrix-a/php/run.sh`; `…/matrix-a/python/tpl/{raw,flask,django}`; `…/matrix-a/php/tpl/app`; `…/matrix-a/python/venv`.

**FOLLOWUPS:**
1. Django with DEBUG off: unhandled exceptions are silent in the terminal (add a console handler, or at least a one-line `500` reason).
2. PHP first boot with a broken entry is `ready` and serves 500. Consider refusing at boot, as Python does.
3. PHP and Node: a broken save kills the working view before the new code is checked. Decide whether Node and PHP should keep the last working version, as Python does.
4. PHP deprecations are hidden by the distro `embed/php.ini`. Consider overriding `error_reporting` in dev.
5. PHP `exit(1)` is logged as `status=0`.
6. Django `SECRET_KEY` missing boots and serves. Consider a boot-time settings check, or document the lazy behaviour.
7. Django's `RETIRE for pid …, which is not a live view of route 0` warning leaks an internal race to the developer.
8. Denied egress is silent in Node, PHP and Django, and visible in raw and Flask.
9. Log `status` for a mid-stream death as the outcome, not `200`.
10. PHP view-memory cap estimate jumps after a timeout (1.15 GB, cap 15).

**BLOCKER:** none blocking the Python and PHP rows that ran. Not reproduced: denied SQL grant (no DB driver or `DATABASE_URL` configured for these apps), watcher unavailable, Python memory blow-up (no limit in dev), and a native PHP segfault (the view has no way to raise a signal from userland, so recursion hits `memory_limit` instead).
