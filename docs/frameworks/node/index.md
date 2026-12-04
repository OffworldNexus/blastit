# Vite & Node

Vite & Node runs beside the Python (WSGI) and PHP interfaces: the browser build is a static mount, and the Node handler is one entrypoint behind one `Blastfile`.

```console
$ npm install             # your Vite project, no root
$ blastit dev             # the Blastfile on http://127.0.0.1:8080
$ blastit dev --learn     # send every route, Ctrl-C, then read git diff
```

!!! warning "One uid, not a sandbox"

    Every view shares your uid here, so any process you start can read `.env`. Use a
    throwaway database, never production data; `--host` needs `BLASTIT_DEV_EXPOSE=1`.

`npm run dev` stays the Vite loop: hot reload, your browser, your port. This one proxy line sends `/api` to the views on `blastit dev`:

```ts title="vite.config.ts"
export default {
  server: { proxy: { "/api": "http://127.0.0.1:8080" } },
};
```

## The Blastfile

The `static` mount answers every file under `dist/client`. The handler answers every other path, and each view holds its own grant. Export `DATABASE_URL` before `blastit dev`: blastit reads the process environment only.

```text title="Blastfile"
app "shop"

entrypoint node "dist/server/handler.mjs"

postgres $DATABASE_URL

static "/" {
    root "dist/client"
    immutable "/assets/*"
}

view api POST "/api/*" {
    body json
    postgres {
        insert orders(customer_id, total)
    }
}

view page GET "/*" {
    postgres {
        select products(id, name, price)
    }
}
```

`entrypoint` is declared once, at the top level, and every view reaches that handler. The static mount has no `fallback`, so a deep URL renders on the server. `api` sits above the catch-all, because the first match wins.

```mermaid
flowchart LR
    sched["scheduler"] --> mount["static mount<br/>dist/client"]
    sched --> api["view api"]
    sched --> page["view page<br/>node handler"]
    api --> dbproxy["dbproxy"] --> db[("PostgreSQL")]
    page --> dbproxy
```

A statement a view is not granted fails with `42501`, and the other views are untouched. Egress is closed by default: a view opens no TCP connection until it declares `egress any`, which warns at boot.

## Deploy

Your framework's build writes `dist/client` and `dist/server`. The framework's own Node adapter is the handler, with no Blastit plugin.

```console
$ npm run build
$ blastit serve --backend node
```

`serve` runs the same file under real uids, one process per view.

## Check in CI

```console
$ blastit check
```

Your test suite sends the requests; `blastit check` audits every statement they make and exits `1` on a finding ([CI/CD](../../ci.md)).

## Where next

* [CI/CD](../../ci.md) — the same file, one command, in a runner.
* [Deployments](../../deploy/index.md) — real uids and capabilities.
* [The Blastfile](../../blastfile.md) — the file in one page.
* [Blastfile reference](../../reference/blastfile.md) — every directive.
* [Frameworks](../index.md) — the three interfaces side by side.
