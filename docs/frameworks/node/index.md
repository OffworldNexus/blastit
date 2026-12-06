# Vite & Node

Your Vite-built app is one Node view. `blastit` serves the handler your build wrote, and `blastit dev` serves your source on one URL, with Vite inside that view.

```console
$ npm install                       # your project, no root
$ blastit dev                       # the Blastfile on http://127.0.0.1:8080
$ curl -i http://127.0.0.1:8080/    # hello from your handler
```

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

In a project with Vite 6 or later in `node_modules` and a `vite.config.*` beside the `Blastfile`, `blastit dev` starts Vite inside the view: no second process and no second port. Every request passes through Vite's middleware first, so assets, `/@vite/*`, module transforms and your framework's dev server answer from your source. A request Vite passes on reaches the entry the Blastfile names. That entry is loaded on the first such request, not at boot, so a missing file shows as an error page, not a refusal: point the Blastfile at a source-level entry, or run `npm run build` first when it names `dist/`. Without Vite, the view is served as its entry, as before. In `blastit dev` SvelteKit's own dev server does not enforce its form-origin check, as `npm run dev` does; `blastit` in production does. The Node view starts from a secret-free environment: a `DATABASE_URL` names the proxy socket and carries no password. `blastit dev` also starts with a `node` that another uid can write and prints nothing about it. Production refuses such a `node`: one that is other-writable (`chmod go-w`), group-writable by a group other than root's (`chmod g-w`), or with an access ACL (`setfacl -b`). A `0755` file, or a `0775` file whose group is root's, is accepted.

## Saving changes

A save to a module Vite loaded from its module graph reaches an open browser through Vite's own HMR socket, on the same URL, with no refresh and no second port, and the same process keeps answering. A save to `vite.config.*` or a file it imports, a `.env*` file, `svelte.config.*`, `package.json`, the lockfile or the `Blastfile` restarts the view on the same URL, and the next request is served by the new process. Without Vite the watched set is the entry file, `package.json`, the lockfile and the `Blastfile`: a save to a module the entry imports does not reload.

!!! warning "One uid, not a sandbox"

    Every view shares your uid here, so any process can read `.env`; use a throwaway database, and `--host` needs `BLASTIT_DEV_EXPOSE=1`.

## A fuller Blastfile

`entrypoint` names the handler and is declared once: a source-level file as in the quick start, or your build's output such as `dist/server/handler.mjs`, which `npm run build` writes first. The `static` mount answers every file under `dist/client`, and each view holds its own grant. `api` sits above the catch-all because the first match wins; a statement a view is not granted fails with `42501`. Export `DATABASE_URL` before `blastit dev`: blastit reads the process environment only. A Node view receives each request body as raw bytes, and its handler parses them. A view that declares no `body` answers a request with a body `413`, because the default is `body none`. `body raw unvalidated` hands the bytes through unchanged, which is what a handler that parses its own input needs. `body json` and `body form` refuse anything that is not valid JSON or a form before the handler runs.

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

The entry is a `.mjs`, `.js` or `.cjs` file exporting `handler`, which wins over `default`: a `(req, res)` function, as SvelteKit's `adapter-node` builds, or an object with `fetch`, as the quick start exports. Without Vite, a module with no usable export is refused at boot (exit `1`, before anything listens), and the refusal names the file and the exports it has. Under `blastit dev` with Vite the entry loads on the first request, so the same mistake shows there. Before the listener binds, `blastit` (and `blastit dev` without Vite) loads the entry once in a contained probe view, so an app with top-level side effects should expect that extra run; `blastit dev` with Vite loads the entry on the first request and runs no probe. React Router has no such export, so you own a three-line `server/handler.mjs` that your build turns into `dist/server/handler.mjs`:

