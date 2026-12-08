# Log events

In server mode stdout is the only output, and it is an event stream: one event
per line. Nothing is written to disk. `blastit check --json` is the one
exception: exactly one JSON document on stdout, everything else on stderr, and
exit `2` leaves stdout empty.

## Formats

| `BLASTIT_LOG_FORMAT` | What it prints |
|---|---|
| `json` (the default) | one JSON object per line, for a collector |
| `pretty` | the same events as coloured, aligned lines, for debugging by hand; `blastit dev` and `blastit check` use it by default |

Every event carries `ts`, `level`, `event` and `component`, plus `route` and
`request_id` when they apply. `BLASTIT_LOG_LEVEL` sets the minimum level
printed. The banner and phase lines are `info` rows, so a higher level hides them too. Lines are cut at 2048 bytes, and the cut fields are listed in
`truncated`; a long app line becomes several `app.output` events carrying `part`
and `parts`.

```json
{"ts":"2026-10-25T14:02:11.384Z","level":"info","event":"request","component":"scheduler","request_id":"01JB9…","method":"GET","path":"/products/42/","route":"product-detail","rule":0,"status":200,"outcome":"ok","queued_ms":0.1,"duration_ms":18.4,"bytes_in":0,"bytes_out":5120,"cost_ns":18400000,"cpu_ns":9100000,"remote_addr":"203.0.113.7"}
```

`pretty` puts the same event in aligned columns, naming the mount that answered
a file and leaving `(unmatched)` for a path nothing claimed:

```console
<ts> INFO  request                GET /css/app.css → static  304  0.2ms
```

## The events

