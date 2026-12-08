# Settings

Everything is environment variables, plus the `Blastfile`. A set `BLASTIT_*` variable wins over the
`Blastfile` and over a preset, even when empty, and `PORT` counts the same. `--preset` is a flag;
`--port` belongs to `blastit dev`. One binary reads them: the `blastit` on `PATH`, whether it came
from a package, the release archive, or a `uv add --dev blastit` pin in the project.

## The app and the file

| Setting | Default | What it does |
|---|---|---|
| `BLASTIT_APP` | the `Blastfile`'s `entrypoint python` | the WSGI callable, `module:attribute`; required for Python views when `entrypoint python` is omitted |
| `BLASTIT_PRELOAD` | the `Blastfile`'s `preload` | modules imported before the fork, comma-separated |
| `BLASTIT_MANIFEST` | `./Blastfile` | the file Blastit reads |
| `BLASTIT_SCRIPT_NAME` | — | mount prefix stripped before routing; the app sees `SCRIPT_NAME` |
| `BLASTIT_WARMUP` | — | an optional `module:callable` run before the fork, for an expensive first use |
| `BLASTIT_ENV_STRIP` | — | extra variables hidden from the app, comma-separated |

`app`, `preload`, `BLASTIT_APP`, `BLASTIT_WARMUP` and `BLASTIT_PRELOAD` must be
importable in Blastit's own environment: the project's virtualenv. Blastit reads
the process environment only; `set -a; . ./.env; set +a` before `blastit dev` loads a file.

## Backends

| Setting | Default | What it does |
|---|---|---|
| `BLASTIT_LIBPHP` | the distro package's library | names the NTS `libphp` to embed for `entrypoint php` |
| `BLASTIT_PYTHON` | the project `.venv`'s interpreter | the CPython minor that serves WSGI views (the [install table](../install.md#one-package-per-language-version) lists them): an **absolute** path to an executable file. `dev` and `check` also accept the activated `$VIRTUAL_ENV` and `PATH`; `serve` reads only absolute overrides |
| `BLASTIT_NODE` | production: the first `node` in `/usr/local/bin` or `/usr/bin`; `dev` and `check`: the first on `PATH` | the Node binary a `node` view runs, Node 22 or later. Set, it is the only candidate: a binary that is not executable, or is older, is refused by name |
| `BLASTIT_PHP_SHIM_DIR` | — | the directory searched first for the `libblastit_php*.so` shims; `dev` and `check` only, a production boot never reads it |
| `BLASTIT_PY_SHIM_DIR` | — | the directory searched first for the `libblastit_py3<minor>-<arch>-<libc>.so` shim; `dev` only; `check` and a production boot never read it |

## Port and health

| Setting | Default | What it does |
|---|---|---|
| `PORT` | `8080` | the port init binds on `0.0.0.0`; most platforms set it, and `blastit dev --port` overrides it |
| `SERVER_PORT` | `= PORT` | the port the app is told the server runs on, when a load balancer's differs |
| `BLASTIT_HEALTH_PATH` | `/_blastit/health` | answered by the scheduler itself, without a view process |
| `BLASTIT_BACKLOG` | `1024` | the TCP listen backlog |
| `BLASTIT_DEV_EXPOSE` | — | `1` is the second acknowledgement `blastit dev --host` needs before it binds a non-loopback address |
| `BLASTIT_NO_LOCAL_HANDOFF` | — | any value but `0`/empty stops `dev`, `check`, `fmt` and `lsp` from handing off to the project's own `blastit` |
| `BLASTIT_BIN` | — | the project `blastit` you name yourself: probed last, after `.venv`, `vendor` and `node_modules`, and unlike those a failure is a refusal (`1`), not a skip |

The health path takes no worker slot: traffic cannot starve a health check.

## Logs

| Setting | Default | What it does |
|---|---|---|
| `BLASTIT_LOG_FORMAT` | `json` | `json` (one event per line) or `pretty` (coloured, for humans); `blastit dev` and `blastit check` default to `pretty`. The boot's first lines wait for it, and a boot whose settings do not parse prints them as JSON |
| `BLASTIT_LOG_LEVEL` | `info` | the minimum level printed. The banner and phase lines are `info` rows, so a higher level hides them too |

In server mode stdout is the only output, one event per line. The one exception
is `blastit check --json`: exactly one JSON document on stdout, everything else
on stderr, and exit `2` leaves stdout empty. See [log events](log-events.md).

## Privileges and the uid layout

| Setting | Default | What it does |
|---|---|---|
| `BLASTIT_UID_BASE` | `20000` | the uid layout's base: `+1` http, `+2` scheduler, `+3` dbproxy, `+1000+i` for route *i* |
| `BLASTIT_SECCOMP` | `1` | the per-role seccomp filters, the only syscall and egress wall. `0` removes it: honoured only with a loud `boot` warning, and both presets abort the boot on it |
| `BLASTIT_EXEC` | — | standalone installs only: the capability-free copy of the binary that dbproxy runs |