```js title="server/handler.mjs"
import { createRequestListener } from "@react-router/node";
import * as build from "../build/server/index.js";
export const handler = createRequestListener({ build });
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

Every Node view takes upgrades, and nothing is declared in the Blastfile. Static, Python and PHP routes answer `501`, and a Node view with no `upgrade` export answers a websocket `403`. A socket that floods messages is served in order, but only a few of its messages sit in your view at once, so other requests are answered while its backlog is still being served. Heartbeats work as `ws` documents them: a `ws.ping()` on the server reaches the client, and the client's pong comes back to your socket's `pong` event, so a `ws` heartbeat keeps a connection that answers its pings open. Ping more often than `BLASTIT_KEEPALIVE_TIMEOUT` (75 s by default); the usual 30 s interval does. A client that stops answering is disconnected when your heartbeat calls `ws.terminate()`, which closes it with code `1001` (going away). Blastit answers the client's own pings, so they never reach your handler. When `blastit` stops (Ctrl-C or `SIGTERM`), it closes each open websocket with code `1001`, so your `close` handler receives `1001`, and waits up to `BLASTIT_REQUEST_TIMEOUT` (30 s) for those closes. A view that stops reading its websocket is not waited on forever: the data waiting for it is capped, and the view is retired when that cap overflows. For Hono, run `npm install @hono/node-ws` once and replace the `ws` lines with these, where `app` is your Hono app and its WebSocket routes come from `upgradeWebSocket`:

```js title="handler.mjs"
import { createServer } from "node:http";
import { createNodeWebSocket } from "@hono/node-ws";
const server = createServer();
const { injectWebSocket, upgradeWebSocket } = createNodeWebSocket({ app });
injectWebSocket(server);
export function upgrade(req, socket, head) { server.emit("upgrade", req, socket, head); }
```

## Deploy

`blastit` serves the prebuilt handler and never builds. Before it binds anything, it refuses when `dist/server/handler.mjs` is missing or older than `package.json`, the lockfile, `vite.config.*` or `src/` (exit `1`; `check` exits `2`), naming the build to run. A missing `scripts.build`, no lockfile or several lockfiles is refused too, naming the piece to fix; a dist-only deploy is checked for existence only. The build follows the lockfile, with no fallback and no override: `pnpm-lock.yaml` runs `pnpm run build`, `yarn.lock` runs `yarn build`, `bun.lock` or `bun.lockb` runs `bun run build`, and `package-lock.json` runs `npm run build`, each one `scripts.build`. Node 22 or later is required. Production looks for `node` in `/usr/local/bin` and `/usr/bin`, `blastit dev` and `blastit check` search `PATH`, and `BLASTIT_NODE` names the binary outright. A binary that is older, or missing, is refused and the refusal names `BLASTIT_NODE`. Released archives ship the Node shim, `libblastit_node-<arch>-<libc>.node`, beside `blastit`; a source build runs `make node-shim` first.

## Check in CI

```console
$ blastit check
```

Run `npm run build` first: `check` never builds or loads Vite. Your tests send the requests, and `check` audits every statement they make, exiting `1` on a finding. `check` starts no view, so it does not find a module with no usable export.

## What runs

| You use | Status |
|---|---|
| Vite dev server (pages and modules from source) | yes, in `blastit dev`; a save reaches the open browser through Vite's HMR socket |
| SSR via `adapter-node`, Hono, React Router; streamed responses | yes, through `handler`, `default` or the three-line module |
| Websockets (`ws`, `@hono/node-ws`) | yes, through an `upgrade` export; no `permessage-deflate`; `ws.ping()` heartbeats work with nothing to configure if they run more often than `BLASTIT_KEEPALIVE_TIMEOUT` (75 s); `ws.terminate()` closes with `1001`; Static, Python and PHP routes answer `501`; a Node view with no `upgrade` export answers `403` |
| An app that calls `listen()` | no: the view has no network listener |
| `blastit check` | audits every statement your tests make |

## Where next

[CI/CD](../../ci.md) runs the same file in a runner; [Deployments](../../deploy/index.md) covers real uids and capabilities; [The Blastfile](../../blastfile.md) is the file on one page; [Blastfile reference](../../reference/blastfile.md) lists every directive.
