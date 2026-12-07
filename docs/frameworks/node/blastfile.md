# The Blastfile for Node

A Node view is one `entrypoint node` line plus the views around it. This page shows a fuller Blastfile, the handler contract, and what the boot checks before it serves.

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

## The handler contract

- The entry is a `.mjs`, `.js` or `.cjs` file. Its path is relative to the `Blastfile`, and it may not contain `..`. The file must exist for production and for a boot without Vite, where the entry is imported at boot, so a missing or unusable entry refuses the boot with exit `1`, naming the file. With Vite in `blastit dev`, a missing entry answers `404` that names it, and a file that fails to load answers `500` ([dev.md](dev.md) shows both).
- `handler` wins over `default`. When `handler` is exported, `default` is not read.
- The export is a `(req, res)` function, as SvelteKit's `adapter-node` builds, or an object with `fetch`, as the quick start exports.
- A view that declares no `body` answers a request with a body `413`.
- `body raw unvalidated` hands the raw bytes to your handler. A handler that parses its own input needs this.
- `body json` and `body form` answer `400` to anything that is not valid JSON or a form, before the handler runs.
- Production refuses `body raw` until you add `unvalidated`.

## React Router

React Router has no such export, so you keep a three-line `server/handler.mjs`. Your build turns it into `dist/server/handler.mjs`:

```js title="server/handler.mjs"
import { createRequestListener } from "@react-router/node";
import * as build from "../build/server/index.js";

export const handler = createRequestListener({ build });
```

## The boot probe

Before the listener binds, `blastit` loads the entry once in a contained probe view. Top-level side effects in your entry therefore run one extra time. The probe is bounded by `BLASTIT_PROBE_TIMEOUT_MS`, a clock-time limit in milliseconds that defaults to `120000`; a probe still loading at that limit is stopped, and the refusal names the setting. `blastit dev` with Vite skips the probe and loads the entry on the first request.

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

- [blastit dev and hot reload](dev.md): Vite inside the view, and what a save reloads.
- [Websockets](websockets.md): the `upgrade` export and its close codes.
- [Production](production.md): the prebuilt handler and the checks before it binds.
- [Security rules](security.md): what the view can reach.
- [Troubleshooting](troubleshooting.md): each refusal and its fix.
- [The Blastfile](../../blastfile.md) describes every top-level block.
