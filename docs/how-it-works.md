# How it works

Blastit is a Linux application server behind your cloud ingress: one Rust program that plays five roles, and one sandbox per route. The specification is [`ARCHITECTURE.md`](https://github.com/OffworldNexus/blastit/blob/develop/ARCHITECTURE.md).

## One program, five roles

| Component | uid | Holds |
|---|---|---|
| **init** | `0`, or the uid it was started as | the listen socket, the app (stage 1 only) |
| **http** | `UID_BASE + 1` | the listening TCP socket, every client byte's parsing |
| **scheduler** | `UID_BASE + 2` | the routing table, the worker budget |
| **view** | `UID_BASE + 1000 + i` | nothing but its own channel; one or more per route, forked lazily |
| **dbproxy** | `UID_BASE + 3` | **the real credentials**, the query policy |

```mermaid
flowchart TB
    lb(["cloud ingress · TLS"])
    pg[("PostgreSQL")]
    subgraph container["container"]
        init["<b>init</b> · PID 1 · uid 0"]
        http["<b>http</b> · uid B+1"]
        sched["<b>scheduler</b> · uid B+2"]
        v0["<b>view</b> · one or more per route · uid B+1000+i"]
        dbproxy["<b>dbproxy</b> · uid B+3"]
    end

    lb -- "TCP $PORT" --> http
    http <-- "http.chan" --> sched
    sched <-- "ctl.chan" --> init
    sched <-- "view.chan" --> v0
    v0 -- "its own socket" --> dbproxy
    dbproxy -- "TCP + TLS, real role" --> pg
    init -. "fork" .-> http
    init -. "fork" .-> sched
    init -. "fork" .-> v0
    init -. "fork + execve, empty env" .-> dbproxy
```

Solid arrows are data, dotted ones parenthood; `B` is `BLASTIT_UID_BASE`. Internal traffic never uses TCP: only the PostgreSQL sockets are named, because drivers need a path.

A route serves as many requests at once as the shared `BLASTIT_MAX_WORKERS` budget allows. A WSGI view threads each request inside its own process; a PHP view runs each concurrent request in its own process, because the host's NTS `libphp` runs one request per process ([settings](reference/settings.md#admission-and-threads)). A Node view multiplexes its requests over one `view.chan` by request id, and runs its bootstrap and shim from sealed in-memory copies.

## A request

```mermaid
sequenceDiagram
    participant C as client
    participant H as http
    participant S as scheduler
    participant V as view
    participant D as dbproxy
    participant P as PostgreSQL
    C->>H: HTTP/1.1
    H->>S: REQ_HEAD …
    S->>S: match PATH_INFO → route (404 if none)
    S->>V: SPAWN via init if no idle view, then REQ_HEAD
    V->>V: one worker turn: WSGI environ, PHP front controller or Node handler
    V->>D: connect to its own socket
    D->>D: which listener, which uid → its allowlist
    loop every statement
        V->>D: Parse / Bind / Execute
        alt granted to the route
            D->>P: forward, real role over TLS
        else not allowed
            D-->>V: 42501, never sent upstream, and sql.denied
        end
    end
    V->>S: RESP_HEAD …
    H->>C: encoded HTTP/1.1
    V->>S: DONE — the worker slot is released
```

Three things are the whole design: routing happens before your code runs; the listener a connection arrived on authorises it; and a denial is a PostgreSQL error the app sees, plus one log line. A `static` mount answers without a view: the scheduler decodes the path once and refuses it (`400`, `404`) or resolves it to a file, reading 64 KiB chunks on the blocking pool under one admission slot.

## Identity, not passwords

Under the sandboxed kernel `SO_PEERCRED` returns the *listener's* credentials, not the client's, but socket file permissions are enforced at `connect()`. So init binds one listener per (route, proxy) in that view's private directory:

```text
/run/blastit/views/<uid>/      0700, owned by the view uid
    .s.PGSQL.5432              0600, owned by the view uid (proxy "db")
```

A connection on a listener can only have come from its view's uid or from root, and dbproxy cross-checks the kernel-attached `SCM_CREDENTIALS` against the listener. So `DATABASE_URL` holds no password: the port selects the proxy and `/proc/self/cwd` selects the view.

## Startup, and the `execve` barrier

No process *after* stage 0 may hold a real secret in its `environ` or `argv`. Stage 0 hands the secrets to dbproxy over a pipe and `execve`s stage 1 without them. dbproxy is `fork` + `execve`'d with an **empty** environment; stage 1 imports the app and forks the views, all secret-free. A new view closes every fd it does not own, sets its rlimits and `umask`, moves into its private directory, clears every capability set, drops to its own uid, and installs its seccomp filter.

Production also judges the files a worker loads, and every symbolic link and folder on their paths, before a listener binds. A link or folder owned by a uid other than root or init's own stops the boot, so a `current -> releases/N` layout needs root's ownership on the link, the release and the folders above it: [release layout](deploy/release-layout.md).

## The heap

The app — and CPython, for a WSGI view — is imported once, before any fork, and every process shares that memory copy-on-write. For a Python view, init writes CPython's immortal marker over the reference count of every reachable object, so an incref never dirties a chunk. Live view processes are capped, and the cap is derived from memory at boot.

## Dev mode

`blastit dev` forks the same five roles from the same parent, with the same `execve` barrier, the same per-route sockets and the same policy checks — all under **your** uid, on `127.0.0.1`. The sockets live in a private runtime directory, so nothing is written into the project, and routing, the credential swap and a denial are the real code paths.

What it cannot do is the part that needs privilege: with no uid boundary between roles, there is no sandbox between views. The banner says so, and production `blastit` exits rather than serve that way.

## Keep reading

* [The security model](security.md) — the same machine, from the attacker's side.
* [Deployments](deploy/index.md) — the real uid and capability path.
* [Node (your own server)](frameworks/node/index.md) — the Node view's request path and its build.
