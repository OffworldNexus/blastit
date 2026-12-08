# Python (WSGI)

A Python app is one WSGI callable: `uv add blastit` adds the CLI and the server, and the app keeps
its own driver.

```mermaid
flowchart LR
    client(["client"]) --> ingress["ingress"]
    ingress --> sched["scheduler"]
    sched --> view["view · python<br/>shop.wsgi:application"]
    view -- "socket" --> dbproxy["dbproxy<br/>real credential"]
    dbproxy --> db[("PostgreSQL")]
```

## Install

Blastit is a Linux application server. `uv add --dev blastit` pins it in the project, and the
global `blastit` hands `dev`, `check`, `fmt` and `lsp` to that copy automatically. One `py3-none`
wheel covers every CPython 3.12+ on x86_64 and aarch64, glibc and musl; serving WSGI views needs
one of the CPython minors in the [install
table](../../install.md#one-package-per-language-version) on the host. Nothing is installed
outside the project, and nothing needs `sudo`.

## The Blastfile

```text title="Blastfile"
app "shop"

entrypoint python "shop.wsgi:application" {
    preload "shop.urls"
}

postgres $DATABASE_URL

view products GET "/products" {
    postgres {
        select products(id, name, price)
    }
}
```

`entrypoint python` names `module:attribute`, and `preload` imports each module once before the
workers fork — name the URLconf or the app module, never `settings`.

Grants nest inside the `view` that may run them, and views are tried in the order written, so
a specific pattern goes above a catch-all.

If the app's import raises, the boot is refused before the port opens in production and under
`blastit dev --no-reload`: `blastit` prints one line, `BLASTIT_APP (shop.wsgi:application): <the
interpreter's own error>`, and exits `1`, so nothing serves. With live reload on, `blastit dev`
keeps running. An app still loading when `BLASTIT_PROBE_TIMEOUT_MS` passes is refused at boot in
every mode, exit `1`, because the interpreter cannot answer a page from inside the import. The message:

```text
the Python app did not finish loading within 120000 ms (set by BLASTIT_PROBE_TIMEOUT_MS, in
milliseconds; 120000 by default), so it was stopped; raise BLASTIT_PROBE_TIMEOUT_MS if this
app needs longer to start
```

The same limit `entrypoint php` and `entrypoint node` use; a slow load that finishes in time is served.

!!! note "Under `blastit dev`"

    With live reload on, an import that raises at first boot does not stop the session, and
    neither does a save that makes the app raise or never finish loading. `blastit dev` warns
    once, and until a save loads, each request for a view answers `500` with a page headed "The
    app did not load", which repeats the refusal and says "save a fix to serve the app". The
    refusal names your innermost frame, `(<file>, line N)`, when there is one. The next save that
    loads is served (creating a missing module counts); each check logs one `reload.check` line.

    For an ordinary save the check runs while the views keep serving the last version that
    loaded, and nothing queues. Only a save made while an earlier reload is still draining is
    checked with the views stopped. Requests for the app wait in the queue. A pass answers each
    queued request `503` (`draining`, with `Retry-After`) and the new app serves. A refusal
    answers the error page. A request still waiting after `BLASTIT_QUEUE_TIMEOUT` gets `503`.

    A check runs again when a file the app loads changes while it runs, at most three times;
    after that the save is refused as "the Python app kept changing while it was checked".

## Static assets

A built front end is one mount beside the views: `static "/static" { root "staticfiles" }` serves
`collectstatic`'s output from the scheduler's own uid — no process, no interpreter — and
`immutable "/static/*"` keeps the hashed names for a year, because a trailing `/*` crosses `/`. The
mount is a directive like any other, so it lives in the file, not in the deployment
([Django](django.md#static-assets)).

## Learn the grants

`blastit dev --learn` writes the views and exact `query` lines the run exercised, including
new statements on existing views. For a suite, `blastit check --learn --dry-run` prints the
proposal and `blastit check --learn` writes newly discovered views with their statements.
`--learn` never writes `body`, `use` or `transactions`, so declare those yourself. Read `git diff`,
split a view whose paths need different grants, then run `blastit fmt`.

## Check in CI

`blastit check` runs `pytest -q` from the project root and fails on a statement the suite
reached that the file does not grant, on a grant the suite never used, on a view it never reached
and on a request no view matched. `--json` prints one finding per problem, each with a `fix.action`
([what each finding means](../../ci.md#what-it-fails-on)).

## Deploy

`blastit --preset digitalocean-paas` boots the same file under real uids and capabilities;
without root or the capability set it exits `1` and points at `blastit dev`
([deployments](../../deploy/index.md)).

## One view, one worker

Each view is its own sandbox with its own grants and its own worker process, so a hot or risky path
gets its own `view` above the catch-all. `prefork` forks that worker at boot instead of on its first
request.

## The DATABASE_URL your app receives { #bind-parameters-server-side }

The app reads a local Unix-socket URL in `DATABASE_URL` and never the credential: Blastit strips
every store input at the `execve` and renders the local value in its place. Parameters travel apart
from the statement text, so one template is one grant; an inlined literal has no stable text to
grant, and `--learn` refuses to write one.

A statement `check` reports as not granted is closed by pasting the `sql` in that `add_query`
finding into the view's `postgres` block. The reference has every
[grant directive](../../reference/blastfile.md#grants).

## Where next

[Django](django.md) · [Flask, SQLAlchemy and raw WSGI](flask.md) ·
[Static sites and SPAs](../static-and-spa.md).
