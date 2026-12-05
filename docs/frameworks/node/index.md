# Vite & Node

Vite & Node runs beside the Python (WSGI) and PHP interfaces: your Vite app is one Node view, and `blastit dev` serves its source with hot reload on one URL.

```console
$ npm install             # your Vite project, no root
$ blastit dev             # the Blastfile on http://127.0.0.1:8080
$ blastit dev --learn     # send every route, Ctrl-C, then read git diff
```

!!! warning "Not served by this build yet"

    This build reads `entrypoint node`, checks the Node binary and the built handler, and then refuses with `Node views are not served by this build yet`, on `blastit dev`, `blastit check` and `blastit` alike.

!!! warning "One uid, not a sandbox"

    Every view shares your uid here, so any process can read `.env`; use a throwaway database, and `--host` needs `BLASTIT_DEV_EXPOSE=1`.

No process for you to start or manage: Vite and its esbuild child run inside the view under your uid, and the browser talks only to Blastit's one port, with HMR on that port's websocket. Edits go through the fanotify watcher every view uses: a module change becomes an HMR update or a page reload, while `vite.config.*`, `package.json`, the lockfile and the `Blastfile` restart the view. Without fanotify there is neither HMR nor reload, and `blastit` warns at boot, as for every view.

## The Blastfile

`entrypoint` names the built handler and is declared once. The `static` mount answers every file under `dist/client`, and each view holds its own grant. `api` sits above the catch-all because the first match wins; a statement a view is not granted fails with `42501`. Export `DATABASE_URL` before `blastit dev`: blastit reads the process environment only.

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

```mermaid
flowchart LR
    client(["client"]) --> http["http"] --> sched["scheduler"] --> view["node view<br/>your handler"] --> dbproxy["dbproxy"] --> db[("PostgreSQL")]
```

## The handler

The entry is a `.mjs`, `.js` or `.cjs` file exporting `handler`, which wins over `default`: a `(req, res)` function, as SvelteKit's `adapter-node` builds, or an object with `fetch`, as Hono exports. React Router and Nitro have no such export, so you own a three-line `server/handler.mjs` that your build turns into `dist/server/handler.mjs`:

```js title="server/handler.mjs"
import { createRequestListener } from "@react-router/node";
import * as build from "../build/server/index.js";
export const handler = createRequestListener({ build });
```

Every Node view takes websockets, so nothing is declared: a named `upgrade(req, socket, head)` export in the entry receives each upgrade, `ws` and `@hono/node-ws` run unchanged, and without `upgrade` each upgrade is answered `403`. `permessage-deflate` is never negotiated.

## Deploy

`blastit` serves the prebuilt handler and never builds. Before it binds anything, it refuses when `dist/server/handler.mjs` is missing or older than `package.json`, the lockfile, `vite.config.*` or `src/` (exit `1`; `check` exits `2`), naming the build to run. A missing `scripts.build`, no lockfile or several lockfiles is refused too, naming the piece to fix; a dist-only deploy is checked for existence only.

The build follows the lockfile, with no fallback and no override: `pnpm-lock.yaml` runs `pnpm run build`, `yarn.lock` runs `yarn build`, `bun.lock` or `bun.lockb` runs `bun run build`, and `package-lock.json` runs `npm run build`, each one `scripts.build`. Node 22 or later is required. Production looks for `node` in `/usr/local/bin` and `/usr/bin`, `blastit dev` and `blastit check` search `PATH`, and `BLASTIT_NODE` names the binary outright. A binary that is older, or missing, is refused and the refusal names `BLASTIT_NODE`.

## Check in CI

```console
$ blastit check
```

Run `npm run build` first: `check` never builds or loads Vite. Your tests send the requests, and `check` audits every statement they make, exiting `1` on a finding.

## What runs

| You use | Status |
|---|---|
| Vite dev server with HMR | yes, inside the view, on Blastit's one URL |
| SSR via `adapter-node`, Hono, React Router, Nitro; streaming and SSE | yes, through `handler`, `default` or the three-line module |
| Websockets (`ws`, `@hono/node-ws`) | yes on every Node view, nothing to declare, through `upgrade`; WSGI and PHP views answer `501` |
| An app that calls `listen()` | no: the view has no network listener |
| `blastit check` | audits every statement your tests make; test-runner detection is not in this build yet |

## Where next

* [CI/CD](../../ci.md) — the same file, one command, in a runner.
* [Deployments](../../deploy/index.md) — real uids and capabilities.
* [The Blastfile](../../blastfile.md) — the file in one page.
* [Blastfile reference](../../reference/blastfile.md) — every directive.
* [Frameworks](../index.md) — the interfaces side by side.
