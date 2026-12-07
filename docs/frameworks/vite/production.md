# Vite in production

Production `blastit` serves what your build already wrote, and never builds it. It never runs Vite either: it reads `package.json` and the lockfile beside the Blastfile, then checks that the output exists and is fresh before anything listens.

```console
$ npm ci && npm run build        # as you, no root: lockfile install, then the build output
```

!!! warning "Production runs as root"

    `blastit` in production refuses an unprivileged boot before any check runs, because each view drops to its own uid. `blastit dev` is the one-uid simulation; [Deployments](../../deploy/index.md) covers a real install.

## Boot the build as root

This walkthrough boots a SvelteKit build with `adapter-node`, which is a server module. With `sudo`, copy the project to `/opt/x/app`, the `blastit` executable and its shim to `/opt/x/bin/`, and a Node 22+ binary to `/opt/x/node`. The Blastfile is `entrypoint vite` plus `view site "/*" { }` with no grants. Then give the tree to root and boot it. `BLASTIT_NODE` names the Node binary, because a host `node` older than 22 is refused.

```console
$ sudo chown -R root:root /opt/x && sudo chmod -R go-w /opt/x
$ cd /opt/x/app && sudo env BLASTIT_NODE=/opt/x/node /opt/x/bin/blastit
$ curl -i http://127.0.0.1:8080/        # from a second shell: 200 with the SvelteKit HTML
```

Production logs one JSON line per event and prints no URL. It logs a `ready` event once it listens on `0.0.0.0:8080`, and `/_app/immutable/` assets answer `200` too.

!!! note "What must be root-owned"

    The project, the `blastit` executable, the shim and the Node binary must be owned by root and not group- or other-writable. [Node ownership rules](../node/security.md) gives each rule, and [Release layout](../../deploy/release-layout.md) covers the deploy tree.

## Which output is served

| Your project | Blastfile | Production serves |
|---|---|---|
| A Vite front end, no server framework | `entrypoint vite` | `dist/` as one static mount at `/`, with `index.html` as the fallback. No Node is needed, and the file's views are dropped. |
| SvelteKit with `@sveltejs/adapter-node` | `entrypoint vite` | `build/handler.js`, through the [Node checks](../node/production.md) |
| Anything else: React Router, Nuxt, SvelteKit without `adapter-node` | `entrypoint vite "<config>" "<target>"` | The target you name: a `.mjs`, `.js` or `.cjs` file is a server module, anything else a folder |

SvelteKit's minimal scaffold uses `adapter-auto`, which writes no `build/handler.js`. Run `npm i -D @sveltejs/adapter-node`, change the import in `vite.config.ts` to the line below, and `npm run build` writes the handler.

```js title="vite.config.ts"
import adapter from '@sveltejs/adapter-node';
```

Production reads no config file. A Vite front end whose build writes somewhere other than `dist/` is refused: the refusal says `dist/index.html is missing` and hints the override line that names its folder. A project the convention cannot read is refused with one sentence that gives the override line to write ([Troubleshooting](troubleshooting.md#entrypoint-vite-refusals)).

## A folder build is checked

Before anything listens, a folder build is checked for its `index.html` and its freshness, then served:

```mermaid
flowchart LR
    folder(["folder build"]) --> fresh{"index.html present and fresh?"}
    fresh -- yes --> mount(["one static mount at /"])
    fresh -- no --> stop1(["refused: run the build"])
```

A failed check exits `1` at boot, and `blastit check` exits `2` on a stale or missing build. A static folder runs no suite.

## The build follows your lockfile

`blastit` names the build command but never runs it. The lockfile picks the package manager, and the command is that manager running `scripts.build`. There is no fallback, and the override names the output, never the command.

| Lockfile beside the Blastfile | Build command the refusal names |
|---|---|
| `pnpm-lock.yaml` | `pnpm run build` |
| `yarn.lock` | `yarn build` |
| `bun.lock` or `bun.lockb` | `bun run build` |
| `package-lock.json` | `npm run build` |

A stale build is refused with the newest source it is older than, for example `dist/index.html is older than src/main.ts; run npm run build first`. The sources are `package.json`, the lockfile, `vite.config.*`, `index.html`, `src/` and `public/`. A deploy that ships only the output is checked for existence only. A missing `scripts.build`, no lockfile, or several lockfiles that disagree are refused with the one piece to add; [Troubleshooting](troubleshooting.md) lists each sentence.

## A server module

A target ending in `.mjs`, `.js` or `.cjs` passes the Node checks before it serves: Node 22 or later, root ownership, the shim, and a probe view that reports `READY`. [Node in production](../node/production.md) gives those checks. The freshness rule above applies to the module the same way.

## Where next

- [The Blastfile for Vite](blastfile.md#the-target): the target override and the convention's refusals.
- [Node in production](../node/production.md): the Node checks for a server module, the shim and the Dockerfile.
- [Node ownership rules](../node/security.md): each ownership refusal and its fix.
- [Troubleshooting](troubleshooting.md): each `entrypoint vite` refusal and its fix.
- [blastit dev](dev.md): the same project from source, with Vite inside the view.
- [Deployments](../../deploy/index.md) and [CI/CD](../../ci.md) cover the rest of the path.
