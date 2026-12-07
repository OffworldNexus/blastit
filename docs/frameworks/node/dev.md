# blastit dev and hot reload

`blastit dev` serves your source on one URL. When the project has Vite, Vite runs inside the Node view, so there is no second process and no second port.

## When Vite runs

Vite runs only in `blastit dev`, and only when both conditions hold:

| Condition | Where it is checked |
|---|---|
| Vite 6 or later is installed | `node_modules/vite/package.json`, searched up to the workspace root ([monorepo](monorepo.md)) |
| A Vite config or an `index.html` sits beside the `Blastfile` | `vite.config.js`, `.mjs`, `.cjs`, `.ts`, `.mts` or `.cts`, or `index.html` |

An older Vite stops the boot. The message names the version you have, for example `vite 5.4.0 is installed; blastit dev needs vite 6 or later`. Without Vite, the view serves the entry as it is, and a `Blastfile` with views and no entry is refused ([troubleshooting](troubleshooting.md#dev-with-vite)).

With `entrypoint vite` the file says so, and its refusals name the path: a Vite the search does not find, or a config that does not exist, stops the boot with exit `1`. [Troubleshooting](troubleshooting.md#entrypoint-vite-refusals) lists each sentence.

`npm init -y` writes a CommonJS package. Vite then warns about an ESM `vite.config.js`, so set `"type": "module"` in `package.json`.

## A Vite app from source

A client-only app needs no server file and no build. `entrypoint vite` on its own line names the project; without it, Vite is still found from the Blastfile's folder:

```console
$ npm create vite@latest my-app -- --template react
$ cd my-app && npm install      # then write the Blastfile beside package.json
$ blastit dev                   # open the URL it prints
```

```text title="Blastfile"
view site "/*" {
}
```

With the keyword, the file is `entrypoint vite` and the same view. `entrypoint vite "web/vite.config.ts"` names a config in another folder, and that folder becomes Vite's root. In `blastit dev` the production target is ignored.

Without an `entrypoint`, the `Blastfile` declares views and no `app`, so Vite answers every request: `index.html` transformed with the HMR client, the modules, and the files of `public/`. A path with no extension that asks for a page (`Accept` with `text/html` or `*/*`) gets that `index.html`, so deep links work. Vite's install may sit at a workspace root above the app; [Vite in a monorepo](monorepo.md) gives the search rules.

```mermaid
flowchart LR
    browser(["browser"]) -->|"GET, modules, assets"| http["blastit http"]
    http --> view["node view: Vite"]
    view -->|"index.html or a module"| page["transformed by Vite"]
    view -->|"nothing matches, no entry"| nf["404: says what is missing"]
    view -->|"named entry file exists"| entry["your handler"]
    browser -.->|"HMR socket, same URL"| http
```

## Requests

With Vite, Vite's middleware runs first on every request. A request Vite does not answer reaches the entry the `Blastfile` names, if it names one. The entry loads on the first request it receives, not at boot. A named entry whose file is missing answers `404`, and the file is picked up on the next request once it exists, with no restart. A file that exists but fails to load answers `500`, and the next request retries the load.

In a `blastit dev` boot that has a Node view, a dispatched request may take up to `BLASTIT_PROBE_TIMEOUT_MS` (default 120 s) instead of `BLASTIT_REQUEST_TIMEOUT`; every route of that boot, not only the Node one, gets that longer wait, and production keeps `BLASTIT_REQUEST_TIMEOUT`.

| Symptom | Cause |
|---|---|
| `/` answers `500` with `blastit dev: the entry "dist/server/handler.mjs" did not load; the error is in this terminal.` | The entry file exists and loading it threw. The terminal line `blastit view: the entry did not load:` names the error. |
| A path nothing answers gets `404` with `blastit dev: nothing answers GET /x: no file in this project matches it.`, and the entrypoint clause when the named file is missing | Vite has no file for the path, and no entry answers it. An entry under `dist/` exists only after `npm run build`. Every `404` and `500` sentence is in [troubleshooting](troubleshooting.md#entry-and-views). |

## Saving changes

```mermaid
sequenceDiagram
    participant you as You
    participant sup as blastit
    participant view as node view
    participant browser as browser
    you->>sup: save a module Vite loaded
    sup->>view: hot file changed
    view->>browser: HMR update, same URL, same process
    you->>sup: save vite.config.js
    sup->>view: cold file changed
    Note over sup,view: the view restarts on the same URL
```

| You save | Result |
|---|---|
| A module in Vite's module graph | An HMR update over Vite's own socket. The browser updates and the process stays. |
| `vite.config.*` or a file it imports, a `.env*` file, `svelte.config.*`, `package.json`, the lockfile or the `Blastfile` | The view restarts on the same URL, and the next request reaches the new process. |

Without Vite, the watched set is the entry, `package.json`, the lockfile and the `Blastfile`. A save to a module the entry imports does not reload.

## SvelteKit form origins

SvelteKit's dev server skips its form-origin check; `blastit` in production enforces it. Test form posts against a production boot before you ship.

## Network and uid

!!! warning "One uid, not a sandbox"

    Every view shares your uid in `blastit dev`, so any process can read `.env`. Use a throwaway database.

`--host` binds beyond loopback. Without `BLASTIT_DEV_EXPOSE=1`, the boot refuses it, and the refusal reads:

```text
`--host 0.0.0.0` exposes `blastit dev` beyond loopback. The simulation has no authentication: anyone who reaches it drives every route as uid <your uid>. Set BLASTIT_DEV_EXPOSE=1 if that is what you want
```

## A writable shim or entry

`blastit dev` accepts a `node` binary another uid can write and prints nothing about it. It prints one `node:` line when the shim or entry is group- or other-writable:

```text
node: the shim <path> (mode 666) is group- or other-writable; production refuses it. Fix: chmod go-w on the file(s) named above
```

Production refuses all of these, so fix the mode before you deploy.

## Where next

- [Vite in a monorepo](monorepo.md): the workspace search, its layout and its bound.
- [The Blastfile for Node](blastfile.md): the handler contract and the boot probe.
- [SvelteKit and React Router](scaffolds.md): scaffold each one, then run it under `blastit dev`.
- [Websockets](websockets.md): `upgrade` exports, and heartbeats that keep a dev socket open.
- [Production](production.md): the prebuilt handler that `blastit` serves.
- [Security rules](security.md): what the view can and cannot reach.
- [Troubleshooting](troubleshooting.md): each refusal and its fix.