The privilege mode has no variable: the `boot` event reports it — `root`,
`capabilities`, or `unprivileged-dev` under `blastit dev`. Production refuses to
start without root or the capability set above, or without seccomp; `blastit dev`
needs none of them and says so in its banner.

## Admission and threads

| Setting | Default | What it does |
|---|---|---|
| `BLASTIT_MAX_WORKERS` | `16` | live request slots across every view; keep it under the database connection limit |
| `BLASTIT_VIEW_MAX_WORKERS` | `= MAX_WORKERS` | sizes one view process (and its `RLIMIT_NPROC`); adds no concurrent requests to a pooled route |
| `BLASTIT_QUEUE_SIZE` | `256` | the bounded admission queue; beyond it the answer is `503` |
| `BLASTIT_QUEUE_TIMEOUT` | `10s` | how long a request may wait for a worker before `503`; while a route's first view is still starting, the larger of this and `BLASTIT_REQUEST_TIMEOUT` (production refuses a view not ready by then; `blastit dev` has no bound, so the first request waits for the app's start-up or compile) |
| `BLASTIT_PROBE_TIMEOUT_MS` | `120000` | the time in milliseconds that a PHP, Node or Python app's start-up may take (default 120 s, i.e. 120000); an app that does not finish loading in that time is refused with a message that names this setting |
| `BLASTIT_REQUEST_TIMEOUT` | `30s` | how long before the client gets a `504` |
| `BLASTIT_STUCK_THREADS` | `4` | overdue threads before a view process is recycled |

## Fair queuing

`BLASTIT_FAIR_QUEUING=1` orders the admission queue by surplus round-robin (SRR)
across two levels of flows instead of by arrival. `0` is plain FIFO: the quantum
and the debt cap no longer order or cut the queue, but `BLASTIT_FQ_DEBT_TTL` and
`BLASTIT_FQ_MAX_DEBT` still decide when a production view that holds CPU no request
paid for is recycled. The cost a request charges its flow is the CPU its view
reported, never its wall time. With it on, a Node websocket whose flow sits at its
debt cap while another request waits closes `1013`
([Node websockets](../frameworks/node/websockets.md)).
[Fair queuing](../deploy/fair-queuing.md) turns it on safely.

| Setting | Default | What it does |
|---|---|---|
| `BLASTIT_FAIR_QUEUING` | `off` | `1` or `on` to enable |
| `BLASTIT_FQ_QUANTUM` | `20ms` | what a flow gains at each of its turns, the most it may spend before it waits; shorter than `1ms` is read as `1ms`, and one below `BLASTIT_FQ_MAX_DEBT`/10000 is raised to that (warned at boot) |
| `BLASTIT_FQ_MAX_DEBT` | `5s` | how far below zero a balance may go; debt beyond it is forgiven |
| `BLASTIT_FQ_DEBT_TTL` | `30s` | how long an idle flow in debt is remembered; shorter than `1s` is read as `1s` |

## HTTP

| Setting | Default | What it does |
|---|---|---|
| `BLASTIT_MAX_HEADER_BYTES` | `64 KiB` | the largest request head blastit accepts |
| `BLASTIT_MAX_BODY_BYTES` | `100 MiB` | the largest request body; a chunked body is held in memory up to it and refused with `413` beyond it |
| `BLASTIT_HEADER_TIMEOUT` | `10s` | how long the head may take to arrive (slowloris) |
| `BLASTIT_KEEPALIVE_TIMEOUT` | `75s` | idle time on a kept-alive connection, above a load balancer's. A Node view's idle websocket is closed `1001` after it: only a message, or a pong that answers a ping the view sent, resets the clock |
| `BLASTIT_MAX_CONNECTIONS` | `1024` | client connections served at once |
| `BLASTIT_FRAME_MAX` | `1 MiB` | the largest internal frame; larger bodies travel in several |

How the body limit applies, by framing and by view:

- A `Content-Length` body to a `body raw` view streams and is never held.
- A `json` or `form` body is buffered by the scheduler up to the same limit, as before.
- A chunked body is held by the front end up to the limit, and refused with `413` beyond it, even at a view or mount that takes no body.
- All chunked bodies of one `blastit` process share 256 MiB (not configurable). A chunk that would take them past that gets `503` with `Retry-After: 5`.

Size the limit so the largest body × concurrent uploads fits container memory.

No TLS or HTTP/2: a load balancer terminates TLS. An `Upgrade` that is not a websocket
handshake gets `501`. A websocket handshake goes to its view. A Node view with an `upgrade`
export takes it, and a Node view without one answers `403`. A WSGI or PHP view answers `501`,
and a path no view matches answers `404`, static files included
([Node websockets](../frameworks/node/websockets.md)).

## View process lifecycle and memory

