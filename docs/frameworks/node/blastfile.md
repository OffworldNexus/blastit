# The Blastfile for Node

A Node view is one `entrypoint` line plus the views around it: `entrypoint node "<file>"` for a server file you name, or `entrypoint vite` for a Vite project. This page shows the Vite forms, a fuller Blastfile, the handler contract, and what the boot checks before it serves.

## A fuller Blastfile

`entrypoint` is declared once. The `static` mount answers files under `dist/client`, and each view holds its own grant. Views match in order, so `api` sits above the catch-all `page` view: the first match wins.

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

Export `DATABASE_URL` before you run `blastit dev`: blastit reads the process environment only.

| Block | Matches | Body | Grant |
|---|---|---|---|
| `static "/"` | files under `dist/client` | none | none |
| `view api` | `POST /api/*` | `body json` | insert into `orders` |
| `view page` | any other `GET` | none; a request with a body gets `413` | select from `products` |

A statement a view is not granted fails with `42501`.

## Vite projects

`entrypoint vite` names a Vite project, so it needs no handler file. Three forms, each with the same views:

```text
entrypoint vite
entrypoint vite "web/vite.config.ts"
entrypoint vite "web/vite.config.ts" "build/handler.js"
```

| Form | `blastit dev` | Production (`blastit`, and `check`) |
|---|---|---|
| `entrypoint vite` | Vite's own config lookup in the Blastfile's folder; Vite itself may be installed at the workspace root ([monorepo](dev.md#a-vite-app-in-a-monorepo)) | The convention: `dist/` for a Vite front end, `build/handler.js` for SvelteKit with `adapter-node` |
| `entrypoint vite "<config>"` | That config, and its folder is Vite's root | The same convention, read from `package.json` beside the Blastfile |
| `entrypoint vite "<config>" "<target>"` | That config; the target is ignored | The target, as the override below describes |

The target is the one override. It replaces the production convention and nothing else: the build command is still the one your lockfile selects, and blastit never runs it. A target ending in `.mjs`, `.js` or `.cjs` is a server module, checked by the Node gate. Any other target is a folder of built static files, served at `/` with `index.html` as the fallback, and it needs no Node. A convention refusal prints the override line to write.

!!! note "Declare the line in every deployed file"

    `blastit dev` still runs Vite for a Blastfile with views and no `entrypoint`, when Vite is installed beside the Blastfile or at its workspace root ([monorepo](dev.md#a-vite-app-in-a-monorepo)). Production refuses that file, so declare `entrypoint vite` in any file you deploy.

## The handler contract

- The entry is a `.mjs`, `.js` or `.cjs` file. Its path is relative to the `Blastfile`, and it may not contain `..`. The file must exist for production and for a boot without Vite, where the entry is imported at boot, so a missing or unusable entry refuses the boot with exit `1`, naming the file. With Vite in `blastit dev`, a missing entry answers `404` that names it, and a file that fails to load answers `500` ([dev.md](dev.md) shows both).
- `handler` wins over `default`. When `handler` is exported, `default` is not read.
- The export is a `(req, res)` function, as SvelteKit's `adapter-node` builds, or an object with `fetch`, as the quick start exports.
- A view that declares no `body` answers a request with a body `413`.
- `body raw unvalidated` hands the raw bytes to your handler. A handler that parses its own input needs this.
- `body json` and `body form` answer `400` to anything that is not valid JSON or a form, before the handler runs.
- Production refuses `body raw` until you add `unvalidated`.

The full rules, and what each framework gives, are in [What a Node entry must export](entry.md).

## React Router

React Router has no such export, so you keep a three-line `server/handler.mjs` that imports your build. Name it with `entrypoint node`, or with the override in [Vite projects](#vite-projects):

```js title="server/handler.mjs"
import { createRequestListener } from "@react-router/node";
import * as build from "../build/server/index.js";

export const handler = createRequestListener({ build });
```

## The boot probe

Before the listener binds, `blastit` loads the entry once in a contained probe view. Top-level side effects in your entry therefore run one extra time. The probe is bounded by `BLASTIT_PROBE_TIMEOUT_MS`, a clock-time limit in milliseconds that defaults to `120000`; a probe still loading at that limit is stopped, and the refusal names the setting. `blastit dev` with Vite skips the probe and loads the entry on the first request. A server module named by `entrypoint vite` is probed the same way.

```mermaid
flowchart TB
    start["blastit starts"] --> vite{"Vite in dev?"}
    vite -- yes --> lazy["entry loads on the first request"]
    vite -- no --> probe["probe view loads the entry once"]
    probe -- "usable export" --> bind["listener binds"]
    probe -- "no usable export" --> refuse["exit 1, nothing listens"]
```

Without Vite, an entry with no usable export is refused at boot, before anything listens. The exit status is `1`. The refusal names the file and the exports it found, for example `exports "x"; add export function handler(req, res) or export default { fetch }`.

!!! note "`blastit check` does not run the probe"

    `blastit check` starts no view, so it does not find a module with no usable export. The boot refusal is the first place it shows.

## An app that calls `listen()`

Blastit serves what the entry exports, `handler` or `default`, through the route. A port the app opens itself is not a Blastit route, and nothing reaches it. Without `egress any` a view cannot create an IPv4 or IPv6 socket, so an app that calls `listen()` fails when it tries. Export `handler` or `default` instead of starting a server.

## Where next

- [What a Node entry must export](entry.md): the export rules and the framework table.
- [blastit dev and hot reload](dev.md): Vite inside the view, and what a save reloads.
- [Websockets](websockets.md): the `upgrade` export and its close codes.
- [Production](production.md): the prebuilt handler and the checks before it binds.
- [Security rules](security.md): what the view can reach.
- [Troubleshooting](troubleshooting.md): each refusal and its fix.
- [The Blastfile](../../blastfile.md) describes every top-level block.