| Event | When | Key fields |
|---|---|---|
| `request` | once per request, at the end — the routing decision | `request_id`, `method`, `path`, `route` (the view's name; `static` when a static mount answered; null when neither did), `rule`, `status`, `outcome`, `queued_ms`, `duration_ms`, `bytes_in`, `bytes_out`, `cost_ns`, `cpu_ns`, `remote_addr` |
| `websocket` | a websocket's client has its `101`: the socket is open, and it stays open until its close | `request_id`, `method`, `path`, `route` |
| `sql.denied` | a statement was rejected | `route`, `pid`, `proxy`, `kind`, `sql` (normalised), `sqlstate`, `in_transaction`, `reason` |
| `pg.refused` | a connection to a proxy was refused | `route`, `proxy`, `reason` (`credentials_mismatch`, `upstream_unreachable`, …) |
| `http.rejected` | a request was refused before the scheduler | `remote_addr`, `status` (`400`, `413`, `431`, `501`…), `reason` |
| `process.spawned` / `process.exited` / `process.retired` | view process lifecycle | `route`, `pid`, `uid`, `fork_ms`, `status` or `signal` (`process.exited`; neither when only the `SIGKILL` init sent ended a view it retired), `reason` (`idle`, `max_requests`, `stuck_threads`, `memory_pressure`, `lru_cap`, `reload`, `cpu_without_request`; `process.exited` repeats the reason of a view init retired before it ended; its level follows the ending: `info` for status `0` or for init's own `SIGKILL` (no `status` or `signal`), `warn` for a non-zero status or any other signal) |
| `process.cap` | the measured cost or the live cap changed | `estimate_bytes`, `cap` |
| `process.unowned` | a view with no request open whose unowned CPU (CPU no flow was charged) reached `BLASTIT_FQ_MAX_DEBT`, checked when its idle time reaches `BLASTIT_FQ_DEBT_TTL` | `pid`, `unowned_ns`, `cap_ns`, `action` (`recycled` in production, `warned` in `dev`) |
| `app.output` | the app or a library printed something | `stream`, `line`, `part`, `parts` |
| `boot`, `ready`, `shutdown` | the server's lifecycle | see below |
| `runtime` | what the entrypoint resolved to, at boot and after a change that alters it | `entrypoint` (`php`, `python`, `node`, `static`), and only the fields its row lists — see below |
| `manifest.warning` | the manifest is usable but has a problem | `message` |
| `init.refused` | blastit refused its own boot before anything served: a port another process holds, or an `entrypoint node` file that is not there; `component` is `init`, `level` is `error`, and the exit is `1` | `message` (the sentence), `os_error` (the raw OS error, such as `98` for a port in use or `2` for a missing file; omitted when none caused it) |
| `dev.reload` | `blastit dev` reloaded views after a save: every view, or the ones a Vite module reached (`hot`) | `routes` (every route serving after the reload, or the views a `hot` change reached), `files` (what changed), `reason` (`loaded`, `preload`, `blastfile`, `overflow`, `hot`) |
| `dev.reload.unavailable` | `blastit dev` could not watch anything at boot; the server serves | `errno`, `filesystem`, `cause` (`EPERM` only) |
| `reload.check` | `blastit dev` started checking that a saved Python or Node app loads, or a saved PHP entry compiles; for a Python or Node save the views keep serving the last version that loaded meanwhile, and only a drain-end check holds requests; a refused save then answers the error page until a save that loads; a PHP save is applied either way | `message` (the sentence a reader sees: which check, and what requests do meanwhile) |

`dev.reload` is `info`: one reload of every view, never a subset, except a `hot`
change (below). On any tracked change, `routes` lists every route serving after the reload and `files` the
absolute paths that triggered it. `reason` is one of these:

- `loaded`: a file the app loaded changed, and the app restarted.
- `preload`: a `preload` module changed.
- `blastfile`: the `Blastfile` changed.
- `overflow`: changes were dropped, so it reloads all.
- `hot`: a Vite module changed, and the view refreshed in place without a restart.

A `hot` reload names in `routes` only the views the change reached,
and no `process.spawned` follows it.

`dev.reload.unavailable` is a `warn` at boot. Watching is a dev convenience, so the server serves without it.
`errno` is the symbolic name (`"EPERM"`), and `filesystem` the filesystem type (`"xfs"`). `cause` is set only on an
`"EPERM"` whose reason the process shows, as `"seccomp"` or `"capability"`.
`--no-reload` emits neither, `blastit check` and `blastit test` never watch, and
production has no reload at all. `reload.check` is `info`: one line when a save's Python, Node or PHP check starts, and none for a re-check of the same save.

`outcome` is one of `ok`, `unmatched`, `queue_full`, `queue_timeout`, `timeout`,
`view_died`, `bailed`, `client_gone`, `debt_cap`. `debt_cap` is a request whose flow spent its debt cap
while another request waited: a websocket closes `1013`, a plain request gets `503` before its head, or
`RESP_ABORT` after it. `bailed` — the handler did not return and the `5xx` it had answered stands: it exited or fataled out of a contained bailout, or it threw and the runtime answered `500`. It answered before anything went wrong, so it is not a death mid-request; a response cut off after its head is `view_died`. A `503` a drain answers (body `draining`: a `blastit dev` save or
a shutdown found no worker left for the queued request) is logged as `queue_full`.
`websocket_backlog` is the outcome of a socket with 256 inbound messages queued for its view that
the view had not taken: the socket closes `1013`.
`cost_ns` is the CPU charged to the request's flow for fair queuing, in
nanoseconds: the CPU its `COST` frames debited as it went, plus what its end
report added at the close. Wall time is never charged. `cpu_ns` is the view's
total CPU over the request, or `null` when the view had no thread clock to
report. A `5xx` the scheduler answered itself (a `502`, `503` or `504`) is
charged no CPU, since no view spent any on it; that includes a `503` refusal
and a queue timeout. A `5xx` an app answered itself is charged like any other
answer. A `5xx` a handler **bailed out of** (its worker retired) pays the CPU its view spent up to the bailout that its `COST` frames did not already charge, read from the process (or, when the process cannot be read, the wall time the request was in flight), because its end report is not believed. A `5xx` a handler threw on (`bailed`, worker kept) is charged like any other answer.

While a save does not load, `blastit dev` answers a request for a view itself, with
status `500` and the error page. That `request` event has `outcome` `ok` and `status`
`500`: the answer is complete, and `status` carries the failure. No view is asked for
it, so its `cpu_ns` is `null` and nothing is charged.

Websocket close codes are not a field of any event. A socket the scheduler closes
`1013` ends with outcome `debt_cap` or `websocket_backlog`; the codes a Node websocket
receives are on the [Node websockets page](../frameworks/node/websockets.md).

A websocket is logged twice. A `websocket` event says the socket is open, once the client has its `101`. One `request` follows when it closes: `status` is the `101` it was answered with, and `duration_ms` runs from the upgrade's arrival to the close. An upgrade whose `101` never reached the client has no `websocket` event, and its one `request` has status `0`, which means no response status was sent. Its outcome is `client_gone` when the client went away first, or the reason the scheduler ended it (such as `view_died`).

In `pretty` the open line's method column reads `WS`, while the JSON `websocket` event's `method` stays the upgrade's own method (`GET`):

```console
<ts> INFO  websocket              WS /chat → app  open
```

## The three `boot` lines

Startup prints one `boot` event per phase, so a log with all three is readable on
its own.

* **`stage0`** — before anything can fail: the `seccomp` setting as read, the
  `privilege` mode (`root`, `capabilities`, or `unprivileged-dev` under
  `blastit dev`), the `bounding_set`, and the rootless `capabilities`. `preset`
  is always `null` here. Written in the format `BLASTIT_LOG_FORMAT` names — this
  line waits for the settings — or as JSON when the settings do not parse.
* **`config`** — as soon as the configuration parsed, before the manifest:
  `preset` in force (or `null`), `preset_settings` with the preset's own values,
  and `preset_overridden`, the names an explicit variable overrode.
* **`preload`** — what the app cost before the fork: `build` (the binary's
  version), `immortalize`, its `immortalize_reason` when skipped,
  `immortalize_ms`, and the memory the view-process cap came from — `mem_total`,
  `mem_used`, `max_view_processes`.

`ready` follows with `stage: "serving"`, the route count, the worker budget, and
the **names** of the output variables per proxy, never their values. `shutdown`
reports the phase (`drain`, `stopped`, or `<component>-died`) and why a component
went away.

## The `runtime` line

`runtime` is `info` (`component: "init"`), one line each time the entrypoint
resolves: at boot in `blastit dev` and in server mode, and in `blastit dev` again
after a `Blastfile` change that alters it, so the latest line names what is
serving. A resolved runtime is not a problem.

| `entrypoint` | Fields |
|---|---|
| `php` | `version` (`"8.5.4"`), `libphp` (the resolved path), `php_ini` (the file opened, or `null` when none is) |
| `python` | `version` (`"3.14.0"`), `environment` (the environment **actually serving**: an activated `$VIRTUAL_ENV` when its `pyvenv.cfg` makes it a venv — `dev`/`check` only — else the project `.venv`'s root, else the interpreter prefix) |
| `node` | `version` (`"22.11.0"`, without the `v`), `binary` (the `node` executable the boot runs, every link followed) |
| `static` | `entrypoint` only: no language runtime is loaded |

A field a row does not list is absent from the object, never `null`. Blastit
strips `PHPRC` and `PHP_INI_SCAN_DIR` from the view's environment, so `php_ini`
is the file actually opened. `pretty` prints the entrypoint and `version`, then
the entrypoint's own labelled field (`libphp`, `php.ini`, `environment` or `binary`), two spaces
apart; a `null` `php_ini` prints `php.ini none`, and `static` is followed by
`serving static assets only`. A `node` line reads, for example,
`node 22.11.0  binary /usr/bin/node`.

`runtime` is never `warn`. `warn` is a separate event, and it means something needs attention:

- `manifest.warning` for `unrestricted`, `egress any`, a `postgres` store that no view or trait reaches, an unused `trait`, or an `entrypoint php` that no view reaches.
- `manifest.warning` for a `raw` body: both shapes in `blastit dev`, and only the acknowledged `body raw unvalidated` in production.
- `manifest.warning` for a `blastit dev` save that leaves a PHP entry uncompilable or a Node app unloadable (`message` names the file or entry and the error).
- `dev.reload.unavailable`.

## What is never logged

**Query strings, header values, request and response bodies, and SQL parameter
values.** `path` is the routed `PATH_INFO`, without the query string. This is an
API guarantee: those fields cannot be expressed in the event model.

## Correlation

dbproxy never sees a request id, because the app opens its own database
connections. `sql.denied` carries the route and the view `pid`, which together
with `ts` line it up with `request` events.
