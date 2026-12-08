# The Blastfile for Node

A Node view is one `entrypoint node "<file>"` line plus the views around it. The file names your server module, which exports `handler` or `default` ([What a Node entry must export](entry.md)). This page shows a fuller Blastfile, the entry path, React Router, the boot probe and `listen()`. For a Vite project, `entrypoint vite` has its own page: [The Blastfile for Vite](../vite/blastfile.md).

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

| Block | Matches | Body and grant |
|---|---|---|
| `static "/"` | files under `dist/client` | no body, no grant |
| `view api` | `POST /api/*` | `body json`; insert into `orders` |
| `view page` | any other `GET` | none; a request with a body gets `413`; select from `products` |

A statement a view is not granted fails with `42501`.

## The entry path

- The entry is a `.mjs`, `.js` or `.cjs` file. Its path is relative to the `Blastfile`, and it may not contain `..`.
- The file must exist for production and for a boot without Vite. A missing or unusable entry refuses the boot with exit `1`, and the refusal names the file.
- What the export must be, and the body clauses each view declares with `body`, are in [the entry contract](entry.md#the-contract).

## React Router

React Router has no such export, so you keep a three-line `server/handler.mjs` that imports your build. Name it with `entrypoint node`, or with the override in [Vite projects](../vite/blastfile.md):

```js title="server/handler.mjs"
import { createRequestListener }
  from "@react-router/node";
import * as build from "../build/server/index.js";

export const handler =
  createRequestListener({ build });
```

## The boot probe

Before the listener binds, `blastit` loads the entry once in a contained probe view. Top-level side effects in your entry therefore run one extra time. The probe is bounded by `BLASTIT_PROBE_TIMEOUT_MS`, a clock-time limit in milliseconds that defaults to `120000`; a probe still loading at that limit is stopped. In production, and under `--no-reload`, the refusal names the setting; under `blastit dev` with live reload on, the error page answers instead.

```mermaid
flowchart TB
    start["blastit starts"] --> probe["probe view loads the entry once"]
    probe -- "usable export" --> bind["listener binds"]
    probe -- "no usable export" --> refuse["production or dev --no-reload: exit 1, nothing listens<br/>dev with reload: the error page"]
```

An entry with no usable export is refused at boot in production, before anything listens, and the refusal names the file and the exports it found. Under `blastit dev` with live reload on, the same sentence is one warning, the server keeps running, and requests answer the error page until a save makes the entry usable. The sentences are in [What blastit checks](entry.md#what-blastit-checks-before-it-serves). `blastit dev` with Vite skips the probe and loads the entry on the first request ([blastit dev](index.md#blastit-dev)).

!!! note "`blastit check` does not run the probe"

    `blastit check` starts no view, so it does not find a module with no usable export. The boot refusal is the first place it shows.

## An app that calls `listen()`

Blastit serves what the entry exports, `handler` or `default`, through the route. A port the app opens itself is not a Blastit route, and nothing reaches it. Without `egress any` a view cannot create an IPv4 or IPv6 socket, so an app that calls `listen()` fails when it tries. Export `handler` or `default` instead of starting a server.

## Where next

- [What a Node entry must export](entry.md): the export rules, the request-body clauses and the framework table.
- [Node, your own server](index.md): the quick start and `blastit dev`.
- [Websockets](websockets.md): the `upgrade` export and its close codes.
- [Production](production.md): the Node checks before a server module binds.
- [Ownership rules](security.md): what the view can reach.
- [Troubleshooting](troubleshooting.md): each refusal and its fix.
- [The Blastfile](../../blastfile.md) describes every top-level block.
