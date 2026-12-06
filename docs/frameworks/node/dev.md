# blastit dev and hot reload

`blastit dev` serves your source on one URL. When the project has Vite, Vite runs inside the Node view, so there is no second process and no second port.

## When Vite runs

Vite runs only in `blastit dev`, and only when both conditions hold:

| Condition | Where it is checked |
|---|---|
| Vite 6 or later is installed | `node_modules/vite/package.json` |
| A Vite config sits beside the `Blastfile` | `vite.config.js`, `.mjs`, `.cjs`, `.ts`, `.mts` or `.cts` |

An older Vite stops the boot. The message names the version you have, for example `vite 5.4.0 is installed; blastit dev needs vite 6 or later`. Without Vite, the view serves the entry as it is.

`npm init -y` writes a CommonJS package. Vite then warns about an ESM `vite.config.js`, so set `"type": "module"` in `package.json`.

## Requests

With Vite, Vite's middleware runs first on every request. It answers modules, assets, `/@vite/*` and whatever your framework's dev server answers. A request Vite does not answer reaches the entry in the `Blastfile`, which must exist as a file. The entry loads on that first request, not at boot. A missing entry answers `500`, and the next request retries the load.

!!! warning "Client-only Vite apps"

    A project with only `index.html` and `src/main.js` is not served by `blastit dev`. Add a handler entry ([the handler contract](blastfile.md#the-handler-contract)).

| Symptom | Cause |
|---|---|
| With Vite: `/` answers `500` with the body `handler failed`. The terminal shows `blastit view: the entry did not load: Failed to load url … Does the file exist?` | The file that `entrypoint node` names in the `Blastfile` does not exist. An entry under `dist/` exists only after `npm run build`. |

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

- [The Blastfile for Node](blastfile.md): the handler contract and the boot probe.
- [Websockets](websockets.md): `upgrade` exports, and heartbeats that keep a dev socket open.
- [Production](production.md): the prebuilt handler that `blastit` serves.
- [Security rules](security.md): what the view can and cannot reach.
- [Troubleshooting](troubleshooting.md): each refusal and its fix.
