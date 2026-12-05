# Vite & Node

Your Vite-built app is one Node view. `blastit` serves the handler your build wrote, and `blastit dev` serves your source on one URL, with Vite inside that view.

```console
$ npm install                       # your project, no root
$ blastit dev                       # the Blastfile on http://127.0.0.1:8080
$ curl -i http://127.0.0.1:8080/    # hello from your handler
```

The quick start reads two files in the project root, both yours:

```text title="Blastfile"
app "site"

entrypoint node "handler.mjs"

view site "/*" {
}
```

```js title="handler.mjs"
export default {
  fetch: () => new Response("hello from your handler", { headers: { "content-type": "text/plain" } }),
};
```

In a project with Vite 6 or later in `node_modules` and a `vite.config.*` beside the `Blastfile`, `blastit dev` starts Vite inside the view: no second process and no second port. Every request passes through Vite's middleware first, so assets, `/@vite/*`, module transforms and your framework's dev server answer from your source. A request Vite passes on reaches the entry the Blastfile names. That entry is loaded on the first such request, not at boot, so a missing file shows as an error page, not a refusal: point the Blastfile at a source-level entry, or run `npm run build` first when it names `dist/`. Without Vite, the view is served as its entry, as before.

!!! note "SvelteKit's form-origin check"

    In `blastit dev` SvelteKit's own dev server does not enforce its form-origin check, as `npm run dev` does. `blastit` in production does.

## Saving changes

A save to a module Vite loaded from its module graph shows on the first request made after the watcher reports the save, about 50 ms after it, and up to 500 ms after an earlier reload. The view is not restarted: the same process answers. Browser-side hot module replacement is not in this build.

A save to `vite.config.*` or a file it imports, a `.env*` file, `svelte.config.*`, `package.json`, the lockfile or the `Blastfile` restarts the view on the same URL, and the next request is served by the new process. Without Vite the watched set is the entry file, `package.json`, the lockfile and the `Blastfile`: a save to a module the entry imports does not reload.

!!! warning "One uid, not a sandbox"

    Every view shares your uid here, so any process can read `.env`; use a throwaway database, and `--host` needs `BLASTIT_DEV_EXPOSE=1`.

The Node view starts from a secret-free environment: a `DATABASE_URL` names the proxy socket and carries no password. `blastit dev` also starts with a `node` that another uid could write (nvm and asdf trees often are): it prints one `node:` line naming the file and `chmod go-w`, where a deployment refuses the same file.

## A fuller Blastfile

`entrypoint` names the handler and is declared once: a source-level file as in the quick start, or your build's output such as `dist/server/handler.mjs`, which `npm run build` writes first. The `static` mount answers every file under `dist/client`, and each view holds its own grant. `api` sits above the catch-all because the first match wins; a statement a view is not granted fails with `42501`. Export `DATABASE_URL` before `blastit dev`: blastit reads the process environment only.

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

The entry is a `.mjs`, `.js` or `.cjs` file exporting `handler`, which wins over `default`: a `(req, res)` function, as SvelteKit's `adapter-node` builds, or an object with `fetch`, as the quick start exports. React Router has no such export, so you own a three-line `server/handler.mjs` that your build turns into `dist/server/handler.mjs`:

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
| Vite dev server (pages and modules from source) | yes, in `blastit dev`; a save shows on the next request, with no in-browser HMR |
| SSR via `adapter-node`, Hono, React Router; streamed responses | yes, through `handler`, `default` or the three-line module |
| Websockets (`ws`, `@hono/node-ws`) | Not in this build: an upgrade is answered `403` |
| An app that calls `listen()` | no: the view has no network listener |
| `blastit check` | audits every statement your tests make |

## Where next

* [CI/CD](../../ci.md) — the same file, one command, in a runner.
* [Deployments](../../deploy/index.md) — real uids and capabilities.
* [The Blastfile](../../blastfile.md) — the file in one page.
* [Blastfile reference](../../reference/blastfile.md) — every directive.
* [Frameworks](../index.md) — the interfaces side by side.
