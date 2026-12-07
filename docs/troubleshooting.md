# Troubleshooting

Symptom → fix. Read the [`boot` and `sql.denied` events](reference/log-events.md); `blastit dev` prints them as readable lines already.

## It does not start

| Symptom | Fix |
|---|---|
| `init runs as uid … and is missing cap_…` | production, unprivileged: run `blastit dev` locally, or give the deployment the [capabilities](deploy/anything-else.md#root-or-rootless) |
| `BLASTIT_SECCOMP=0` | it removes the syscall and egress wall: the boot warns, and both presets abort the boot on it. Keep it at `1` |
| `./Blastfile: no such file or directory` | there is no `Blastfile` in this directory: `cd` to the project, or set `BLASTIT_MANIFEST` |
| `the file is not a regular file; Blastfile must be a plain file` | a FIFO, socket or device sits at that path: the boot stats before it opens, so it refuses instead of hanging. Replace it with a regular file, or point `BLASTIT_MANIFEST` at one |
| `BLASTIT_APP: the WSGI callable … is required`, or `must be \`module:attribute\`` | the file names no callable, or uses Django's dots: write `entrypoint python "module:attribute"` (`myshop.wsgi:application`), or set `BLASTIT_APP` |
| the boot names no usable `libphp` | install the distro's NTS package for a minor the [install table](install.md#one-package-per-language-version) lists (`apt install libphp-embed`, `apk add php84-embed`, `dnf install php-embedded`), or set `BLASTIT_LIBPHP` to the library's absolute path ([PHP install](frameworks/php/index.md#install)) |
| `libphp` is a ZTS build | the embedded SAPI must be **NTS**: install the distro's `…-embed` package rather than a thread-safe build, which exports no `php_version` for the shim to check |
| `no shared libpython for CPython 3.X` | the interpreter is installed but its shared library is not: `apt install libpython3.X` (Debian/Ubuntu), `apk add python3` (Alpine), `dnf install python3-libs` (Fedora/RHEL), or `uv python install 3.X` |
| `BLASTIT_PYTHON (…) is not an executable file` | the value names nothing runnable: unset it, or point it at an absolute `…/.venv/bin/python3` ([settings](reference/settings.md#backends)) |
| the boot says `CPython … is not supported for WSGI views` | a WSGI view needs a minor the boot lists as supported (the same list as the [install table](install.md#one-package-per-language-version)), even though `blastit check`, `fmt` and `fold` run on 3.12+. If `.python-version` or `requires-python` names the old minor (`uv init --app` writes `.python-version`), run `uv python install 3.15 && uv python pin 3.15 && uv venv --python 3.15 --clear && uv sync`, and set `requires-python` to `">=3.13"` when it names the old minor. Otherwise run `uv python install 3.15 && uv venv --python 3.15 --clear && uv sync`. `--clear` replaces the old `.venv`, and 3.15 is the newest stable release |
| `is free-threaded and cannot serve WSGI views` | reinstall the interpreter without `--free-threaded` (`uv python install cpython-3.15`) |
| `No module named '_blastit'` / a `cp3NN` tag | this package is incomplete: it ships no `blastit` binary | reinstall the wheel: `pip install --force-reinstall blastit` |
| `BLASTIT_FOO: …` | a variable that does not parse; the message names it |
| the log stops after `stage0` | the configuration did not parse, so stage 1 never ran |
| `config`, but no `preload` | the `Blastfile`, a store's variable or the db sockets: the message names it |
| `No module named 'app'` | not importable from Blastit's directory: start next to `app.py`, or install the project |
| an unknown keyword, a bad regex, a duplicate view | the `Blastfile`; the one-line message names the token |
| `body raw … without the acknowledgement` | the production boot refuses an unacknowledged `raw` view before it binds a listener: write `body raw unvalidated` ([view directives](reference/blastfile.md#view-directives)) |
| a store's variable is missing | its `$IDENT` names one the environment lacks |
| `is not a trusted proxy` | an entry is not an address or CIDR; a port is not a network |
| `carries file capabilities` | a rootless start used the shared interpreter: use a [dedicated copy](deploy/compose-traefik.md#rootless) |
| a directory `is not readable and traversable` | production only: a view uid cannot reach the interpreter, the stdlib or your project. Keep developing with `blastit dev`; for production, install Python under a world-readable prefix (`UV_PYTHON_INSTALL_DIR=/opt/uv-python` before `uv python install`) |
| `is writable by another uid` | a directory on the import path belongs to someone else: your route uids could plant a module. `chmod go-w` it, or start Blastit in the code tree |
| `is a symbolic link owned by uid N; only root or init's uid (X) may own it` | a link or folder on a deployed path belongs to another uid: as root, `chown -h root <link>` (a folder: `chown root <folder>`), then start again; [release layout](deploy/release-layout.md) |
| `is the uid the layout hands out` | the service uid collides with `BLASTIT_UID_BASE + 1…3` or a route's uid |
| `memory: … is above BLASTIT_MEM_HIGH_WATERMARK` | `blastit dev` stops rather than serve `503`s: the memory the kernel cannot reclaim is over the knob. Free memory, or raise `BLASTIT_MEM_HIGH_WATERMARK` |
| `no Node view shim (libblastit_node-x86_64-gnu.node) beside the blastit executable: install the blastit-node package (apt-get or dnf install blastit-node; it needs Node 22 or later) or the release archive, which both ship it; from a source checkout run make install` | install the `blastit-node` package or the release archive (releases after 0.2.1), or run `make install` from a source checkout. Every other Node refusal is on [Node troubleshooting](frameworks/node/troubleshooting.md) |

## The wrong `blastit` answers

| Symptom | Fix |
|---|---|
| `skipping local binary <path> (<reason>); continuing with the next candidate or the global binary` | the project's own `blastit` is not safe to run: another uid could have written it (`0775`/`0777`), it is owned by another uid, or a directory on the way to it is group/world-writable. The command continues with the next candidate, then the global binary — so the fix is the checkout (`chmod go-w` it, or turn off a shared `umask 002`), not the command |
| `refusing local handoff to <path>: …; set BLASTIT_NO_LOCAL_HANDOFF=1 to use the global blastit` | you named that path in `BLASTIT_BIN` and it is not safe to run: fix its owner and mode (and the directories above it), or set `BLASTIT_NO_LOCAL_HANDOFF=1` to run the global binary |

## A boot warning

| Symptom | Fix |
|---|---|
| `reload disabled` … `EPERM` (`dev.reload.unavailable`), cause `seccomp` | `fanotify_init` was refused and a seccomp filter is active, as Docker's default profile can make it: allow `fanotify_init` and `fanotify_mark` (for example `--security-opt seccomp=unconfined`), or run `blastit dev` on the host |
| `reload disabled` … `EPERM` with cause `capability` or no cause, or `EOPNOTSUPP` | `capability`: this kernel (< 5.13) needs `CAP_SYS_ADMIN` for the file-handle group, so add `--cap-add SYS_ADMIN`, or run on the host; no cause: run `blastit dev` on the host; `EOPNOTSUPP` (no file handles): bind-mount the project from the host. The server serves either way, and `blastit dev --no-reload` silences the warning |

## `blastit check` fails

| Symptom | Fix |
|---|---|
| a statement is not granted | add `query '<sql>'` to that view's `postgres` block, or rerun with `--learn` |
| a `query` squiggle I cannot place | a statement that does not parse is marked at its first token, with ``the statement does not parse; check it for a typo, a missing `FROM` or a stray `)` ``; otherwise the column counts from the line's first character (a `query` at 8 spaces puts its SQL at 16) and sits on the token you wrote, not the expanded text |
| a setup statement (`SELECT set_config(…)`, `SET …`, `SHOW …`) is not granted | it runs on whichever view opens the connection: one trait serves them all — `trait connection { postgres { … } }`, `use connection` in every view that connects ([traits](reference/blastfile.md#traits)) |
| a grant is never used, or a view is never exercised | delete the grant or the view, or add the test that reaches it |
| a view took a body and declares no `body` | write `body json`, `form`, `none`, or `raw unvalidated` |
| `blastit check` reports `raw_ingress` | the view declares `body raw` without `unvalidated`: acknowledge it knowingly, or pick `json` or `form` — the production boot refuses the same view |
| exit `2` | the `Blastfile` or the configuration did not load: the refusal is already on stderr, one line per problem — fix what it names |
| exit `3` and the suite failed | fix the suite: Blastit reports no audit for a run that never got there |
| pytest exits `5`, "no tests ran" | nothing was collected, so `blastit check` exits `3` with no audit: add a test, or bootstrap with `blastit dev --learn` |

## Requests do not arrive

| Symptom | Fix |
|---|---|
| no `ready` event | the boot stopped before serving; read the last event |
| the health check fails | `PORT` (default `8080`) or `BLASTIT_HEALTH_PATH` changed |
| nothing answers from another machine | `blastit dev` binds loopback: add `--host 0.0.0.0` **and** `BLASTIT_DEV_EXPOSE=1` |
| `--host` is refused | set `BLASTIT_DEV_EXPOSE=1` as the second acknowledgement; the boot line then names the address and your uid |
| `413` on an upload | the view has no `body` (declare `body json`, `form`, `none` or `raw unvalidated`), or the body is over `BLASTIT_MAX_BODY_BYTES` (`100 MiB` default): size the limit for the largest body × concurrent uploads |
| `503` (`Retry-After: 5`) on an upload | over 256 MiB of chunked bodies are in flight in this `blastit` process (not configurable): retry later. A `Content-Length` body to a `body raw` view is not counted |
| `408`, or no status at all | `408`: the body missed the 600 s body timeout (not configurable). No status: the body was silent for `BLASTIT_KEEPALIVE_TIMEOUT` (`75s`), and the connection is closed |
| `404`, and `"route": null` | no view matched: a quoted pattern matches the whole `PATH_INFO` |
| `404`, and the path looks right | an earlier view matched first; `rule` is the winner |
| `503` | the queue was full, or the wait timed out (`BLASTIT_QUEUE_SIZE`, `BLASTIT_QUEUE_TIMEOUT`); or a `blastit dev` save restarted the server while the request waited (body `draining`): retry |
| `504` | `BLASTIT_REQUEST_TIMEOUT`; the slot is held until the thread exits |
| `502` | a view process died or was recycled; the next request spawns one |

## Database errors

| Symptom | Fix |
|---|---|
| a `sql.denied` event | not granted to that route; [fix it](local.md#a-denial) |
| `No such file or directory` | no grant on that proxy, so no socket; with a grant, the app is not using Blastit's `DATABASE_URL` |
| `FATAL 28000` | the credentials did not match the listener: it arrived as another uid |
| `53300` | the upstream cap (`BLASTIT_PROXY_<NAME>_MAX_CONNECTIONS`) is reached |
| a `SAVEPOINT` refused | the view needs `transactions` in its `postgres` block |
| `DECLARE "_django_curs_…"` refused | a named cursor, new per request: turn server-side cursors off |
| everything is denied at once | the app inlines its parameters; [what an app must do](frameworks/python/index.md#bind-parameters-server-side) |
| the statement looks identical to the grant | `$1` compares as `$?`, whitespace collapses; a different column list misses |
| PostgreSQL rejects a statement the grant allows | run it as written, each `$?` as a value of that column's type and the trailing `, ...` dropped: `psql -c '<statement>'` |

## The app sees it differently

| Symptom | Fix |
|---|---|
| `REMOTE_ADDR` is the load balancer's | `BLASTIT_TRUSTED_PROXIES` does not name it; [measure it](deploy/index.md#measure-your-ingress) |
| `REMOTE_ADDR` is forged | the header read is one the ingress passes through; read another |
| `REMOTE_ADDR` carries a port | it is a bare IP; the peer's port is `REMOTE_PORT` |
| `request.is_secure()` is false behind TLS | `BLASTIT_TRUSTED_PROXIES` does not name the edge |
| a variable the app expected is gone | `BLASTIT_*`, the proxy inputs and `BLASTIT_ENV_STRIP` are removed |
| every request is a `500` naming an entry script | the file changed after the boot pinned it — `… changed since this boot recorded it …` then `restart blastit to run the file as it is now`: a save in place (or a restore) is not enough, restart Blastit so it records the file as it is now ([PHP](frameworks/php/index.md)) |

## Rootless and memory

| Symptom | Fix |
|---|---|
| `"privilege": "root"` when you meant rootless | the container or unit starts Blastit as uid 0 |
| `"bounding_set": "kept"` | the platform could not give `cap_setpcap`; the children hold nothing else |
| `permission denied` creating the runtime directory | mount a `tmpfs` owned by the service uid, or use `RuntimeDirectory=` |
| the container is OOM-killed | the view-process cap is too high: set `BLASTIT_MAX_VIEW_PROCESSES` or raise `BLASTIT_VIEW_MEM_ESTIMATE` |
| a `memory:` WARN, then it serves | the reading is above the `85%` default and you raised `BLASTIT_MEM_HIGH_WATERMARK` past it; the line names the knob, the measured value and the cache it left out. Free memory to quieten it |
| a view's first request is slower | a lazy view process forking: mark hot views `prefork` |

## The editor

| Symptom | Fix |
|---|---|
| the extension cannot find the server | set `lsp.blastit-lsp.binary.path` to the file, not its folder ([shapes](reference/cli.md#blastit-lsp)); `which blastit-lsp` (`where.exe blastit-lsp` on Windows) reads your shell's `PATH`, which may not be the one Zed captured at launch, so restart Zed after changing it; a Linux `blastit` at that path needs `"arguments": ["lsp"]` |
| it says there is no `blastit-lsp` for your OS and architecture, or the download fails | no asset for that pair ([the five](reference/cli.md#blastit-lsp)): use a supported machine, or run `cargo build -p blastit-lsp --release --locked` after the release that ships `blastit-lsp`, then point `binary.path` at `target/release/blastit-lsp` (needs `cargo`, `clang`, `libclang`; `LIBCLANG_PATH` on Windows); offline, unpack an asset by hand and point at it |

## Where next

* [Deployments](deploy/index.md) — the privilege and capability path a refusal points at.
* [Security model](security.md) — what a view compromise gets, and what it cannot.
* [CI/CD](ci.md) — the findings `blastit check` prints and the `fix:` that closes each one.
