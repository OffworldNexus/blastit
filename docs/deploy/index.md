# Deployments

Your cloud ingress terminates TLS and HTTP/2 and forwards plain HTTP/1.1. Blastit is the **Linux
application server behind it**: one container, one sandbox per route, and no database credential in
the app.

## What you are deploying

**One container.** `blastit` is PID 1 and your app runs inside it: one view process per route
namespace, forked from `blastit` on demand, under that route's uid. One image serves every
interface — Python, PHP, Node and static — because one binary does.

**Blastit's ingress role is the app's front door.** It takes the connection and decodes the body,
the scheduler admits the request and owns the worker budget, and only then does the view run your
code.

**Credentials never enter your app's memory.** Each route gets its own socket to `dbproxy`, which
holds the real role, the password and the allowlist of what the route may run. Your app's
`DATABASE_URL` points at a local socket, not at the database.

**Five interfaces, one file.** `entrypoint python` runs a WSGI callable, and `entrypoint php` runs a front
controller on the host's embedded NTS `libphp` (one shim per minor the [install
table](../install.md#one-package-per-language-version) lists). `entrypoint vite` serves a Vite project and
`entrypoint node` a server module you name. A `static` mount serves a built front end with no interpreter
at all ([frameworks](../frameworks/index.md)).

## Node apps

A Node app ships a prebuilt handler: your build writes `dist/server/handler.mjs` before the image is
made, and production never builds it. The image needs Node 22 or later (22, 24 and 26 are the
supported lines), with `node` owned by root in `/usr/local/bin` or `/usr/bin`. [Node in
production](../frameworks/node/production.md) gives the boot order. [Node views and ownership
rules](../frameworks/node/security.md) lists what root must own and each refusal, and [Anywhere
else](anything-else.md#node-view) has the image steps.

## A pooler in front of the database { #pooler }

A pool keeps a small set of server connections and shares them: sixteen workers per instance take
most of a 1 GB cluster's ~22 backends, and a second instance would exhaust them. A pool is a
deployment concern, never a `Blastfile` directive: the file names the store's URL and nothing about
how many connections the platform puts in front of it. So there are two URLs, and swapping them is
the failure this page is about — only the app's `DATABASE_URL` names the pool, while migrations and
grants name the database on its direct port, as a role of their own, because DDL and session state
do not survive transaction pooling. Sizing and the session zone:
[the pooler](anything-else.md#pooler).

## The topology

```mermaid
flowchart TB
    client(["client"])
    edge["cloud ingress · TLS, HTTP/2"]
    subgraph box["one container"]
        ingress["ingress · validates"]
        sched["scheduler · fair queue"]
        view["view · one uid per route"]
        dbproxy["dbproxy · credentials"]
    end
    migrate["migrations · own role"]
    pooler["PgBouncer"]
    db[("PostgreSQL")]

    client --> edge --> ingress --> sched --> view
    view -- "socket" --> dbproxy
    dbproxy -- "TCP + TLS" --> pooler --> db
    migrate -. "direct, no pool" .-> db
```

The cloud ingress forwards plain HTTP/1.1 to Blastit on `PORT`; a view dials no TCP socket unless its
route sets `egress any`, and only `dbproxy` reaches the database — through the pool when one is
named.

## Fair queuing is part of the model

The scheduler, not the framework, decides what runs next. Every request is charged the CPU it
actually cost, and the queue is ordered by client flow instead of by arrival — so one client cannot
starve the rest: a scraper's export burst queues behind other people's landing pages. A full queue
answers `503` with `Retry-After`. Both presets turn it on; [fair queuing](fair-queuing.md) has the
flows and knobs.

## The choices you make

| Choice | The options | Decided in |
|---|---|---|
| Preset or by hand | `digitalocean-paas`, `compose-traefik`, or your platform's own values | [App Platform](digitalocean-paas.md) · [Compose](compose-traefik.md) · [anywhere else](anything-else.md) |
| Root or capabilities | the container starts as root, or a dedicated uid carries the capability set | [root or rootless](anything-else.md#root-or-rootless) |
| Pooler or direct | a pool in transaction mode, session mode for prepared statements, advisory locks or `LISTEN`, or workers straight to the database | [the pooler](anything-else.md#pooler) |
| How peers reach the port | publish nothing and trust every peer, or name the addresses your ingress connects from | [client address](anything-else.md#client-ip-header) |
| Where migrations run | a job or step outside Blastit, as its own role, on the database's direct URL | [migrations](anything-else.md#migrations) |
| Where TLS ends | at the cloud ingress, which terminates it, sets `X-Forwarded-Proto` and forwards HTTP/1.1 | [edge and TLS](anything-else.md#edge-and-tls) |

A preset is defaults, not a mode: any `BLASTIT_*` you set wins, even an empty
one, and the deploy files choose it with `BLASTIT_PRESET`.

## Verify the client address { #measure-your-ingress }

Fair queuing, `remote_addr` and every log line key on it, and a preset can only
guess which header your edge writes. After the first deploy, forge one and read
`remote_addr` back: [the check and the lever](anything-else.md#client-ip-header).

## Where next

- [DigitalOcean App Platform](digitalocean-paas.md): root, a managed cluster and pool, `do-connecting-ip`.
- [Docker Compose behind Traefik](compose-traefik.md): capabilities, PgBouncer, `X-Forwarded-For`.
- [Anywhere else](anything-else.md): every lever, plus Docker, systemd and Kubernetes.
- [Release layout](release-layout.md): a `current` symlink, and the owner and mode production needs.
- [Fair queuing](fair-queuing.md): what happens to a burst under load.
- [Node in production](../frameworks/node/production.md): the prebuilt handler, Node 22 or later, and the shim.
- [Node ownership rules](../frameworks/node/security.md): what root must own, and each refusal sentence.
