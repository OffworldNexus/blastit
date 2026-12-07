# The Blastfile for Vite

`entrypoint vite` names a Vite project, so the project needs no handler file. The file keeps its views, and each view holds its own grants, as in every Blastfile. This page gives the three forms and what each one means in `blastit dev` and in production.

## The three forms

```text
entrypoint vite
entrypoint vite "web/vite.config.ts"
entrypoint vite "web/vite.config.ts" "build/handler.js"
```

| Form | `blastit dev` | Production (`blastit`, and `check`) |
|---|---|---|
| `entrypoint vite` | Vite's own config lookup in the Blastfile's folder; Vite itself may be installed at the workspace root ([monorepo](monorepo.md)) | The convention: `dist/` for a Vite front end, `build/handler.js` for SvelteKit with `adapter-node` |
| `entrypoint vite "<config>"` | That config, and its folder is Vite's root | The same convention, read from `package.json` beside the Blastfile |
| `entrypoint vite "<config>" "<target>"` | That config; the target is ignored | The target, as the override below describes |

## The target

The target is the one override. It replaces the production convention and nothing else: the build command is still the one your lockfile selects, and blastit never runs it. A target ending in `.mjs`, `.js` or `.cjs` is a server module, checked by the [Node gate](../node/production.md). Any other target is a folder of built static files, served at `/` with `index.html` as the fallback, and it needs no Node.

The convention also refuses Nitro, Nuxt, Next, Astro, Express, Fastify, Koa, Hono, React Router, Solid Start, TanStack Start and Remix. Each of them takes the override. A convention refusal prints the override line to write.

## Without an entrypoint

Without the `entrypoint` line, the Blastfile holds only the view:

```text title="Blastfile"
view site "/*" {
}
```

`blastit dev` still runs Vite when Vite is installed beside the Blastfile or at its workspace root, and Vite answers every request. Production refuses that file.

!!! note "Declare the line in every deployed file"

    Declare `entrypoint vite` in any file you deploy. A Blastfile without it runs Vite in `blastit dev` only.

A server module named by the target is probed before it serves, as [What a Node entry must export](../node/entry.md#what-blastit-checks-before-it-serves) describes.

```mermaid
flowchart LR
    line["entrypoint vite"] --> dev["blastit dev: Vite from the config"]
    line --> prod["blastit: the target decides"]
    prod --> folder["folder: static mount at /"]
    prod --> server["server module: Node gate, probe, serve"]
```

## Where next

- [blastit dev](dev.md): Vite inside the view, and the forms it runs.
- [Vite in a monorepo](monorepo.md): the search for the Vite install.
- [SvelteKit and React Router](scaffolds.md): the scaffolds these forms serve.
- [Production](production.md): which output is served, and the lockfile build.
- [Troubleshooting](troubleshooting.md): each `entrypoint vite` refusal and its fix.
- [The Blastfile for Node](../node/blastfile.md): a fuller Blastfile with a server file of your own.
- [The Blastfile reference](../../reference/blastfile.md) describes every top-level block.
