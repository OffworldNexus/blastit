# Vite & Node

A Node view runs your Vite app from source under `blastit dev`, and serves the handler your build wrote in production.

Install blastit (see [Install](../../install.md)), then:

```console
$ npm create vite@latest my-app -- --template react
$ cd my-app && npm install
```

Beside `package.json`, write this `Blastfile`:

```text title="Blastfile"
view site "/*" {
}
```

```console
$ blastit dev                       # then open the URL it prints
```

With Vite 6 or later in `node_modules` and a `vite.config.*` or an `index.html` beside the `Blastfile`, `blastit dev` runs Vite inside the view: one process, one port. Every request passes Vite first, so pages, `/@vite/*`, modules, assets and SPA deep links answer from your source, and a path nothing answers is a `404` that names what was looked for. For production, `npm run build` writes `dist/`, and a `static "/"` mount with `root "dist"` and `fallback "index.html"` serves it with no interpreter; `blastit` never builds and never runs Vite.
A save to a module Vite loaded reaches the open browser through its HMR socket, with no refresh and no second port, and the same process keeps answering. A save to `vite.config.*` or a file it imports, a `.env*` file, `svelte.config.*`, `package.json`, the lockfile or the `Blastfile` restarts the view on the same URL. Without Vite the watched set is the entry, `package.json`, the lockfile and the `Blastfile`: a save to a module the entry imports does not reload.

```mermaid
flowchart LR
    browser(["browser"]) -- "GET /src/main.jsx" --> http["blastit http"] --> vite["node view · Vite"]
    vite -- "index.html · module · asset" --> http
    vite -. "nothing answers: entry, or 404" .-> http
```

!!! warning "One uid, not a sandbox"

    Every view shares your uid here, so any process can read `.env`; use a throwaway database, and `--host` needs `BLASTIT_DEV_EXPOSE=1`.

## A server handler

A project with a server file names it. The entry loads on the first request Vite passes on, so a missing file is a `404` that names it, not a boot refusal. With no `entrypoint` and no `app` line, Vite answers alone. Point it at a source-level file, or at `dist/server/handler.mjs` after `npm run build`.

```text title="Blastfile"
app "site"

entrypoint node "handler.mjs"

view site "/*" {
}
```

```js title="handler.mjs"
export default { fetch: () => new Response("hello from your handler", { headers: { "content-type": "text/plain" } }) };
```

- The entry is a `.mjs`, `.js` or `.cjs` file. Its `handler` export wins over `default`, and is a `(req, res)` function, as SvelteKit's `adapter-node` builds, or an object with `fetch`. Without Vite, a module with no usable export is refused at boot (exit `1`, before anything listens), naming the file and its exports; under `blastit dev` with Vite, the same mistake shows on the first request.
- Before the listener binds, `blastit` (and `blastit dev` without Vite) loads the entry once in a contained probe view, so top-level side effects run one extra time. With Vite, `blastit dev` runs no probe.
- React Router has no such export, so you own a three-line `server/handler.mjs`, which your build turns into `dist/server/handler.mjs`:

```js title="server/handler.mjs"
import { createRequestListener } from "@react-router/node";
import * as build from "../build/server/index.js";
export const handler = createRequestListener({ build });
```

## A fuller Blastfile

The `static` mount answers every file under `dist/client`, and each view holds its own grant. `api` is listed before `page`, because the first matching view wins (a static file is tried first). A statement a view is not granted fails with `42501`. Export `DATABASE_URL` before `blastit dev`: blastit reads the process environment only, and a Node view starts from a secret-free environment, so `DATABASE_URL` names the proxy socket and carries no password. A Node view receives each request body as raw bytes, and its handler parses them. A view that declares no `body` answers a request with a body `413`, because the default is `body none`. `body raw unvalidated` hands the bytes through unchanged, which is what a handler that parses its own input needs. `body json` and `body form` refuse anything that is not valid JSON or a form before the handler runs.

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

## Websockets: an `upgrade` export

Run `npm install ws` once, then add these lines to `handler.mjs`, keeping the `export default` object above them:

```js title="handler.mjs"
import { WebSocketServer } from "ws";
const wss = new WebSocketServer({ noServer: true });
export function upgrade(req, socket, head) {
  wss.handleUpgrade(req, socket, head, (ws) => ws.on("message", (data, bin) => ws.send(data, { binary: bin })));
}
```