| Setting | Default | What it does |
|---|---|---|
| `BLASTIT_VIEW_SPAWN` | `lazy` | `lazy` or `eager`; `prefork` overrides it per route |
| `BLASTIT_MAX_VIEW_PROCESSES` | derived from memory | the live view-process cap, with LRU retirement |
| `BLASTIT_VIEW_MEM_ESTIMATE` | `32 MiB` | the expected cost of one view process; the cap's starting divisor |
| `BLASTIT_MEM_HIGH_WATERMARK` | `85%` | of `total`, the smaller of `MemTotal` and the cgroup limit; the non-reclaimable reading (page cache and reclaimable slab left out) is compared against it. `blastit dev` refuses a boot above it and warns once above the `85%` default; one idle view process per check is retired |
| `BLASTIT_VIEW_IDLE_TIMEOUT` | `600s` | retire a view process idle this long |
| `BLASTIT_VIEW_MAX_REQUESTS` | `0` (off) | retire a view process after this many requests |
| `BLASTIT_IMMORTALIZE` | `auto` | `auto`, `1` or `0`: mark the preloaded heap immortal before the fork |

Sizing the cap: [memory and process caps](../deploy/anything-else.md#memory-and-process-caps).

## Timeouts and shutdown

| Setting | Default | What it does |
|---|---|---|
| `BLASTIT_GRACEFUL_TIMEOUT` | `25s` | `SIGTERM`: http finishes in-flight requests this long, then `SIGTERM` → `SIGKILL`; open websockets are closed `1001` first |

## Client address

| Setting | Default | What it does |
|---|---|---|
| `BLASTIT_CLIENT_IP_HEADER` | `x-forwarded-for` | the header the client address is read from, from a trusted peer only |
| `BLASTIT_TRUSTED_PROXIES` | `127.0.0.1,::1` | peers whose client-IP header is believable: addresses, CIDR or `*`; a port is an error |
| `BLASTIT_TRUST_FORWARDED` | — | refused at boot, in every mode; use `BLASTIT_TRUSTED_PROXIES` (`1` meant `*`, `0` an empty list) |

`wsgi.url_scheme` follows the same trust decision: `X-Forwarded-Proto` is read
only from a trusted peer, only its last value, and only if it is exactly `http`
or `https`. Both bundled ingresses overwrite it, so a client cannot choose it.
For a chain header, `*` trusts every peer and takes the **rightmost** entry —
what the closest hop added. Naming a network instead compares entries from the
right, and a list that contains every entry falls back to the leftmost, which the
client invented. That is why both presets use `*` and publish no port.

## Proxies

| Setting | Default | What it does |
|---|---|---|
| `BLASTIT_PROXY_<NAME>_MAX_CONNECTIONS` | `= MAX_WORKERS` | upstream connection cap of proxy `<NAME>`, upper-cased: `BLASTIT_PROXY_DB_MAX_CONNECTIONS` |

A store's URL, or its split slots, live in the
[`Blastfile`](blastfile.md#stores).

## Behind a connection pooler

`BLASTIT_PROXY_<NAME>_MAX_CONNECTIONS` is **per instance**: keep it at the worker
count and let the pool accept `workers × instances` clients (`MAX_CLIENT_CONN`,
100 by default) while it keeps `DEFAULT_POOL_SIZE` (20) server connections. A
managed pool's `size` is its *minimum*; its maximum follows the cluster's RAM
(about 25 connections per GB, 3 reserved), so raise the plan when the pool's
`size` approaches that.

A transaction pool keeps no session state: `SET` and `set_config` do not survive
it. Set the session zone on the role (`ALTER ROLE app SET timezone = 'UTC'`) and
read it back on the **direct** port as the app's own role — a pool's open
backends keep the zone they logged in with until they are recycled
(`server_lifetime`, one hour by default), so restart the pooler after changing
the role ([the rule](../deploy/index.md#pooler)).

Django's PostgreSQL backend sends no prepared statements
(`prepare_threshold=None`). A raw psycopg 3 client prepares after five
executions: `max_prepared_statements` on PgBouncer ≥ 1.22 with libpq ≥ 17 rewrites
them, or connect with `prepare_threshold=None`.

`ca_cert` is a PEM bundle for the upstream TLS leg. It only matters when the URL
asks for verification (`sslmode=verify-full`), and through a pooler it validates
the pooler's certificate, not the origin.

## Presets

| Setting | Default | What it does |
|---|---|---|
| `BLASTIT_PRESET` | — | a named set of defaults, such as `digitalocean-paas` |

`--preset NAME` wins over `BLASTIT_PRESET`; an unknown name lists the presets
and exits.

## Not settings, but worth reading

| Name | Where | Meaning |
|---|---|---|
| `blastit.route` | `environ` | the route's name, added to every WSGI request for logging |
| `REMOTE_ADDR` | `environ` | a bare client IP; the peer's port is in `REMOTE_PORT` |
| `BLASTIT_*` | the app's environment | all of them are stripped before the app runs |
