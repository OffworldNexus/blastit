# Vite troubleshooting

Find the sentence you see in the table, then apply its fix. A production boot prints `blastit: <sentence>` and exits `1` before anything listens. `blastit check` prints `blastit check: <sentence>` and exits `2` on a stale or missing build. A `blastit dev` refusal exits `1`. The view's own lines keep their `blastit view:` prefix. Refusals for a server file of your own are in [Node troubleshooting](../node/troubleshooting.md).

```mermaid
flowchart LR
    seen(["what you see"]) -->|"before listen"| folder["folder build: index.html, freshness"]
    seen -->|"before listen"| conv["convention: lockfile, override"]
    seen -->|"dev, at boot"| found["Vite: found, version, config"]
    seen -->|"dev, on a request"| req["404 or 500 from Vite"]
```

## Dev with Vite

| Symptom (the sentence) | Cause | Fix |
|---|---|---|
| `blastit view: vite dev server in the view; the entry loads on the first request Vite passes on` | `blastit dev` found Vite, and a server file named by `entrypoint node` loads on the first request. | Expected. The first request is slow, and an error in that file shows there ([Node troubleshooting](../node/troubleshooting.md#entry-and-views)). |
| `blastit view: vite dev server in the view (entrypoint vite): Vite answers every request` | `blastit dev` runs the Vite the Blastfile declares with `entrypoint vite`. Vite runs first on every request; a path no Vite file matches gets Blastit's `nothing answers GET … 404`. | Expected. Nothing to fix. |
| `blastit view: vite dev server in the view; no entry: Vite answers every request` | `blastit dev` found Vite by the search, and the Blastfile names no entrypoint, so Vite serves the view. | Expected. Nothing to fix. Name a server file with `entrypoint node "<file>"` if you want one to answer ([Node, your own server](../node/index.md)). |
| ``blastit view: serving the handler export`` or ``blastit view: serving the default export`` | The search finds no `node_modules/vite` from the Blastfile's folder up to the workspace root, so the view serves the entry as it is. The name is whichever export it serves. | Install Vite 6 or later where the search looks ([monorepo](monorepo.md)) if you want Vite; otherwise this is the expected line. |
| `vite 5.4.0 is installed; blastit dev needs vite 6 or later` | The Vite in `node_modules` is older than 6. | Upgrade Vite in the project. |
| ``blastit dev: found Vite in <where>, but this build has no Node support (built without feature "node"), so it cannot serve a Vite project; build with the node feature`` (`blastit dev` exits `1`) | `<where>` is `node_modules beside the Blastfile`, or `<folder>/node_modules` when a workspace root holds the install. This `blastit` was built without the `node` feature, so it has no Node view to serve Vite. | Use a release `blastit` that has Node support, or build one with `cargo build -p blastit`, whose default features include `node`. |
| ``blastit dev: found Vite in <where>, but there is no vite.config.* or index.html for it to serve; add a vite.config.js (or an index.html), or name a server file with entrypoint node "<file>"`` (`blastit dev` exits `1`) | Vite is found by the search, and the Blastfile has views and no `entrypoint` or `app`, but neither a `vite.config.*` nor an `index.html` sits beside the Blastfile. | Add a `vite.config.js` (or `.mjs`, `.cjs`, `.ts`, `.mts` or `.cts`) or an `index.html` beside the Blastfile, or name the config with `entrypoint vite "<config>"`. |
| ``blastit dev: a Vite config (vite.config.*) sits beside the Blastfile, but Vite is not installed in <start>/node_modules or up to the workspace root <root>; install vite with your package manager in <root> (or in <start>), then start blastit dev again`` (`blastit dev` exits `1`; with no workspace root above `<start>`, the sentence reads `…but Vite is not installed in <start>/node_modules; run your package manager's install there, then start blastit dev again`) | The Blastfile has views and no `entrypoint` or `app`, a `vite.config.*` sits beside it, and no Vite is reachable from the Blastfile's folder up to the workspace root. `<start>` is the Blastfile's folder. | Install vite with your package manager in `<root>` (or in `<start>`), then start `blastit dev` again. |
| ``BLASTIT_APP: the WSGI callable (`module:attribute`) is required`` (`blastit dev` exits `1`) | The Blastfile has views and no `entrypoint` or `app`, no Vite is reachable from the Blastfile's folder up to the workspace root, and the folder has no `vite.config.*`. An `index.html` alone gets this sentence and no Vite sentence. Production refuses the same file. | Install vite with your package manager where the search looks (in the Blastfile's folder, or in the workspace root), and add a `vite.config.*` beside the Blastfile. A Python or PHP app declares its own `entrypoint`; a Node server names its file with `entrypoint node`, as [Node, your own server](../node/index.md) shows. |
| ``blastit dev: Vite could not transform this request (<ErrorName>); the error is in this terminal.`` (`500`) | Vite's own transform of a request it passes on failed, for example a file with a syntax error. | Read the terminal line `blastit view: stream <id> failed:` and fix the file it names. |
| ``blastit dev: nothing answers GET <path>: no file in this project matches it.`` (`404`) | Vite has no file for the path, and the Blastfile names no server file to answer it. The sentence adds `there is no index.html to serve for a page request` when the project has no `index.html`. | Add the page, or request a path that exists. |

## entrypoint vite refusals

The sentence is the boot's, and `blastit check` prints it after `blastit check:`. The rows marked `dev` are `blastit dev` refusals, which exit `1`.

| Symptom (the sentence) | Cause | Fix |
|---|---|---|
| `dist/index.html is missing; run npm run build first; if your build writes elsewhere, name its folder: entrypoint vite "<config>" "<folder>"` | The folder the convention names is not built, or your build writes its output to another folder (custom outDir). The command follows the lockfile: `npm run build`, `pnpm run build`, `yarn build` or `bun run build`. | Run the build command the sentence names, or name the folder your build writes with the override line the sentence ends with. |
| `dist/index.html is missing; package.json has no scripts.build: add the script that writes the entry` (ends with the same hint as the row above) | `package.json` has no `scripts.build`. | Add the script. |
| `dist/index.html is missing; add the lockfile your package manager writes (pnpm-lock.yaml, yarn.lock, bun.lock or package-lock.json) beside the Blastfile, so blastit can name the build` (ends with the same hint) | No lockfile sits beside the Blastfile. | Add the lockfile your package manager writes. |
| `dist/index.html is missing; pnpm-lock.yaml and package-lock.json disagree on the build command: keep one lockfile beside the Blastfile` | Two lockfiles name different build commands. | Keep one lockfile. |
| `build/client/index.html is missing; add a package.json beside the Blastfile with a scripts.build that builds the entry` | An override folder is not built, and there is no `package.json` to name its build. | Add a `package.json` with a `scripts.build`. |
| `build/client/index.html is missing; package.json is not valid JSON: fix it, then run the build` | An override folder is not built, and `package.json` does not parse. | Fix the JSON. |
| `dist/index.html is older than src/main.ts; run npm run build first` | A source is newer than the built output, and the sentence names it. `index.html` and `public/` count as sources too. | Rebuild and redeploy the new output. |
| `entrypoint vite: cannot tell where express builds its server; name it: entrypoint vite "vite.config.js" "build/server/handler.mjs"` | A server framework (here `express`) is in `package.json`, and the sentence names it. `this project` means `package.json` is missing or is not valid JSON. | Write the override line the sentence prints, with your config and the file your build writes. |
| `entrypoint vite: package.json lists no vite, so blastit has no Vite build to serve; name the output: entrypoint vite "vite.config.ts" "build/server/handler.mjs"` | `package.json` names neither Vite nor a server framework. | Add `vite` as a dependency, or write the override line the sentence prints. |
| `manifest ./Blastfile: 1:1: entrypoint vite: must end in .js, .mjs, .cjs, .ts, .mts or .cts` | The config the Blastfile names has another ending. | Name a Vite config file with one of those endings. |
| `entrypoint vite: "." would publish the Blastfile's own folder, with its sources and package.json; name the folder your build writes, such as "dist"` (also `node_modules`, and a folder holding `package.json`, the Blastfile or `node_modules`) | The override names a folder that holds the project's own files, which production never publishes. | Name the folder your build writes. |
| `blastit check: warning: view "site" is not served: entrypoint vite serves the built folder "dist" at /` (a boot prints the same sentence as a manifest warning) | A folder build has no process for its views: the mount answers every path instead. | Expected. Serve the views through a server module with `entrypoint node`, or remove them. |
| `entrypoint vite: static "/" conflicts with the built folder dist, which entrypoint vite serves at /; remove one of them` | The Blastfile declares a `static "/"` mount. | Remove one of the two. |
| `build/handler.js is missing; run npm run build first` | SvelteKit with `adapter-node`: its server is not built. | Run the build. |
| `build/client/index.html is missing; run pnpm run build first` | The override folder is not built. | Run the build the lockfile names. |
| `entrypoint vite: this build has no Node support (built without feature "node"), so it cannot run the server build/handler.js; build with the node feature` | The target is a server module, and this `blastit` has no Node view. | Use a release with Node support, or `cargo build -p blastit`. |
| `manifest ./Blastfile: 1:1: entrypoint vite: must not contain ..` | The config or target is absolute, has a `..` segment, or has a backslash. | Write a path relative to the Blastfile. |
| `entrypoint vite: Vite is not installed in <start>/node_modules or up to the workspace root <root>; install vite with your package manager in <root> (or in <start>), then start blastit dev again` (`dev`; with no workspace root above `<start>`: `entrypoint vite: Vite is not installed in <start>/node_modules; run your package manager's install there, then start blastit dev again`) | The search finds no Vite from `<start>`, the config's folder, up to the workspace root. | Install vite with your package manager in `<root>` (or in `<start>`). |
| `entrypoint vite: there is no vite.config.* or index.html in <folder> for Vite to serve; add one, or name the config with entrypoint vite "<config>"` (`dev`) | The folder has no config and no page. | Add one, or name the config. |
| `no Vite config at "<path>"; the path is relative to the Blastfile's folder, and the file must exist` (`dev`) | The config the Blastfile names does not exist. | Correct the path. |
| `entrypoint vite: no view declares a route for Vite to serve; add one, such as view site "/*" {}` (`dev`) | The Blastfile has no view. | Add a view. |
| `BLASTIT_APP: the file runs Vite with entrypoint vite, and no app can run: unset BLASTIT_APP` (`dev`) | `BLASTIT_APP` is set. | Unset it. |

## Where next

[The Blastfile for Vite](blastfile.md) gives the three forms and the target, and [Production](production.md) gives the lockfile build and the folder checks. [blastit dev](dev.md) covers Vite inside the view. [Node troubleshooting](../node/troubleshooting.md) lists the refusals for a server file, and [Ownership rules](../node/security.md) lists the owner refusals.
