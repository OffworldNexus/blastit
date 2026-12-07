# blastit dev with Vite

`blastit dev` serves your source on one URL. Vite runs inside the Node view, so there is no second process and no second port. The quick start is on [Vite & SvelteKit](index.md).

## When Vite runs

Vite runs only in `blastit dev`, and only when both conditions hold:

| Condition | Where it is checked |
|---|---|
| Vite 6 or later is installed | `node_modules/vite/package.json`, searched up to the workspace root ([monorepo](monorepo.md)) |
| A Vite config or an `index.html` sits beside the `Blastfile` | `vite.config.js`, `.mjs`, `.cjs`, `.ts`, `.mts` or `.cts`, or `index.html` |

An older Vite stops the boot. The message names the version you have, for example `vite 5.4.0 is installed; blastit dev needs vite 6 or later`.

With `entrypoint vite` the file says so, and its refusals name the path: a Vite the search does not find, or a config that does not exist, stops the boot with exit `1`. [Troubleshooting](troubleshooting.md#entrypoint-vite-refusals) lists each sentence.

`npm init -y` writes a CommonJS package. Vite then warns about an ESM `vite.config.js`, so set `"type": "module"` in `package.json`.

## Without an entrypoint

With no `entrypoint` line, Vite answers every request: `index.html` transformed with the HMR client, the modules, and the files of `public/`. A path with no extension that asks for a page (`Accept` with `text/html` or `*/*`) gets that `index.html`, so deep links work. The Blastfile form is in [The Blastfile for Vite](blastfile.md#without-an-entrypoint), and Vite's install may sit at a workspace root above the app ([Vite in a monorepo](monorepo.md)).

```mermaid
flowchart LR
    browser(["browser"]) -->|"GET, modules, assets"| http["blastit http"]
    http --> view["node view: Vite"]
    view -->|"index.html or a module"| page["transformed by Vite"]
    view -->|"nothing matches"| nf["404: says what is missing"]
    browser -.->|"HMR socket, same URL"| http
```

## Requests

Vite's middleware runs first on every request. A request Vite does not answer is passed on: when the Blastfile names a server file, that file answers it ([Node, your own server](../node/index.md#blastit-dev)); otherwise blastit answers `404`.

The first request can take longer than the others while Vite starts inside the view. In a `blastit dev` boot with a Node view, a dispatched request waits up to `BLASTIT_PROBE_TIMEOUT_MS` (120 s by default) instead of `BLASTIT_REQUEST_TIMEOUT`. Production keeps `BLASTIT_REQUEST_TIMEOUT`.

| Symptom | Cause |
|---|---|
| A path nothing answers gets `404` with `blastit dev: nothing answers GET /x: no file in this project matches it.` | Vite has no file for the path, and the Blastfile names no server file to answer it. Add the page, or request a path that exists. The sentence adds `there is no index.html to serve for a page request` when the project has no `index.html`. |
| `500` with `blastit dev: Vite could not transform this request (<ErrorName>); the error is in this terminal.` | Vite's own transform of a request it passes on failed, for example a file with a syntax error. Read the terminal line `blastit view: stream <id> failed:` and fix the file it names. |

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

## SvelteKit form origins

SvelteKit's dev server skips its form-origin check; `blastit` in production enforces it. Test form posts against a production boot before you ship.

## Network and uid

!!! warning "One uid, not a sandbox"

    Every view shares your uid in `blastit dev`, so any process can read `.env`. Use a throwaway database.

`--host` binds beyond loopback. Without `BLASTIT_DEV_EXPOSE=1`, the boot refuses it, and the refusal reads:

```text
`--host 0.0.0.0` exposes `blastit dev` beyond loopback. The simulation has no authentication: anyone who reaches it drives every route as uid <your uid>. Set BLASTIT_DEV_EXPOSE=1 if that is what you want
```

`blastit dev` accepts a `node` binary another uid can write and prints nothing about it. It prints one `node:` line when the shim or entry is group- or other-writable:

```text
node: the shim <path> (mode 666) is group- or other-writable; production refuses it. Fix: chmod go-w on the file(s) named above
```

Production refuses all of these, so fix the mode before you deploy.

## Where next

- [The Blastfile for Vite](blastfile.md): the three forms and the bare view.
- [Vite in a monorepo](monorepo.md): the workspace search, its layout and its bound.
- [SvelteKit and React Router](scaffolds.md): scaffold each one, then run it under `blastit dev`.
- [Node, your own server](../node/index.md#blastit-dev): the `blastit dev` rules for a server file.
- [Production](production.md): the build that `blastit` serves.
- [Ownership rules](../node/security.md): what the view can and cannot reach.
- [Troubleshooting](troubleshooting.md): each refusal and its fix.
