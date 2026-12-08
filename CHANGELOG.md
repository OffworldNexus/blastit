# Changelog

What each release changes for whoever runs an app under blastit. The version
lives in `Cargo.toml` (`[workspace.package] version`), and a release is the tag
`v` plus that version — `scripts/check-release-tag.sh` refuses a tag that says
anything else, and [`RELEASING.md`](RELEASING.md) has the steps.

## Unreleased

- **Changed:** under `blastit dev` with live reload on (the default), an app that cannot start at first boot no longer exits: a Python import or syntax error, a missing module or a bad `app:attr`, a Node entry that fails to load (syntax error, missing package, top-level throw, no usable export) or outlives the load limit, or a PHP entry that does not compile prints one warning naming the file, line and error, and every request answers `500` with the error page a broken save gets, headed "The app did not load" (plain text for curl, HTML for browsers). Saving a fix, including creating the missing Python module, serves the app with no restart. `--no-reload`, production, a Python import that never finishes within the load limit, and failures not about the app's code (port in use, a bad `Blastfile`, a missing Node entry file, the `libphp` or shim) still exit at boot. A Node save whose refused entry is respawned now answers the page too (#676). First-boot errors under `blastit dev` (#679).
- **Fixed:** a failed response is no longer logged as `ok`: a handler that throws after its head goes out is logged `view_died` with the status it sent, and one that throws before its head (answered `500`) or bails out of a request is logged `bailed` (#647).
- **Fixed:** `blastit dev` names the first error of a `vite.config` that does not load, with its file, line, column and message, on one line of at most 1024 characters, instead of only `Build failed with 1 error:` (#648).
- **Fixed:** under `blastit dev`, a save that breaks the app while a reload is finishing no longer ends the session: it answers the error page until a save that loads, as in #643 (#544).
- **Added:** `--color auto|always|never` on every command; it beats `NO_COLOR`, `TERM=dumb` and `CLICOLOR_FORCE`. A terminal's width is read from `COLUMNS`, else from the terminal (`TIOCGWINSZ`) (#626).
- **Added:** `-q`/`--quiet` and `-v`/`--verbose` override `BLASTIT_LOG_LEVEL`: `-q` hides the banner, phase lines and info rows, `-v` adds debug rows (one per stage-0 step). `BLASTIT_LOG_LEVEL=error` now also hides the dev banner and phase lines (#626).
- **Changed:** the internal `--stage` and `--role` refusals print the same `error:` line as every other refusal (#626).
- **Fixed:** under `blastit dev`, a view a save retires for a reload is logged as a planned `info` exit with `reason` `reload`, not a `warn` crash with `signal` `9`, and a retirement that races the view's own exit no longer prints `RETIRE for pid … not a live view` (#649).
- **Changed:** a `process.exited` line can now carry `reason` and neither `status` nor `signal`, when init's own `SIGKILL` ended a view it had retired; existing `status` and `signal` lines are unchanged (#649).
- **Changed:** under `blastit dev`, until a save that loads, every request for a view answers `500` with a small page that repeats the refusal: the error, with the file and line where the app's error names them, then "save a fix to serve the app" (plain text, or HTML when the browser asks for it). The dev server never stops, and the next save that loads is served (#643).
- **Changed:** the refusals that set that page are a Python app that raises, never finishes loading or ends its process, a changed Python module that does not compile, a Node entry that fails to load, a `Blastfile` that does not parse, and a PHP entry that does not compile. A PHP entry that fails only when it runs is not detected at save time: its request answers PHP's own `500` as before (#643, #652).
- **Added:** a Node save's refusal reads like a `blastit dev` boot refusal: `the entry did not load: <class>: <first line of the error> (<file>:<line>)`, the file project-relative (a syntax error's line comes from `node --check`). Source lines and stack frames are never copied (#643, #645).
- **Added:** a Python refusal names the innermost frame of the app's own code as `(<file>, line N)` when its error has one; frames in `site-packages` and outside the project are skipped (#643).
- **Changed:** a dev server bound beyond loopback (`--host`) answers a plain-text `500` (`internal server error`) with no detail, so the sentence, which names paths, never leaves the machine (#643).
- **Changed:** every usage mistake on `blastit`, `blastit dev`, `blastit check`, `blastit fmt` and `lsp` is now one refusal on stderr: an `error:` line, an optional `why:` line, and a `fix:` line with the corrected command, with no usage dump; it exits `2`. `blastit dev` used to exit `1` for a typo. A typo's `fix:` names the nearest valid command, flag or preset. A non-UTF-8 argument is refused instead of crashing, and `--port` on a production boot points at the `PORT` setting (#624).
- **Fixed:** a port another process holds, and an `entrypoint node` file that is not there, are blastit's own refusals: they are an `init.refused` event (`component` `init`, with the OS error as `os_error`), not `app.output`. The missing-entry sentence, `entrypoint node "…": entry …: No such file or directory (os error 2)`, changed too: it is now an `init.refused` event, not `app.output`. Under `blastit dev` with Vite, a missing entry file is newly refused; before, the boot served and said nothing (#650). See [`docs/reference/log-events.md`](docs/reference/log-events.md).
- **Fixed:** `blastit dev` refuses a Node entry that fails on first boot with its error class and the first line of its message, plus the file and line when Node reports them (#645). Production refusals are unchanged.
- **Fixed:** an `entrypoint php` file that does not parse is refused at boot, before `ready`, with PHP's message naming the file and line (#644). A missing `require` or a top-level `throw` still reaches `ready` and fails the request.
- **Changed:** `blastit dev` refuses a Vite outside 6, 7 and 8, or one whose `package.json` names no readable version, at startup, before `ready`: it exits `1` and prints one sentence that names the supported majors and the fix, instead of answering `502` on the first request. The Node view also refuses a Vite lacking an internal it relies on by name ([requirements](docs/frameworks/vite/index.md#requirements)) (#613, #656).
- **Fixed:** `blastit dev` finds a Vite hoisted to the workspace root of an npm, pnpm, yarn or bun monorepo (looked for up to the workspace root only, dev only) (#578).
- **Fixed:** a websocket is logged `101` only once `blastit` has written the `101` to the client. An upgrade whose `101` never reached the client is logged with status `0` and no `101`, and its view is closed `1011` (#584).
- **Added:** a new `websocket` log event is emitted when a socket opens (`method`, `path`, `route`, `request_id`; pretty line `WS / → site  open`), so an open websocket is visible while it is open; its `request` line still comes once, at close (the pretty method column reads `WS`, while the JSON event's `method` stays the upgrade's own). See [`docs/reference/log-events.md`](docs/reference/log-events.md) (#584, #606).
- **Fixed:** the Node docs, the `blastit check` reference, the CI page and the README no longer say `blastit check` runs pytest for a Node app: it runs the Node gate, then prints one sentence and exits `2` (#596).
- **Fixed:** under `blastit dev`, a save made while a page's client modules are still loading now reaches the page like plain Vite; the hot set is reported when Vite loads a module, not when its request finishes (#580).
- **Fixed:** under `blastit dev` with a Node view, a request queued for a busy view waits up to `BLASTIT_PROBE_TIMEOUT_MS` instead of answering `503 queue timeout` at `BLASTIT_QUEUE_TIMEOUT`; production keeps the queue timeout (#581).
- **Fixed:** `blastit dev` with `entrypoint vite` now says so on its view line (`vite dev server in the view (entrypoint vite): Vite answers every request`) instead of `no entry`; the entry-less shortcut keeps `no entry` (#592).
- **Added:** a guide for SvelteKit and React Router under `blastit dev`, from scaffold to running page, in the Node docs (#569).
- **Fixed:** the first view fork right after a boot's load watchdog finished could be refused with `2 threads are alive` (a 503 that cleared on retry); the fork now waits briefly for the joined thread to leave before refusing, and a live thread is still refused.
- **Changed:** the boot's visibility check ends its probe child through the one shared kill-and-reap, with a pid-recycle guard; a timed-out check may take up to 2 s longer to finish when the child is stuck in an uninterruptible syscall.
- **Fixed:** a websocket's `request` event (every mode, not only `blastit dev`) reports the `101` it was accepted with, instead of `0`, which read as a failed request. A Vite HMR socket is one such socket. (#570)
- **Changed:** under `blastit dev`, a save of a Vite module refreshes its view in place and its `dev.reload` says `reason=hot` (`"reason":"hot"` in JSON, a new value of the `reason` set), instead of `loaded`, which read as a restart. A save of a Python app file still says `loaded`, because that restart is real. (#570)
- **Fixed:** `blastit dev` no longer logs `dev.reload reason=hot routes=[]` when a hot save reaches no live view; the window is skipped. A real-binary test now saves a Python module by `rename(2)` and by a held-open truncate and checks the body and the `dev.reload` reason (#585).
- **Fixed:** `blastit dev` serves Vite 8 projects (React, Vue, Svelte, SvelteKit, React Router): the dependency optimizer now starts, so the page no longer stays blank.
- **Changed:** in a `blastit dev` boot that has a Node view, a dispatched request may take up to `BLASTIT_PROBE_TIMEOUT_MS` (default 120 s) instead of `BLASTIT_REQUEST_TIMEOUT`, so a first answer that is still compiling is waited for instead of answered `504`; every route of that boot, not only the Node one, gets that longer wait, and production keeps `BLASTIT_REQUEST_TIMEOUT`.
- **Added:** `entrypoint vite` names a Vite project (#543). `blastit dev` runs it from source inside the Node view, with no build and no handler file. Production serves the build by convention, read from `package.json` and the lockfile: a Vite front end as one static mount at `/`, and SvelteKit with `adapter-node` through the Node gate. `entrypoint vite "<config>" "<target>"` overrides the convention with the file or folder to serve, and the build command stays the one the lockfile selects. A folder build serves no views: each one is reported as a warning. The implicit shortcut of #520 (views with no entrypoint, Vite beside the Blastfile) keeps working in `blastit dev`.
- **Fixed:** the PyPI wheels carry the Node view shim. After `pip install blastit` / `uv add blastit`, an `entrypoint node` project (or the Vite shortcut) boots under `blastit dev` with only Node 22 or later on `PATH`; the wheel bundles neither Node nor npm. (#534)
- **Fixed:** under `blastit dev`, a request that arrives while a save reloads the app now waits and is answered by the new app, instead of a `503` and the warning `the view process could not be started`. It gets the `503` with `Retry-After` only if the app is not up within the queue limit, or when its body was streamed rather than buffered (over 64 KiB). A scheduler that dies during a reload now ends the dev session instead of leaving a topology that claims to serve (#545).
- **Fixed:** on CPython 3.15 a Python view's preloaded heap is now immortalised before the fork, instead of skipped with a warning: 3.15 uses 3.14's marker, checked against a real 3.15 interpreter.
- **Changed:** a Node app's boot names what it runs. The first `runtime` line of `blastit dev` (and of `blastit`) reads `node 22.11.0  binary /usr/bin/node` instead of `static  serving static assets only`, and a Node view beside static mounts says `node` too. `blastit check` on a Node file exits `2` before it probes Node, with one sentence saying the check suite runs Python tests, that this app's entrypoint is Node so nothing ran, and that `blastit dev` serves it, instead of the pytest install hint.
- **Fixed:** under `blastit dev`, a broken Python app saved while an earlier reload is still draining no longer ends the session: its load check runs before the scheduler is stopped, and a refused save answers the error page until a save that loads (#537, #643).
- **Changed:** `blastit dev` prints one `reload.check` line when a save's Python load check starts, so a slow import is visible while it runs.
- **Changed:** the probe limit sentence names the limit in plain words: `BLASTIT_PROBE_TIMEOUT_MS` sets it, in milliseconds, and the default is 120000.
- **Fixed:** a boot probe that is refused or times out now kills every process the app started, not only the probe itself: the Node probe leads its own process group and PHP and Node share one kill-and-reap, so a refused Node app can no longer leave a child running or holding its port (#516). A process that deliberately leaves the group is not chased in 0.2.x.
- **Fixed:** a Python app that never finishes loading is refused at boot after `BLASTIT_PROBE_TIMEOUT_MS` (the same clock limit `entrypoint php` and `entrypoint node` use) instead of hanging.
- **Fixed:** `SIGTERM` and `SIGINT` now stop a boot that is still loading the Python app (exit `0`); they used to be ignored until `SIGKILL`. Its log shows only the `stopped` shutdown phase, since nothing was draining.
- **Fixed:** under `blastit dev`, a save that makes the Python app raise or never finish loading no longer ends the session: the refusal sentence is printed as a warning, and requests answer the error page until a save that loads (#513, #643).
- **Security:** a Node view no longer loads its bootstrap or napi shim by path, so a same-uid file swap after the boot's checks cannot run swapped code (#507).
- **Fixed:** a `node` that is a symbolic link (Debian alternatives, NodeSource) boots again in `blastit dev` and `blastit check`, and in production. The boot follows the link once and judges, pins and runs the file it names, so `dev` no longer refuses it as "a symbolic link"; a production boot still refuses that file when its owner or mode fails the owner rule, and a dangling `node` on `PATH` is named in the refusal.
- **Changed:** fair queuing charges a request's close only the CPU its view reported for it. The rest of the view's kernel total is that view's own unowned budget, which recycles the view when it stays past `BLASTIT_FQ_MAX_DEBT` while idle. So the first request on a cold view is no longer charged its start-up CPU (its flow is not pushed to the debt floor, and a websocket on it is not closed `1013`), and a view that under-reports is recycled once it has been idle past `BLASTIT_FQ_DEBT_TTL`, instead of billing the clients it serves CPU it did not report. A bailed-out request still pays the kernel total its flows have not paid, and an unreadable process still falls back to wall time.
- **Fixed:** a `Blastfile` saved while a `blastit dev` reload is draining no longer kills the dev tree or applies grants and routes from different saves: the replacement boots from the exact bytes the cycle validated (a sealed in-memory handoff), a second save during the drain neither restarts the cycle nor re-emits `dev.reload`, and is applied by exactly one next cycle (#467).
- **Fixed:** a save made while a `blastit dev` reload waits on a slow request is applied by one automatic retry (hot-module and loaded-module saves included). If the retry's drain is also stuck, the reload is given up with a warning asking for a new save, and a save made during that second drain is not applied (#483).
- **Fixed:** `blastit dev` live reload makes the private directory of a route a save just added with mode `0700` from the start, whatever the umask, and verifies it; a symlink, a wrong owner or a wrong mode at that name now refuses the reload instead of being `chmod`ed through (#448).
- **Changed:** `blastit dev`'s boot banner names a view with no method list `any method` instead of `*`, the same on every runtime.
- **Security:** the boot's `DT_RPATH`/`DT_RUNPATH` provenance check now reads the dynamic section the way the loader does (`PT_DYNAMIC`, `DT_STRTAB` through `PT_LOAD`) instead of trusting the section headers, so an object whose section table is stripped or lies can no longer read as having no search path; overlapping or misaligned `PT_LOAD` segments, a second `PT_DYNAMIC`, and a missing `DT_NULL` or `DT_STRTAB` are refused. The `.dynsym` walk strides by the symbol width, never by `sh_entsize` (#406).
- **Security:** the `entrypoint php` discovery gate and the Python loader's `libpython` gate now judge an object by the symbols the dynamic loader resolves (`PT_DYNAMIC` → `DT_SYMTAB`, count from `DT_GNU_HASH` or `DT_HASH`), not by its section headers, so a stripped or spoofed section table can no longer hide `tsrm_startup` or fake the symbols `libpython` must export. An object with no `PT_DYNAMIC`, an overlapping or unmapped symbol table, a hostile hash chain or an over-long name is refused (#432).
- Fair queuing: an HTTP flow whose CPU debt sits at the `BLASTIT_FQ_MAX_DEBT` floor is cut while another flow waits (a started stream gets `RESP_ABORT`, a pending head `503` with `Retry-After: 1`; the event's outcome is `debt_cap`), so a flow that floods a view with CPU stops being fed and the quiet flow is admitted. Nothing is cut without contention (#343).
- **Fixed:** a Node view whose websocket upgrade refusal writes a body past the download window no longer faults the whole view: that one refusal is cut off with an abort and a `the refusal body of this websocket is over the … bytes granted to it so far` line on the view's stderr, and the view keeps serving. A client that drains the refusal extends the window as it reads (#355).
- **Fixed:** Ctrl-C and `SIGTERM` now close every open websocket with code `1001` (going away), and the view's `close` event sees `1001`. `blastit` waits up to `BLASTIT_REQUEST_TIMEOUT` (30 s) for those closes before it exits.
- A Node entry with no usable export (`handler`, else `default`) is now refused at boot, outside `blastit dev` with Vite, before it binds: `blastit` exits `1`, naming the file and the exports it found, instead of answering `502` on the first request. `blastit` loads the entry once in a contained probe view before it serves (its top-level code runs one extra time); `blastit check` starts no view, so it does not report this refusal.
- The Node view runs the exact `node` file it verified, through its checked descriptor, not a path re-resolved after the check.
- **Security:** Node views: a symlinked pinned file's link is held to the owner rule and re-checked by identity (#394).
- **Security:** the provenance check judges a symbolic link on a pinned path as it judges the file the link names. The link's own owner must be root or init's uid, and every directory the path is reached through, including the real directories above a link's target, must not be group- or other-writable. A link into a writable directory is refused, and so is a dangling link or a loop of links. A symbolic link on a pinned path that a non-root deploy uid owns (for example `current -> releases/N`) now needs `chown -h root` (or to init's uid) in production; a production boot refuses it until then (#404).
- **Security:** a production boot judges a `node` reached through a symbolic link by the link's own owner as well as the file it names: a link another uid owns is refused, naming the link and its owner. A refusal of the file says `reached via <link>` when the path named differs from the file run, and the symbolic link on any directory of the named path is judged too (#417).
- **Docs:** new page `docs/deploy/release-layout.md`: the release layout production accepts (`current -> releases/N`), the `chown -h root /srv/app/current` fix, and the matching troubleshooting row (#421).
- **Security:** a production boot now refuses a pinned file whose link path or resolved target sits under a folder owned by anyone but root or init's uid; a folder that only root's group can write stays refused. The refusal names the path, its owner and the exact `chown root` / `chmod go-w` fix (#478).
- **Fixed:** a production boot now recycles a view whose CPU, spent with no request open, passes `BLASTIT_FQ_MAX_DEBT` for `BLASTIT_FQ_DEBT_TTL` (`process.unowned` with `action: "recycled"`, then `process.retired` with `cpu_without_request`). The production mode never reached the scheduler, so a production view was only warned about, as `blastit dev` does.
- `blastit dev` live reload no longer misses a save of a file that only one of a route's several workers loaded: a second worker forked under load used to close the first worker's loaded-file report, so that worker's files were never watched and their saves never reloaded. Every worker now reports on its own, and queued reports are absorbed before a save is judged.
- **Changed:** `BLASTIT_PROBE_TIMEOUT_MS` is the clock limit, default `120000` ms, that the `entrypoint php`, `entrypoint node` and `entrypoint python` boot probes must finish loading within, the same for all three. A probe still loading at the limit is stopped, and the refusal names the setting.
- **Fixed:** a route's first request no longer answers `503 queue timeout` while its first view is still starting. While a route starts, its wait is the larger of `BLASTIT_QUEUE_TIMEOUT` and `BLASTIT_REQUEST_TIMEOUT`, and the wait restarts whenever a route goes from no ready view to a ready one.
- **Fixed:** `blastit dev`'s first request to a route whose view is still starting now waits for that view however long its start-up takes (a compile can take minutes), instead of answering `503` at the production bound. Production keeps that bound, the larger of `BLASTIT_QUEUE_TIMEOUT` and `BLASTIT_REQUEST_TIMEOUT`, and refuses a view that is not ready by then.
- `blastit dev` and `blastit check` accept a Node shim or entry that another uid could write, and print one `node:` line naming the file, its mode and the `chmod go-w` fix; a production boot still refuses that file, and the owner and identity rules are unchanged.
- **Changed:** a production boot refuses a Node `node` binary that a user other than root, or a group other than root's, can write (and one with an access ACL). A `0755` binary, or a `0775` one whose group is root's, is admitted; `blastit dev` and `blastit check` accept any `node` binary without a line about it.
- Chunked request bodies reach WSGI and PHP views with an exact `Content-Length` and no `Transfer-Encoding`. Django, which reads only `CONTENT_LENGTH`, previously got an empty body for them. A PHP view now gets `$_SERVER['CONTENT_LENGTH']` on every request that declares a body, even an empty one, and `$_SERVER['CONTENT_TYPE']` whenever the request has one; neither was set before.
- A chunked request body is now held in memory by the front end up to `BLASTIT_MAX_BODY_BYTES` and refused with `413` beyond it, even at a view or mount that takes no body. That refusal now comes after the upload rather than at its first byte. A `Content-Length` body to a `body raw` view still streams and is never held; a `json` or `form` body is buffered by the scheduler up to the same limit, as before. All chunked bodies of one `blastit` process share 256 MiB (not configurable): a chunk that would take them past it gets `503` with `Retry-After: 5`.
- `blastit dev` names the cause of a live-reload `EPERM` (seccomp filter, or a missing capability on kernels < 5.13), and only the errno otherwise; `dev.reload.unavailable` gains an optional `cause`.
- `blastit dev --learn` and `blastit check --learn` (including `--dry-run`) no longer refuse a correct grant insertion into a view whose endpoint declares its own `body` (`POST "/upload/" { body json }`): the edit's postcondition now keeps who declared the `body`.
- `blastit dev` no longer stops with `File name too long` when `TMPDIR` is deep and `XDG_RUNTIME_DIR` is unset: its private runtime root moves to `/tmp` when a postgres socket below `TMPDIR` would not fit a Unix socket path, and is removed on exit.
- `blastit check` no longer stops with `path must be shorter than SUN_LEN` when `TMPDIR` is deep: only its postgres socket directory moves to a short private `0700` directory under `/tmp`, removed on exit; everything else stays under `TMPDIR`.
- Building from source on a `umask 0002` host (the Debian, Ubuntu and Fedora default) no longer produces group-writable shims that a production boot refuses: `make php-sapi`, `make py-sapi`, `make install` and the packaging scripts give the same `0755`/`0644` modes whatever the caller's umask.
- The safe handoff to a project's own `blastit` waits out a shim that is briefly busy (`Text file busy`, up to about 250 ms) instead of warning and running the global binary. A shim still busy after that keeps today's warning and fallback.
- `blastit check` waits out a `BLASTIT_PYTHON` interpreter that is briefly busy (`Text file busy`, up to about 250 ms per start) instead of failing with exit `2`. An interpreter still busy after that keeps today's message.
- **Security:** the safe handoff to a project's own `#!` script re-checks, before every start and every busy retry, that the path still names the file it verified, and refuses a path swapped in meanwhile.
- Fair queuing charges each flow the CPU its view spent, not wall time. A view streams that CPU as `COST` frames (`0x0D`) before each send, the scheduler debits it on arrival, and a request that waits on I/O costs its flow nothing (ADR-0018).
- A contained bailout pays the CPU its view spent for it (its `COST` frames, then the rest of the view's kernel total), not its wall time.
- **`blastit dev` refuses to start when `/dev/urandom` cannot be read.** Its
  runtime root is no longer named from the clock and the pid when the random
  source is unavailable: the boot exits `1` with
  `blastit dev: runtime root: cannot read the random source /dev/urandom: …`
  and creates nothing.
- dbproxy fails closed when `/dev/urandom` is unreadable: it refuses the connection with `dbproxy could not start this session` and names `/dev/urandom` on stderr, instead of building a cancel secret or a CA-bundle name from the clock and pid.
- `blastit check` no longer fails a suite that pauses for more than 5 seconds before or between its database control operations (a slow interpreter start, a slow request): dbproxy kept a 5 s idle timer on its control channel, so the suite's next write died with `BrokenPipeError`.
- **Added:** `make install` stages the Node view shim (`libblastit_node-<arch>-<libc>.node`) beside the `blastit` it installs, so an installed bundle serves `entrypoint node` views without a source build. The release archives ship it too.
- **Added:** the `blastit-node` package (`.deb` and `.rpm`) ships that shim beside `blastit`. It requires `nodejs >= 22` and bundles no Node: Debian and Ubuntu's own `nodejs` is older than 22, so install a Node 22 or later package first (NodeSource packages one).
- **Changed:** a `blastit` with no Node view shim beside it refuses with a line that names the `blastit-node` package and the release archive, and from a source checkout `make install`; the Node version refusals name NodeSource as one way to get Node 22 or later.
- **`entrypoint node "<file>"` serves Node views** on Node 22, 24 and 26 (`BLASTIT_NODE` pins the binary). Each view is its own Blastit-managed process under the View seccomp filter, with a swapped environment and pinned node, shim and entry file; `blastit fmt`, `blastit-lsp` and the Zed extension accept the entrypoint too ([Node](https://offworldnexus.github.io/blastit/frameworks/node/)).
- **Production serves a prebuilt Node handler and refuses a stale one.** A missing or out-of-date build stops boot with exit `1` (`blastit check` exits `2`), naming the build command the lockfile selects.
- **`blastit dev` runs Vite inside the Node view**, with hot reload on save, and a reload of every view when the Vite config (or a file it imports), `package.json`, a `.env*` file, the lockfile or the `Blastfile` changes.
- **Retired `BLASTIT_TRUST_FORWARDED`:** refused at boot in every mode (production, `dev` and `check`) with one line naming `BLASTIT_TRUSTED_PROXIES` as the replacement. Migrate by setting `BLASTIT_TRUSTED_PROXIES` (`1` meant `*`, which trusts every peer; `0` meant an empty list).
- **Removed fair-queuing knobs:** `BLASTIT_FQ_OUTER_PREFIX_V4`, `BLASTIT_FQ_OUTER_PREFIX_V6`, `BLASTIT_FQ_OUTER_MAX`, `BLASTIT_FQ_INNER_MAX_PER_OUTER`, `BLASTIT_FQ_INNER_MAX`, `BLASTIT_FQ_INNER_HEADERS`, `BLASTIT_FQ_INNER_COOKIES` and `BLASTIT_FQ_INNER_INCLUDE_IP`, and the retired `BLASTIT_FQ_BURST`, are ignored: a boot that sets them starts normally on the built-in values, with no warning and no replacement setting. `BLASTIT_FAIR_QUEUING`, `BLASTIT_FQ_QUANTUM`, `BLASTIT_FQ_MAX_DEBT` and `BLASTIT_FQ_DEBT_TTL` stay.
- **`BLASTIT_PHP_SHIM_DIR`:** read by `blastit dev` and `blastit check` only. A production boot no longer reads or refuses it, so a relative value no longer stops a production boot.
- Nightly RPM builds package the Python 3.16 shim (`blastit-python-3.16`): the nightly job packaged the stable spec and failed on the unpackaged `libblastit_py316` file.
- `blastit dev`: a request that was waiting for a worker when a save restarted the scheduler is answered with `503` and `Retry-After` at once, instead of hanging until its client timed out.
- On `SIGTERM`, a request queued for a route with no worker left is answered `503` with `Retry-After` at once, instead of waiting out `BLASTIT_QUEUE_TIMEOUT`.
- `blastit dev`: a request accepted while a reload restarts the server is no longer left unanswered until another request arrives; every request around a reload is answered, by the new image or by a `503` with `Retry-After`. Requests queued behind a busy worker when a reload stops the scheduler get that `503` too, instead of waiting until their client times out.
- Node views take WebSocket upgrades through an `upgrade` export: `ws` and `@hono/node-ws` run unchanged (no `permessage-deflate`), and Vite's HMR in `blastit dev` now updates an open browser on save instead of waiting for a refresh.
- An upgrade to a WSGI, PHP or static view is answered `501`, and an upgrade to a Node view with no `upgrade` export is answered `403`.
- A view that holds CPU with no request open, past `BLASTIT_FQ_MAX_DEBT` after `BLASTIT_FQ_DEBT_TTL` idle, is reported as a `process.unowned` event; production recycles it with the `cpu_without_request` retire reason. A websocket closed `1013` for spending its debt cap while another request waited gets the `debt_cap` outcome.
- Node views' `ws.ping()` heartbeats work. A ping reaches the client as a websocket ping and is no longer refused with `1003`; the client's pong comes back to the socket's `pong` event, and a pong that answers no ping is dropped. `ws.terminate()` closes the client with `1001` (going away), and a failure that tears the socket down still closes `1011`. An idle socket is closed `1001` after `BLASTIT_KEEPALIVE_TIMEOUT`, and pings and unsolicited pongs no longer keep it open; a `1001` close waits up to 5 seconds for the client's close frame before the connection is shut.
- Websocket messages reach a Node view at most four at a time per socket: the view acknowledges each one once `ws` has taken it, and the rest queue in Blastit. A flooding socket therefore no longer makes a quiet request wait behind its whole backlog, and this holds with `BLASTIT_FAIR_QUEUING` off too (#470, #462, #455).

- **Fixed:** a `blastit dev` build without Python now re-reads the `Blastfile` on save: a changed route, grant or entrypoint is applied by the same reload cycle a Python build runs, instead of only restarting the views.
- **Security:** a production boot admits a pinned Node or PHP file (the `node` binary, shim, bootstrap, entry, and a symbolic link to any of them) only when root or init's uid owns it, on every view route alike. A file owned by any other uid is refused, and the refusal names its path, owner and the `chown root` fix; the `node` binary keeps its root-group-writable exception. Refusing a non-UTF-8 data directory is now an error for the Node view (#289, #383).
- **Security:** the Node view pins its `bootstrap` directory, so a rename of it between `blastit check` and start cannot load swapped code. The view also refuses to drop privileges when its scratch folder, or an ancestor of it (a sticky `/tmp`-style ancestor included), is writable by the view's uid; the refusal says to point the data directory under a root-owned folder (#354).
- **Fixed:** the refusal for a CPython a WSGI view cannot use gives a command that runs in a project that already has a `.venv`: `uv venv --clear` replaces it, and the minor is the newest stable release (`3.15`, not the nightly-only `3.16`). When `.python-version` or `requires-python` names the old minor, the refusal also names `uv python pin` and the `requires-python` edit. The warning for a CPython the immortal heap cannot cover names the version and the cost in plain words, without an internal section number.
- **Added:** `blastit dev` runs a plain Vite project from source (#520). The official create-vite templates (vanilla, react, vue, svelte, and their TypeScript variants) need only the two-line route `view site "/*" {` and `}`: no `entrypoint`, no build, and hot reload on the same URL.
- **Fixed:** `blastit dev` on a project with `node_modules/vite` that it cannot serve (a build without Node support, or no `vite.config.*` and no `index.html`) now says so in Node and Vite terms, never with a Python or `BLASTIT_APP` sentence (#520). The official SvelteKit scaffold serves under the same two-line Blastfile.
- **Fixed:** a Vite project with no server file answered `500 handler failed` on `/` (#520). Vite's transformed `index.html` now answers, SPA deep links included, and a path nothing answers is a plain `404` naming what is missing; in `blastit dev` a `500` now says what failed.
- **Changed:** Vite is detected when `node_modules/vite` is present with a `vite.config.*` or an `index.html`, so the official vanilla scaffolds, which have no config, are recognised (#520).
- **Docs:** the README, home, getting-started, frameworks, reference and deploy pages now cover Node and Vite; the Node page is split into seven pages under `docs/frameworks/node/`.
- **Security:** the `libpython` and `libphp` symbol gates now agree with the dynamic loader on which definition a name resolves to: a name counts only when the hash table's own bucket chain reaches it (`DT_GNU_HASH`, including its Bloom filter, or `DT_HASH`), its value is mapped, its type, binding and version are ones a lookup returns, and a library that only imports `executor_globals` is not an NTS `libphp`; `php_version` is read from the definition the loader would pick. A table that lists a required name the loader cannot reach is refused with a sentence saying so (#445).
- **Fixed:** the ELF reading tests that use a real object on the host (`/bin/ls`, node, `libphp`, `libpython`, `readelf`) fail naming what to install when the object is missing, instead of passing without running (#446).
- **Fixed:** `blastit` finishes the response it was already sending when it is told to stop: `SIGTERM` during an in-flight request no longer ends the connection with no bytes (the http front end flushes for up to 1.5 s once the scheduler has drained, and `blastit dev` no longer waits for a SIGKILL).
>
## 0.2.1 (2026-11-22)

**Native packages ship from the Offworld Nexus repositories, one package per
interpreter minor.** `apt.offworld-nexus.app` and `rpm.offworld-nexus.app` are
the only package sources: the GitHub Actions build still runs with
`permissions: contents: read` and no publishing secret, stages a single
`offworld-dist` artifact, and the organization's signed publisher carries it to
the repositories and posts an `offworld-pkg / publish` check. The retired
package-registry upload (Cloudsmith/Forgejo) and its retention step are gone.

- **Seven packages per architecture instead of one.** Debian and RPM both split
  into `blastit` (`blastit`, `blastit-lsp`, `LICENSE` and the pure-Python
  package), `blastit-python-3.13`/`-3.14` and `blastit-php-8.3`/`8.4`/`8.5`/`8.6`;
  each shim package carries exactly its one `libblastit_*.so` under
  `/usr/share/blastit/lib/`. `apt-get install blastit blastit-php-8.4` (or
  `blastit-python-3.13`) installs only the interpreter the host runs. The
  Debian shim packages depend on the distribution's `python3.1X` /
  `libphp8.X-embed`; the RPM subpackages use `Recommends:`/`Suggests:` instead,
  because Rocky 9 has no `python3.13` and its `php-embedded` is 8.0 — a hard
  `Requires:` there would be unsatisfiable on a supported distribution. The
  measured `libc6`/`glibc` floor is unchanged and is still measured from
  `scripts/check-portable-elf.sh` for every package.
- **Closes the 0.2.0 publication gap.** `v0.2.0` was tagged before the packaging
  workflow existed, and a `stable` publication needs that workflow at a
  `refs/tags/v*` ref. `0.2.1` is the first release whose tag runs it end to end:
  build → install verification in `debian:12`/`13`, `ubuntu:22.04`/`24.04`,
  `rockylinux:9` and `fedora` → one `offworld-dist` artifact → signed
  repositories.
- **An explicit `workflow_dispatch`.** The packaging workflow can be started by
  hand on a tag (full build and verification, `stage-dist.py --dry-run` in
  rehearsal mode) as well as by the tag push, so a publication can be re-run
  without moving a tag. Nightly keeps its staggered `03:xx UTC` schedule and its
  `0.2.1~nightly<date>.r<n>+g<sha>` (deb) / `-0.nightly.<date>.r<n>.g<sha>` (rpm)
  stamps, which sort strictly below the release.
- **`packaging/` is the source of truth.** `package-set.sh` names the seven
  packages, their shim globs and their interpreter dependency;
  `package-stamp.sh` prints `deb_version`/`deb_release`/`rpm_version`/
  `rpm_release` for `$GITHUB_OUTPUT`; `stage-dist.py` is the packaging skill's
  staging script copied verbatim. `scripts/check-bundle-layout.sh --deb-set` and
  `--rpm-set` unpack a whole package set into one root and fail — naming the
  missing package — when a shim package is absent.

## 0.2.0 (2026-11-20)

Blastit now reads a purpose-built `Blastfile`, serves static sites and SPAs with
no interpreter at all, runs Symfony and Laravel front controllers inside
parallel per-route workers via embedded NTS `libphp` (PHP 8.3, 8.4, 8.5 and
8.6), reloads changed files in `blastit dev` over `fanotify`, and ships a native
language server (`blastit-lsp`) and Zed extension with SQL template validation.

- **One manifest format: `Blastfile` and `blastit fmt`.** `./Blastfile` replaces
  the retired TOML manifest everywhere — zero TOML dependency, `app`,
  `entrypoint python` or `entrypoint php`, `postgres $DATABASE_URL` or a split
  store block, reusable `trait` blocks (`use`), typed path patterns
  (`"/products/{id:int}"`, `"/assets/*"`, `regex '…'`), `static` mounts,
  `body json|form|none|raw`, `egress any` and `prefork`, with lossless
  comment-preserving formatting via `blastit fmt` (`--check` in CI) and syntax
  highlighting on the documentation site
  ([Blastfile](https://offworldnexus.github.io/blastit/blastfile/)).
- **Static mounts and SPA / front-controller routing.** A `static "<prefix>"`
  mount with `root` serves regular files and directory `index` files directly
  from the scheduler via `blastit-view-static` — no nginx, no extra worker —
  before handing misses to a matching `view` or the mount's `fallback` on
  `GET`/`HEAD` ([static sites and
  SPAs](https://offworldnexus.github.io/blastit/frameworks/static-and-spa/)).
  `openat2` confinement refuses `..`, control bytes (`400`), dotfiles outside
  `/.well-known/`, symlinks leaving `root`, and `.php`/`.phar`/`.phtml` source
  files (`404`). One `immutable` grammar — bare `immutable`, `"/assets/*"`
  crossing `/`, or `regex '…'` — sets the year-long `Cache-Control` header on
  matched files while keeping `fallback` answers `no-cache` with `ETag`/`304`.
  An all-static `Blastfile` runs `blastit dev` and `blastit check [--json]` with
  no `entrypoint` and no `pytest`.
- **Embedded PHP 8.3, 8.4, 8.5 and 8.6 in parallel per-route workers.**
  `entrypoint php "public/index.php"` loads the host's NTS `libphp`
  (`libphp8.3`–`libphp8.6`-embed, or the stock `libphp-embed` on Debian,
  `php83`–`php86`-embed on Alpine, `php-embedded` on Fedora/RHEL, or
  `BLASTIT_LIBPHP`; PHP 8.2 and older are refused at boot)
  through per-minor C SAPI shims: a PyPI wheel carries the four PHP shims of its
  own `<arch>`/`<libc>` beside the CPython ones, and the standalone Linux release
  archives carry all `16` across `x86_64`/`aarch64` × `gnu`/`musl`
  ([PHP](https://offworldnexus.github.io/blastit/frameworks/php/)). Each route
  forks on-demand unprivileged `blastit-view-php` processes up to
  `BLASTIT_MAX_WORKERS`, with `$_SERVER` built in C, `SCRIPT_FILENAME`,
  `DOCUMENT_ROOT`, `libphp` and the shim pinned by inode at boot, and `execve` /
  process creation blocked by seccomp — leaving the CGI/FastCGI parameter
  surface (`PHP_VALUE`, `PHP_ADMIN_VALUE`, `REDIRECT_STATUS`, `-d` gadgets,
  `Proxy:` / `HTTP_PROXY`) absent by construction. Contained `exit()`/`die()`
  and fatals end as `outcome: "bailed"` and pay at least their wall time.
- **Live reload in `blastit dev` and `INFO runtime` startup diagnostics.**
  `blastit dev` tracks loaded Python modules/files, `preload`, PHP
  `included_files`, and `./Blastfile` via unprivileged `fanotify` (zero
  `inotify`), retiring views and refreshing `dbproxy` policies on save without
  dropping `:8080`; `--no-reload` turns it off
  ([Local development](https://offworldnexus.github.io/blastit/local/#live-reload)).
  Boot and reload emit a structured `INFO runtime` event naming the resolved
  Python + environment, PHP + `libphp` + `php.ini`, or static mount count.
- **SQL template validation, `blastit-lsp`, and the Zed extension.** Every
  `query '…'` grant is validated against PostgreSQL 18 syntax across `$?`,
  `IN ($?, ...)` and `VALUES (…), ...` with exact inner `line:col` spans at
  boot, `blastit check`, and in the editor. `blastit lsp` (Linux) and the
  standalone `blastit-lsp` binary (Linux, macOS and Windows release assets)
  power the `editors/zed` extension — resolving from Zed settings, `PATH`, or
  GitHub Releases without `uv` — with Tree-sitter `Blastfile` + inner SQL
  highlighting, `$?`/`...` hover, formatting, and the **Parameterize SQL for
  Blastfile ($?)** Quick Fix.
- **One universal `blastit` binary and signed repositories (`ADR-0017`).** A
  single `blastit` executable (`DT_NEEDED` = `libc`/`libm`/`libgcc_s` only: zero
  `libpython`, zero `libphp`, zero `RUNPATH`) serves Python WSGI — CPython 3.13
  and 3.14 through the per-minor `libblastit_py3{13,14}-<arch>-<libc>.so` shims,
  `dlopen`ed from `(st_dev, st_ino)`-pinned fds — PHP 8.3–8.6, static mounts,
  `dbproxy`, and `lsp`, so one install snippet replaces the separate `# Python`
  and `# PHP and static` ones. It ships as `4` universal
  `py3-none-{manylinux_2_28,musllinux_1_2}_{x86_64,aarch64}` wheels that run on
  CPython `>=3.12` for `check`/`fmt`/`fold` through the pure-stdlib
  `blastit --internal-json` NDJSON bridge (serving WSGI still needs 3.13/3.14),
  replacing the 8 `cp3NN` wheels. GPG-signed Cloudsmith APT and RPM repositories
  (`main` + `nightly`, mirrored to Forgejo) install a machine in one command —
  `curl -fsSL https://offworldnexus.github.io/blastit/install.sh | sh`,
  `/dev/tty` for prompts, `.tar.gz` `--user` fallback — while a project pins
  `uv add --dev blastit` or `composer require --dev offworldnexus/blastit`.
  `dev`, `check`, `test`, `fmt` and `lsp` hand off to a local CLI with zero
  TOCTOU (`$VIRTUAL_ENV/bin/blastit` **or** `./.venv/bin/blastit` →
  `./vendor/bin/blastit` → `./node_modules/.bin/blastit` → `$BLASTIT_BIN`,
  `O_NOFOLLOW` plus a `(st_dev, st_ino)` compare before `execveat`, unsafe
  auto-discovered candidates skipped with one warning, never on `serve`).
  `blastit dev --learn` writes PHP and Python grants into `./Blastfile`
  (`blastit fmt --check` gates PHP formatting in CI while suite-driven request
  auditing remains Python-only in `0.2.0`). Production refuses `body raw`
  without `unvalidated` before binding, and both deployment presets put a
  connection pooler in front of PostgreSQL
  ([Deployments](https://offworldnexus.github.io/blastit/deploy/)).

## 0.1.2 (2026-11-13)

A development-wheel fix: nothing changes for an app running under blastit.

- **Manifests name the workspace version.** Every intra-workspace `path`
  requirement now states the workspace version, so a development build resolves
  instead of failing with
  `failed to select a version for the requirement blastit-dbproxy = "^0.1.0"`.
- **`scripts/dev-version.sh` rewrites the requirements it moves.** It bumped the
  workspace version but left the crates' `version = "..."` requirements behind,
  so any development wheel from a run that touched it was unbuildable. It now
  rewrites them, then proves every intra-workspace requirement names the dev
  version and fails with the offending `file:line`.

## 0.1.1 (2026-11-12)

The first hour with blastit now happens on your own machine, as you, in one pass.

- **Run it without `sudo`.** `blastit dev` runs your app the way production does
  — its own processes per route, the credential barrier, the database proxy — as
  your own uid, reading `./blastit.toml` and binding `127.0.0.1:8080` only
  ([Local development](https://offworldnexus.github.io/blastit/local/)).
- **Fill the manifest in one pass.** `blastit check --learn` with a test suite,
  or `blastit dev --learn` while you click through the app, records the routes
  and statements it sees instead of denying at the first gap, adds them to
  `blastit.toml`, and prints the path it wrote
  ([fill the manifest in one pass](https://offworldnexus.github.io/blastit/local/#fill-the-manifest-in-one-pass)).
- **`blastit check` gates CI.** It runs `pytest -q` under blastit and reports one
  finding per line — a statement no grant allows, a grant never used, a route no
  test exercised, a body without a declared `[route.ingress]` — and fails the
  run, with `--json` for the machine-readable list
  ([CI/CD](https://offworldnexus.github.io/blastit/ci/)).
- **Three leaner pages.** [Local
  development](https://offworldnexus.github.io/blastit/local/), [CI/CD](https://offworldnexus.github.io/blastit/ci/)
  and [Deployments](https://offworldnexus.github.io/blastit/deploy/) give the
  exact commands, in order, for a laptop with no root, a pipeline, and a
  platform, from [getting
  started](https://offworldnexus.github.io/blastit/getting-started/).
- **Less work per request.** The scheduler and the front end now write a burst
  of frames in one syscall, hand a request head to its view without decoding or
  copying it, encode each response head into a buffer the connection reuses,
  and keep Nagle's algorithm off accepted sockets. A view serves its requests on
  pooled threads and reuses the constant parts of `environ`; body credit is
  granted only when a view is running low on it, and an event no longer
  allocates its way to stdout. Same behaviour, fewer syscalls and allocations
  per request.

(corrected in 0.2.0: `check --learn` proposes new routes; grants for statements
on an existing route are written by `dev --learn` and remain a 0.2.x gap.)

## 0.1.0 (2026-10-27)

The first release.

blastit serves an ordinary WSGI app — Django, Flask, anything — but splits it
into routes, each with its own process, its own Unix user, its own database
grants and only the privileges it needs. Your framework still routes its own
URLs; the one file blastit adds is `blastit.toml`.

### Serving an app

- **A route is a sandbox.** Each route runs as its own user, in its own
  process: a compromised route cannot read another route's memory, signal it,
  or borrow its rights. Per-role seccomp filters drop the syscalls a role does
  not need, and a route without `egress = true` cannot open an outbound
  connection.
- **The shape is the same for every app.** Routes, methods, groups and grants
  come from `blastit.toml`, and boot validation reports unknown groups and
  proxies, duplicate names, bad regular expressions and unattached groups
  before the server starts.
- **An HTTP/1.1 front end** over an inherited listener: keep-alive, chunked
  bodies, `100-continue`, pipelining in order, header validation, request and
  header timeouts, size limits, and `501` for `Upgrade`. Global and per-route
  budgets are counted in threads; timeouts answer `504`, stuck threads are
  recycled, and the admission queue is fair between clients, so one client's
  burst cannot starve the others.
- **Processes are reused, not restarted per request**: lazy spawn, `prefork`
  for the routes that want to be warm, idle retirement, an LRU cap on live
  views (`BLASTIT_MAX_VIEW_PROCESSES`), and retirement above a memory
  high-watermark. Imports happen before the fork (`BLASTIT_PRELOAD`), and the
  heap is immortalised before each fork — measured at roughly 40 % less memory
  per view for a Django app on CPython 3.14.
- **Logs are one JSON line per event**, bounded at 2048 bytes, with a
  `BLASTIT_LOG_FORMAT=pretty` mode for humans and a single writer for the whole
  process tree. Graceful shutdown drains requests before it exits.

### Secrets, the database and grants

- **Your app never holds the real database URL.** It sees an ordinary
  `DATABASE_URL` pointing at blastit's own proxy; only that proxy — a
  Python-free binary that blastit `execve`s with an empty environment — knows
  the credentials, and it is the only process that can reach the database.
- **Every route gets exactly the statements it was granted.** Grants are
  written in `blastit.toml`, matched after normalisation with parameters
  compared as placeholders, so process IDs, counts and whitespace don't matter.
  Table and column grants are checked with PostgreSQL's own parser, so there is
  no parser differential. `transaction_control` allows `BEGIN`, `COMMIT` and
  friends as whole statements; a row lock needs an `update` grant on a column of
  the locked table, as in PostgreSQL; `unrestricted = true` widens a route's
  *own* grant for routes such as a staff-only back-office (never a group), and
  boot says when it is in use.
- **Environment values are templates**: `{{ field }}` with filters, upstream
  configuration parsed once, inputs stripped from the app's environment, and
  secrets that never reach a template, a log line or an error message.
- **A refusal is one log line** naming the route, the proxy and the statement —
  `sql.denied`, with the reason when table grants are in play.

### The day-to-day loop

- **The pytest plugin** records what your test suite actually does (method,
  path, the route blastit would pick, the SQL on the wire) and diffs it against
  `blastit.toml`: paths that match no route, routes never exercised, statements
  run but not granted, and grants never used. It can print the TOML to paste in
  and, with `--blastit-prefer-tables`, the minimal table grants for a route.
  Reports come as text or JSON.
- **`blastit-manifest fold`** folds `sql.denied` events from production logs
  into the grants a manifest is missing — for the shapes only real traffic
  reaches.
- **A live-server suite can run through blastit itself**, so browser tests
  against the real server are checked against the manifest too.
- **Presets** set a whole group of defaults for a known platform, chosen with
  `--preset NAME` or `BLASTIT_PRESET=NAME`: `digitalocean-paas` (root mode, the
  platform's client-IP header, every peer trusted because the service is only
  reachable through the platform's load balancer and internal services) and
  `compose-traefik` (rootless mode behind Traefik, whose appended
  `X-Forwarded-For` entry is the one believed). Every `BLASTIT_*` variable still overrides what a preset
  set, and boot says which preset ran and which values it chose.
- **Configuration is the environment** — `BLASTIT_APP`, `BLASTIT_MANIFEST`,
  `PORT`, budgets, timeouts, log format — plus an optional preset, so the same
  image works on a laptop and on a platform.
- **Mistakes are refused at boot, by name**: an interpreter, standard library or
  proxy binary the routes cannot read, and any `sys.path` entry (or a directory
  above it) another uid could write, which would let one route plant code
  another imports.
- **Your app just works**: the directory blastit starts in is importable,
  `REMOTE_ADDR` is the client's address and `REMOTE_PORT` its port, and the
  `DATABASE_URL` a route gets is one psycopg, Django and SQLAlchemy all read.

### Deploying it

- **Root, or no root at all.** Started as root, init binds the port and drops
  every other process to its own unprivileged user. Started with file
  capabilities or from an ambient-capable launcher, init runs as an
  unprivileged user holding only `CAP_SETUID`, `CAP_SETGID`, `CAP_CHOWN`,
  `CAP_FOWNER`, `CAP_DAC_OVERRIDE`, `CAP_KILL` and, where the kernel allows it,
  `CAP_SETPCAP`. The uid layout, the secret barrier and the sandboxes are the
  same either way, and boot says which mode it is in.
- **An installable package**: `blastit` on PyPI, with a `blastit` command, a
  `blastit-manifest` command and the pytest plugin, for CPython 3.13 and 3.14 on
  Linux x86_64 (`manylinux_2_28`). `pip install blastit` and `uv add blastit`
  need no Rust toolchain at all — those are wheels — and the sdist publishes the
  same thing for a platform without one: it builds the wheel from source,
  database proxy included, when the package is installed.
- **Development builds**, for something newer than the last release: install
  from `develop` itself (`uv add "blastit @
  git+https://github.com/OffworldNexus/blastit@develop"`), or take the wheel CI
  built for a commit from that run's artifacts.
- The wheel is a compiled extension plus a command written in Python, so the
  server runs on the interpreter of the environment it was installed into: your
  virtualenv and its packages are simply there.

### Documentation

- [`ARCHITECTURE.md`](ARCHITECTURE.md): the design, the security model, the
  measurements and what they assume.
- [`ROADMAP.md`](ROADMAP.md): what is built, step by step, and what is next.
- [The documentation site](https://offworldnexus.github.io/blastit/): getting
  started, fitting blastit to your framework (Django, Flask, any WSGI app),
  fitting it to your infrastructure (the presets, anything else, fair queuing),
  then the reference.
