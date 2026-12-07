# blastit dev and hot reload

`blastit dev` serves your source on one URL. When the project has Vite, Vite runs inside the Node view, so there is no second process and no second port.

## When Vite runs

Vite runs only in `blastit dev`, and only when both conditions hold:

| Condition | Where it is checked |
|---|---|
| Vite 6 or later is installed | `node_modules/vite/package.json`, searched up to the workspace root ([monorepo](#a-vite-app-in-a-monorepo)) |
| A Vite config or an `index.html` sits beside the `Blastfile` | `vite.config.js`, `.mjs`, `.cjs`, `.ts`, `.mts` or `.cts`, or `index.html` |

An older Vite stops the boot. The message names the version you have, for example `vite 5.4.0 is installed; blastit dev needs vite 6 or later`. Without Vite, the view serves the entry as it is, and a `Blastfile` with views and no entry is refused ([troubleshooting](troubleshooting.md#dev-with-vite)).

With `entrypoint vite` the file says so, and a Vite the search does not find, or a config that does not exist, stops the boot with exit `1`. [Troubleshooting](troubleshooting.md#entrypoint-vite-refusals) lists each sentence.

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

Without an `entrypoint`, the `Blastfile` declares views and no `app`, so Vite answers every request: `index.html` with the HMR client, the modules, and the files of `public/`. A path with no extension that asks for a page gets that `index.html`, so deep links work.

## A Vite app in a monorepo

In an npm, pnpm, yarn or bun workspace the install is hoisted to the root. `blastit dev` checks `node_modules/vite` in the Blastfile's folder, then in each folder above it, nearest first, and stops at the workspace root: the first folder with a lockfile, a `pnpm-workspace.yaml`, or a `package.json` with `workspaces`. A member with its own lockfile is its own root.

```text
repo/                    package.json with "workspaces": ["apps/*"], vite, a lockfile
└── apps/web/            Blastfile, vite.config.ts, index.html
```

```console
$ cd repo && npm install        # the workspace root
$ cd apps/web && blastit dev    # open the URL it prints
```

```text title="Blastfile"
entrypoint vite "vite.config.ts"

view site "/*" {
}
```

```mermaid
flowchart LR
    web["apps/web"] -->|"no"| apps["apps"] -->|"no"| root["repo: workspace root"]
    web & apps & root -->|"yes"| run(["Vite runs"])
    root -->|"no"| stop(["refused: search stops here"])
```

!!! note "Dev only, bounded at the root"

    Production and `blastit check` never load Vite. Outside the Blastfile's folder the search reads only that one Vite package, never anything above the workspace root, and a link out of the root does not count. Vite's file access is its default, the workspace root, and `.env*` stays denied.

## Requests

With Vite, Vite's middleware runs first on every request. A request Vite does not answer reaches the entry the `Blastfile` names, if it names one. The entry loads on the first request it receives, not at boot. A named entry whose file is missing answers `404` until the file exists, with no restart. A file that exists but fails to load answers `500`, and the next request retries the load.

In a `blastit dev` boot that has a Node view, a dispatched request may take up to `BLASTIT_PROBE_TIMEOUT_MS` (default 120 s) instead of `BLASTIT_REQUEST_TIMEOUT`; every route of that boot gets the longer wait, and production keeps `BLASTIT_REQUEST_TIMEOUT`. Each `404` and `500` sentence, with its fix, is in [troubleshooting](troubleshooting.md#dev-with-vite).

## Saving changes

```mermaid
sequenceDiagram
    you->>blastit: save a module Vite loaded
    blastit->>view: hot file changed
    view->>browser: HMR update, same URL, same process
    you->>blastit: save vite.config.js
    blastit->>view: cold file changed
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
- [SvelteKit and React Router](scaffolds.md): scaffold each one, then run it under `blastit dev`.
- [Websockets](websockets.md): `upgrade` exports, and heartbeats that keep a dev socket open.
- [Production](production.md): the prebuilt handler that `blastit` serves.
- [Security rules](security.md): what the view can and cannot reach.
- [Troubleshooting](troubleshooting.md): each refusal and its fix.