- Every Node view takes upgrades, and nothing is declared in the Blastfile. Static, Python and PHP routes answer `501`, and a Node view with no `upgrade` export answers a websocket `403`. A socket that floods messages is served in order, but only a few of its messages sit in your view at once, so other requests are answered while its backlog drains.
- Heartbeats work as `ws` documents them: a `ws.ping()` on the server reaches the client, and the client's pong comes back to your socket's `pong` event. Ping more often than `BLASTIT_KEEPALIVE_TIMEOUT` (75 s by default); the usual 30 s interval does. A client that stops answering is disconnected when your heartbeat calls `ws.terminate()`, which closes it with `1001` (going away). Blastit answers the client's own pings, so they never reach your handler.
- When `blastit` stops (Ctrl-C or `SIGTERM`), it closes each open websocket with `1001`, so your `close` handler receives `1001`, and waits up to `BLASTIT_REQUEST_TIMEOUT` (30 s) for those closes. A view that stops reading its websocket is not waited on forever: the data waiting for it is capped, and the view is retired when that cap overflows.
- For Hono, `npm install @hono/node-ws` once and replace the `ws` lines with a `createServer()` whose `injectWebSocket(server)` comes from `createNodeWebSocket({ app })`, where `app` is your Hono app. `upgrade` then calls `server.emit("upgrade", req, socket, head)`, and Hono's WebSocket routes come from `upgradeWebSocket`.

## Deploy

- `blastit` serves the prebuilt handler. Before it binds anything, it refuses when `dist/server/handler.mjs` is missing or older than `package.json`, the lockfile, `vite.config.*` or `src/` (exit `1`; `check` exits `2`), naming the build to run. A missing `scripts.build`, no lockfile or several lockfiles is refused too, naming the piece to fix; a dist-only deploy is checked for existence only. The build follows the lockfile, with no fallback and no override: `pnpm-lock.yaml` runs `pnpm run build`, `yarn.lock` runs `yarn build`, `bun.lock` or `bun.lockb` runs `bun run build`, and `package-lock.json` runs `npm run build`, each one `scripts.build`.
- Node 22 or later is required. Production looks for `node` in `/usr/local/bin` and `/usr/bin`, `blastit dev` and `blastit check` search `PATH`, and `BLASTIT_NODE` names the binary outright; an older or missing binary is refused, naming `BLASTIT_NODE`. Production refuses a `node` that is other-writable (`chmod go-w`), group-writable by a group other than root's (`chmod g-w`), or has an access ACL (`setfacl -b`); a `0755` file, or a `0775` file whose group is root's, is accepted. `blastit dev` also starts with a `node` that another uid can write, and prints nothing about it. Released archives ship the Node shim, `libblastit_node-<arch>-<libc>.node`, beside `blastit`; a source build runs `make node-shim` first.
- In CI, run `npm run build`, then `blastit check`: `check` never builds or loads Vite. Your tests send the requests, and `check` audits every statement they make, exiting `1` on a finding. It starts no view, so it does not find a module with no usable export.

## What runs

| You use | Status |
|---|---|
| Vite dev server (vanilla, React, Vue and Svelte apps from source) | yes, in `blastit dev`; a save reaches the open browser through Vite's HMR socket |
| SvelteKit and React Router dev, with the same one-line `Blastfile` and no build | yes, in `blastit dev`; add `body raw unvalidated` for a form or POST handler; SvelteKit's form-origin check is off there, as in `npm run dev`, and production enforces it |
| SSR via `adapter-node`, Hono, React Router and streamed responses | yes, through `handler`, `default` or the three-line module |
| Websockets (`ws`, `@hono/node-ws`) | yes, through an `upgrade` export; no `permessage-deflate`; `ws.ping()` heartbeats work with nothing to configure if they run more often than `BLASTIT_KEEPALIVE_TIMEOUT` (75 s); `ws.terminate()` closes with `1001`; Static, Python and PHP routes answer `501`; a Node view with no `upgrade` export answers `403` |
| An app that calls `listen()` | no: the view has no network listener |

## Where next

[CI/CD](../../ci.md) runs the same file in a runner; [Deployments](../../deploy/index.md) covers real uids and capabilities; [The Blastfile](../../blastfile.md) is the file on one page; [Blastfile reference](../../reference/blastfile.md) lists every directive.
