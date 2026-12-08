# Frameworks

Blastit starts your app through one of five interfaces, and all five share the same `Blastfile`,
the same trust boundary and the same CLI. Pick the interface, then read only what your framework
changes.

```mermaid
flowchart LR
    client(["client"]) --> ingress["ingress"]
    ingress --> sched["scheduler"]
    sched --> py["view · python<br/>WSGI callable"]
    sched --> php["view · php<br/>public/index.php"]
    sched --> vite["view · node<br/>Vite project"]
    sched --> node["view · node<br/>your server file"]
    sched --> mounts["static mount<br/>scheduler's uid"]
    py -- "socket" --> dbproxy["dbproxy"]
    php -- "socket" --> dbproxy
    vite -- "socket" --> dbproxy
    node -- "socket" --> dbproxy
    dbproxy --> db[("PostgreSQL")]
```

`entrypoint` is declared once, at the top level of the file, and every view below it is identical:
its own process, its own uid, its own grants. Two things change per runtime — what the entrypoint
names and which files it may read.

## Pick your runtime

- **Python (WSGI)**: `entrypoint python "module:attr"`. Needs `blastit` and one CPython minor from the [install table](../install.md#one-package-per-language-version). Pages: [Connector](python/index.md) · [Django](python/django.md) · [Flask, SQLAlchemy and raw WSGI](python/flask.md)
- **PHP (PSR-7/PSR-15, front controller)**: `entrypoint php "public/index.php"`, on the host's NTS `libphp` (one shim per minor the [install table](../install.md#one-package-per-language-version) lists). Needs `blastit` and `libphp`. Pages: [Connector](php/index.md) · [Symfony](php/symfony.md) · [Laravel](php/laravel.md)
- **Vite & SvelteKit**: `entrypoint vite` for a Vite project. Needs `blastit` and Node 22 or later (tested on 22, 24 and 26; [install](../install.md#node-views)). Pages: [Vite & SvelteKit](vite/index.md)
- **Node (your own server)**: `entrypoint node "<file>"` for a server file you name. Needs `blastit` and Node 22 or later (tested on 22, 24 and 26; [install](../install.md#node-views)). Pages: [Node (your own server)](node/index.md)
- **Static & SPA**: `static "/"` with a `root`, and no `entrypoint`. Needs `blastit` only. Pages: [Static sites and SPAs](static-and-spa.md)

## What each interface answers

**Python and PHP**

| Capability | Python (WSGI) | PHP (PSR-7/PSR-15) |
|---|---|---|
| What starts | the WSGI callable `entrypoint python` names | the front controller, in the embedded NTS `libphp` |
| Routing | your app's own WSGI routing | the front controller's router |
| Static assets | `static "/static"` with `root "staticfiles"`, beside the views | `static "/"` with `root "public"`; `.php` sources are `404` |
| PostgreSQL | `postgres $DATABASE_URL`, grants per view | the same store, or a split `DB_*` block |
| A request body | `body json`, `form`, `none` or `raw unvalidated` on the view | the same directive on the view |
| Filling the grants | `blastit check --learn` | `blastit dev --learn`, then `blastit fmt` |
| CI gate | `blastit check` runs `pytest` and the audit | `blastit fmt --check` plus an HTTP smoke run |
| Production | `blastit --preset …` under real uids | `blastit --preset …` |

**Vite, Node and static**

| Capability | Vite & SvelteKit | Node (your own server) |
|---|---|---|
| What starts | Vite in the Node view under `blastit dev`; the built folder or server module in production | the handler `entrypoint node` names, in its own process |
| Routing | Vite under `blastit dev`; in production, the built files, then `index.html` | the app's own |
| Static assets | `public/` under `blastit dev`; `dist/` as one mount at `/` in production | `static "/"` with `root "dist/client"` |
| PostgreSQL | `postgres $DATABASE_URL`, grants per view | `postgres $DATABASE_URL`, grants per view |
| A request body | no `body` (default `body none`) answers `413` | raw bytes; no `body` answers `413` |
| Filling the grants | `blastit dev --learn` | `blastit dev --learn` |
| CI gate | `blastit fmt --check` and an HTTP smoke run; `blastit check` runs no suite ([CLI](../reference/cli-check.md#blastit-check)) | `blastit fmt --check` and an HTTP smoke run; `blastit check` runs the Node gate ([CLI](../reference/cli-check.md#blastit-check)) |
| Production | `blastit --preset …`; serves the build, never builds | `blastit --preset …` with a prebuilt handler |

The static interface has the same rows, in a list:

- **What starts:** nothing: the scheduler reads files.
- **Routing:** exact file, a directory's `index`, then `fallback`.
- **Static assets:** the mount is the whole app.
- **PostgreSQL:** none: a mount reads no store.
- **A request body:** a `GET` carrying a body is `413`.
- **Filling the grants:** nothing to learn.
- **CI gate:** `blastit check` audits every `root`.
- **Production:** `blastit --preset …`.

!!! note "`--learn` covers what the audit cannot"

    Python's `check` observes real requests and closes the gaps itself. For PHP it is one
    `blastit dev --learn` pass that writes the views and their exact `query` lines: send every
    route, stop with ++ctrl+c++, then read `git diff` ([the workflow](php/index.md#dev-reloads-and-grants)).

## Where next

* [Python (WSGI)](python/index.md) · [PHP](php/index.md) · [Vite & SvelteKit](vite/index.md) · [Node (your own server)](node/index.md) · [Static & SPA](static-and-spa.md)
* [Deployments](../deploy/index.md) · [CI/CD](../ci.md) · [The Blastfile](../blastfile.md)
