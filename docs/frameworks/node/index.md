# Vite & Node

Your Vite-built app is one Node view. `blastit` serves the handler your build wrote, and `blastit dev` serves that same build on one URL.

```console
$ npm install             # your project, no root
$ npm run build           # writes the handler the Blastfile's entrypoint names
$ blastit dev             # the Blastfile on http://127.0.0.1:8080
```

!!! warning "`blastit dev` serves the build, not your source"

    Vite does not run inside the view yet. An edit shows only after `npm run build` and a restart of `blastit dev`.

!!! warning "One uid, not a sandbox"

    Every view shares your uid here, so any process can read `.env`; use a throwaway database, and `--host` needs `BLASTIT_DEV_EXPOSE=1`.

The same Blastfile serves `blastit` and `blastit dev`. The Node view starts from a secret-free environment: a `DATABASE_URL` names the proxy socket and carries no password.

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

A Node view receives each request body as raw bytes, and its handler parses them. A view that declares no `body` answers a request with a body `413`, because the default is `body none`. `body raw unvalidated` hands the bytes through unchanged, which is what a handler that parses its own input needs. `body json` and `body form` refuse anything that is not valid JSON or a form before the handler runs.

```mermaid
flowchart LR
    client(["client"]) --> http["http"] --> sched["scheduler"] --> view["node view<br/>your handler"] --> dbproxy["dbproxy"] --> db[("PostgreSQL")]
```

## The handler

The entry is a `.mjs`, `.js` or `.cjs` file exporting `handler`, which wins over `default`: a `(req, res)` function, as SvelteKit's `adapter-node` builds, or an object with `fetch`, as Hono exports. React Router has no such export, so you own a three-line `server/handler.mjs` that your build turns into `dist/server/handler.mjs`:

```js title="server/handler.mjs"
import { createRequestListener } from "@react-router/node";
import * as build from "../build/server/index.js";
export const handler = createRequestListener({ build });
```

Websockets are not in this build: an upgrade is answered `403`, and the application never sees it.

## Deploy

`blastit` serves the prebuilt handler and never builds. Before it binds anything, it refuses when `dist/server/handler.mjs` is missing or older than `package.json`, the lockfile, `vite.config.*` or `src/` (exit `1`; `check` exits `2`), naming the build to run. A missing `scripts.build`, no lockfile or several lockfiles is refused too, naming the piece to fix; a dist-only deploy is checked for existence only.

The build follows the lockfile, with no fallback and no override: `pnpm-lock.yaml` runs `pnpm run build`, `yarn.lock` runs `yarn build`, `bun.lock` or `bun.lockb` runs `bun run build`, and `package-lock.json` runs `npm run build`, each one `scripts.build`. Node 22 or later is required. Production looks for `node` in `/usr/local/bin` and `/usr/bin`, `blastit dev` and `blastit check` search `PATH`, and `BLASTIT_NODE` names the binary outright. A binary that is older, or missing, is refused and the refusal names `BLASTIT_NODE`.

Released archives ship the Node shim, `libblastit_node-<arch>-<libc>.node`, beside `blastit`. A source build runs `make node-shim` first.

## Check in CI

```console
$ blastit check
```

Run `npm run build` first: `check` never builds or loads Vite. Your tests send the requests, and `check` audits every statement they make, exiting `1` on a finding.

## What runs

| You use | Status |
|---|---|
| Vite dev server with HMR | not yet: `blastit dev` serves the build |
| SSR via `adapter-node`, Hono, React Router; streamed responses | yes, through `handler`, `default` or the three-line module |
| Websockets (`ws`, `@hono/node-ws`) | not yet: an upgrade is answered `403` |
| An app that calls `listen()` | no: the view has no network listener |
| `blastit check` | audits every statement your tests make |

## Where next

* [CI/CD](../../ci.md) — the same file, one command, in a runner.
* [Deployments](../../deploy/index.md) — real uids and capabilities.
* [The Blastfile](../../blastfile.md) — the file in one page.
* [Blastfile reference](../../reference/blastfile.md) — every directive.
* [Frameworks](../index.md) — the interfaces side by side.
