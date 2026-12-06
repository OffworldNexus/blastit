# How it works

Blastit is a Linux application server behind your cloud ingress: one Rust program that plays five
roles, and one sandbox per route. The specification is
[`ARCHITECTURE.md`](https://github.com/OffworldNexus/blastit/blob/develop/ARCHITECTURE.md).

## One program, five roles

| Component | uid | Holds |
|---|---|---|
| **init** | `0`, or the uid it was started as | the listen socket, the app (stage 1 only) |
| **http** | `UID_BASE + 1` | the listening TCP socket |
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

Solid arrows are data, dotted ones parenthood; `B` is `BLASTIT_UID_BASE`.
Internal traffic never uses TCP: only the PostgreSQL sockets are named, because
drivers need a path.

A route serves as many requests at once as the shared `BLASTIT_MAX_WORKERS` budget allows. A WSGI
view threads each request inside its own process; a PHP view runs each concurrent request in its own
process, because the host's NTS `libphp` runs one request per process
([settings](reference/settings.md#admission-and-threads)).

## A request

```mermaid
sequenceDiagram
    autonumber
    participant C as client
    participant H as http
    participant S as scheduler
    participant V as view
    participant D as dbproxy
    participant P as PostgreSQL

    C->>H: HTTP/1.1
    H->>S: REQ_HEAD …
    S->>S: match PATH_INFO → route (404 if none)
    opt no idle view process for this route
        S->>S: SPAWN via init
    end
    S->>V: REQ_HEAD
    V->>V: one worker turn — WSGI environ, or the PHP front controller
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

Three things are the whole design: routing happens before your code runs; the listener a connection
arrived on authorises it; and a denial is a PostgreSQL error the app sees, plus one log line.

A `static` mount answers without a view. The scheduler decodes the path
once at the head and either refuses it there (`400` malformed, `404` hidden) or
resolves it to a file: exact, a directory's `index`, or the mount's `fallback`. It
then serves the file itself, forwards the path to the app, or is a `404`. Reads
are 64 KiB chunks on the blocking pool, under one admission slot.

## Identity, not passwords

Under the sandboxed kernel `SO_PEERCRED` returns the *listener's* own
credentials, not the client's, but socket file permissions are enforced at
`connect()`. So init binds one listener per (route, proxy) in that view's private
directory:

```text
/run/blastit/views/<uid>/      0700, owned by the view uid
    .s.PGSQL.5432              0600, owned by the view uid (proxy "db")
```

A connection on a listener can only have come from its view's uid or from root,
and dbproxy cross-checks the kernel-attached `SCM_CREDENTIALS` of the packet
against the listener. So `DATABASE_URL` holds no password: the port selects the
proxy and `/proc/self/cwd` selects the view.

## Startup, and the `execve` barrier

No process *after* stage 0 may hold a real secret in its `environ` or `argv`.
Stage 0 reads them, hands them to dbproxy over a pipe, and `execve`s stage 1
without them — its own environment is replaced before any app or broker process
exists:

* dbproxy is `fork` + `execve`'d with an **empty** environment, so its own
  `/proc/<pid>/environ` is empty;
* stage 1 imports the app and forks the views, all of them secret-free;
* another uid *can* read `/proc/<pid>/environ` under the sandboxed kernel, which
  is why the barrier is an `execve` rather than a `fork`.

A new view process closes every fd it does not own, sets its rlimits and `umask`,
moves into its private directory, clears every capability set, drops to its own
uid, and installs its seccomp filter.

Production also judges the files a worker loads, and every symbolic link and folder on the paths it
hands a worker, before a listener binds. A link or folder owned by a uid other than root or init's own
stops the boot, so a `current -> releases/N` layout needs root's ownership on the link, the release and
the folders above it: [release layout](deploy/release-layout.md).

## The heap

The app — and CPython, for a WSGI view — is imported once, before any fork; every process shares
that memory copy-on-write:

* **immortalisation** — for a Python view, init writes CPython's immortal marker over the reference
  count of every reachable object, so an incref never dirties a chunk;
* **lazy spawning** and a cap on live view processes, derived from memory at boot
  and re-derived from what one costs on your app.

## Dev mode

`blastit dev` forks the same five roles from the same parent, with the same
`execve` barrier, the same per-route sockets and the same policy checks — all
under **your** uid, on `127.0.0.1`. The per-route sockets live in a private
runtime directory, so nothing is written into the project. Routing, the credential
swap and a denial are the real code paths, so a mistake shows up on localhost
instead of in production.

What it cannot do is the part that needs privilege. There is no uid boundary
between roles, so there is no sandbox between views; the banner says so, and
production `blastit` exits rather than serve that way.

## Keep reading

* [The security model](security.md) — the same machine, from the attacker's side.
* [Deployments](deploy/index.md) — the real uid and capability path.
