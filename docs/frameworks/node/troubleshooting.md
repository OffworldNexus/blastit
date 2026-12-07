# Node troubleshooting

Find the sentence you see in the table, then apply its fix. A production boot prints `blastit: <sentence>` and exits `1` before anything listens. `blastit check` prints `blastit check: <sentence>` and exits `2` on a stale or missing build. The view's own lines keep their `blastit view:` prefix.

```mermaid
flowchart LR
    seen(["what you see"]) -->|"before listen"| gate["gate: node, build, owners"]
    seen -->|"before READY"| probe["probe view: entry export"]
    seen -->|"on a request"| live["live view: websocket, 502"]
```

## Production refusals: `blastit: <sentence>`, exit 1

| Symptom (the sentence) | Cause | Fix |
|---|---|---|
| ``blastit dev: manifest ./Blastfile: 3:12: expected `python` or `php`, found `node` `` | This `blastit` is 0.2.1 or earlier: `entrypoint node` and `entrypoint vite` are listed under Unreleased in the CHANGELOG, after 0.2.1. | Use a build from after that release; `blastit --version` says which build you have. |
| `no Node view shim (libblastit_node-x86_64-gnu.node) beside the blastit executable: install the blastit-node package (apt-get or dnf install blastit-node; it needs Node 22 or later) or the release archive, which both ship it; from a source checkout run make install` | The shim is missing from beside `blastit`. | Releases after 0.2.1 ship it in the `blastit-node` package and the release archive. From a source checkout `make install` stages it beside `blastit`; with 0.2.1, build it with `make node-shim`, then copy the file beside `blastit`, owned by root and not group- or other-writable. |
| `node at /usr/bin/node is v20.11.0; Node 22 or later is required: install Node 22 or later, or set BLASTIT_NODE to a Node 22+ binary` | The `node` found is older than 22. | Install Node 22, 24 or 26, or point `BLASTIT_NODE` at one. |
| ``node at /usr/bin/node did not print a Node version for `--version`: install Node 22 or later, or set BLASTIT_NODE to its path`` | The file found is not a Node binary. | Point `BLASTIT_NODE` at a real Node binary. |
| `BLASTIT_NODE: /opt/node does not exist or is not an executable file; point it at Node 22 or later` | The path is wrong, or the file lacks an execute bit. | Correct the path, or `chmod +x` it. |
| `no node found in /usr/local/bin or /usr/bin: install Node 22 or later, or set BLASTIT_NODE to its path` | Production found no `node` in its two fixed folders. | Install Node there, or set `BLASTIT_NODE`. |
| `no node found on PATH: install Node 22 or later, or set BLASTIT_NODE to its path` | `dev` or `check` found no absolute `PATH` entry with `node`. | Put Node on `PATH`, or set `BLASTIT_NODE`. |
| `no node found on PATH: /usr/local/bin/node is a dangling symbolic link to /opt/node-22/bin/node; install Node 22 or later, or set BLASTIT_NODE to its path` | A link on `PATH` names a file that is gone. | Repair or remove the link, or set `BLASTIT_NODE`. |
| `dist/server/handler.mjs is missing; run npm run build first` | The build has not written the entry. The command named follows the lockfile. | Run the build command the sentence names. |
| `dist/server/handler.mjs is older than src/routes/+page.ts; run npm run build first` | A source file is newer than the built entry. | Rebuild and redeploy the new output. |
| `dist/server/handler.mjs is missing; package.json has no scripts.build: add the script that writes the entry` | `package.json` has no `scripts.build`. | Add the script that writes the entry. |
| `dist/server/handler.mjs is missing; add the lockfile your package manager writes (pnpm-lock.yaml, yarn.lock, bun.lock or package-lock.json) beside the Blastfile, so blastit can name the build` | No lockfile sits beside the Blastfile. | Add the lockfile your package manager writes. |
| `dist/server/handler.mjs is older than pnpm-lock.yaml; pnpm-lock.yaml and package-lock.json disagree on the build command: keep one lockfile beside the Blastfile` | Several lockfiles name different build commands. | Keep one lockfile. |
| `dist/server/handler.mjs is not a file; the entry is the built module` | The entry path is a folder, or a link to one. | Point the entry at the built file. |
| `dist/server/handler.mjs is missing; package.json is not valid JSON: fix it, then run the build` | `package.json` does not parse. | Fix the JSON. |
| `<python path>: pytest is not installed in the interpreter blastit runs on; install pytest: uv add --dev pytest` | `blastit check` runs the project's pytest suite, and its interpreter has no pytest, even on a Node-only project. | Run `uv add --dev pytest`, or skip `check` for a Node-only project. |

## Entry and views

| Symptom (the sentence) | Cause | Fix |
|---|---|---|
| ``GET / answers `500` with `blastit dev: the entry "<entry>" did not load; the error is in this terminal.`, and the view's stderr says `blastit view: the entry did not load: <first line of the error>` `` | Under `blastit dev` with Vite, the file `entrypoint node` names exists, and loading it threw: a syntax error, or an import that does not resolve. | Fix the error the terminal line names. The next request loads the file again. |
| ``blastit dev: nothing answers GET <path>: no file in this project matches it, and the entrypoint node "<entry>" does not exist.`` (`404`, `text/plain`) | Under `blastit dev` with Vite, Vite has no file for the path, and the file `entrypoint node` names is missing. An entry under `dist/` exists only after `npm run build`. | Build the file the Blastfile names, or correct the path. The `404` ends once the file exists, with no restart. |
| ``blastit dev: nothing answers GET <path>: no file in this project matches it.`` (`404`) | Vite has no file for the path, and the Blastfile names no entry to answer it. The sentence adds `there is no index.html to serve for a page request` when the project has no `index.html`. | Add the page, or request a path that exists. |
| ``blastit dev: your handler threw (<ErrorName>); the error is in this terminal.`` (`500`) | Under `blastit dev` with Vite, the entry's `handler` or `default` threw while it answered. | Read the terminal line `blastit view: stream <id> failed:` and fix the code it names. |
| ``blastit dev: Vite could not transform this request (<ErrorName>); the error is in this terminal.`` (`500`) | Vite's own transform of a request it passes on failed, for example a file with a syntax error. | Read the terminal line `blastit view: stream <id> failed:` and fix the file it names. |
| ``Node entry "<path>": exports "named"; add export function handler(req, res) or export default { fetch }`` | The entry exports no `handler` or `default` that blastit serves. | Export `handler` or `default`, as in [Vite & Node](index.md). |
| ``Node entry "<path>": "handler" is not a (req, res) function or an object with fetch`` | `handler` or `default` exists but has the wrong shape. | Make it a `(req, res)` function or an object with `fetch`. |
| ``Node entry "<path>": exports nothing; add export function handler(req, res) or export default { fetch }`` | The entry has no exports. | Add an export. |
| ``Node entry "<path>": the Node app did not finish loading within 120000 ms (set by BLASTIT_PROBE_TIMEOUT_MS, in milliseconds; 120000 by default), so it was stopped; raise BLASTIT_PROBE_TIMEOUT_MS if this app needs longer to start`` | The entry's top-level code takes longer than the limit to load in the probe view. | Raise `BLASTIT_PROBE_TIMEOUT_MS`, or make the top-level code load faster; it runs once at boot. |
| ``Node entry "<path>": the view stopped (<status>) before it reported READY while loading the entry; its own error is not copied here, so run `node <entry file>` from the project to see what it prints`` | The probe view exited while loading. | Run `node <entry file>` from the project to see its error. |
| `entry /srv/app/dist/server/handler.mjs was replaced after boot (its contents or metadata changed (ctime)); restart blastit so the pins are taken again` | The file changed after blastit pinned it. | Restart `blastit`. |
| `the node binary (/usr/bin/node) has an access ACL that can grant write; run setfacl -b` | Production found an access ACL on the `node` binary. | Run `setfacl -b` on it. |

## Ownership and mode refusals

| Symptom (the sentence) | Cause | Fix |
|---|---|---|
| `the node binary (/usr/bin/node) is other-writable (mode 777, owned by uid 0). Fix: chmod go-w /usr/bin/node.` | The `node` binary can be written by others. | Run the `chmod` the sentence names. |
| `the node binary (/usr/bin/node) could be replaced by another uid: /usr/bin/node is a file owned by uid 1000; only root or init's uid (0) may own it. Fix: chown root /usr/bin/node.` | The binary is owned by a uid other than root. | Run the `chown` the sentence names. |
| `the node binary (/usr/local/bin/node) could be replaced by another uid: /usr/local/bin/node is a symbolic link owned by uid 1000; only root or init's uid (0) may own it. Fix: chown -h root /usr/local/bin/node.` | A link on the `node` path is owned by another uid. | Run `chown -h root` on the link, as the sentence names. |
| `the tree (/srv/app) could be replaced by another uid: /srv/app is a folder owned by uid 1000; only root or init's uid (0) may own it. Fix: chown root /srv/app.` | A folder on the Blastfile's path is owned by another uid. | Run the `chown` the sentence names. |
| `/tmp/app is group- or other-writable (a temporary folder such as /tmp is the usual one). Fix: chmod go-w /tmp/app.` | A folder on the path is group- or other-writable. | Run the `chmod` the sentence names. |
| `node: the shim /usr/local/bin/libblastit_node-x86_64-gnu.node (mode 666) is group- or other-writable; production refuses it. Fix: chmod go-w on the file(s) named above` | `dev` or `check` prints this advisory; production refuses the same file. | Run `chmod go-w` on the file it names. |

## Dev with Vite

| Symptom (the sentence) | Cause | Fix |
|---|---|---|
| `blastit view: vite dev server in the view; the entry loads on the first request Vite passes on` | `blastit dev` found Vite, and the entry loads on the first request. The first request is slow, and an entry error shows there. | Expected. Point the Blastfile at a source entry, or run `npm run build` first when it names `dist/`. |
| `blastit view: vite dev server in the view (entrypoint vite): Vite answers every request` | `blastit dev` runs the Vite the Blastfile declares with `entrypoint vite`. Vite runs first on every request; a path no Vite file matches gets Blastit's `nothing answers GET … 404` (the row for that sentence is above). | Expected. Nothing to fix. |
| `blastit view: vite dev server in the view; no entry: Vite answers every request` | `blastit dev` found Vite by the search, and the Blastfile names no entrypoint, so Vite serves the view. | Expected. Nothing to fix. Name a file with `entrypoint node "<file>"` if you want one to answer. |
| ``blastit view: serving the handler export`` or ``blastit view: serving the default export`` | The search finds no `node_modules/vite` from the Blastfile's folder up to the workspace root, so the view serves the entry as it is. The name is whichever export it serves. | Install Vite 6 or later where the search looks ([monorepo](dev.md#a-vite-app-in-a-monorepo)) if you want Vite; otherwise this is the expected line. |
| `vite 5.4.0 is installed; blastit dev needs vite 6 or later` | The Vite in `node_modules` is older than 6. | Upgrade Vite in the project. |
| ``blastit dev: found Vite in <where>, but this build has no Node support (built without feature "node"), so it cannot serve a Vite project; build with the node feature`` (`blastit dev` exits `1`) | `<where>` is `node_modules beside the Blastfile`, or `<folder>/node_modules` when a workspace root holds the install. This `blastit` was built without the `node` feature, so it has no Node view to serve Vite. | Use a release `blastit` that has Node support, or build one with `cargo build -p blastit`, whose default features include `node`. |
| ``blastit dev: found Vite in <where>, but there is no vite.config.* or index.html for it to serve; add a vite.config.js (or an index.html), or name a server file with entrypoint node "<file>"`` (`blastit dev` exits `1`) | Vite is found by the search, and the Blastfile has views and no `entrypoint` or `app`, but neither a `vite.config.*` nor an `index.html` sits beside the Blastfile. | Add a `vite.config.js` (or `.mjs`, `.cjs`, `.ts`, `.mts` or `.cts`) or an `index.html` beside the Blastfile, or name the config with `entrypoint vite "<config>"`. |
| ``blastit dev: a Vite config (vite.config.*) sits beside the Blastfile, but Vite is not installed in <start>/node_modules or up to the workspace root <root>; install vite with your package manager in <root> (or in <start>), then start blastit dev again`` (`blastit dev` exits `1`; with no workspace root above `<start>`, the sentence reads `…but Vite is not installed in <start>/node_modules; run your package manager's install there, then start blastit dev again`) | The Blastfile has views and no `entrypoint` or `app`, a `vite.config.*` sits beside it, and no Vite is reachable from the Blastfile's folder up to the workspace root. `<start>` is the Blastfile's folder. | Install vite with your package manager in `<root>` (or in `<start>`), then start `blastit dev` again. |
| ``BLASTIT_APP: the WSGI callable (`module:attribute`) is required`` (`blastit dev` exits `1`) | The Blastfile has views and no `entrypoint` or `app`, no Vite is reachable from the Blastfile's folder up to the workspace root, and the folder has no `vite.config.*`. An `index.html` alone gets this sentence and no Vite sentence. Production refuses the same file. | Install vite with your package manager where the search looks (in the Blastfile's folder, or in the workspace root), and add a `vite.config.*` beside the Blastfile. A Python or PHP app declares its own `entrypoint`; a Node server names its file with `entrypoint node`, as [Vite & Node](index.md) shows. |
| Vite's own warning about an ESM `vite.config.js`, printed in the terminal | `npm init -y` writes a CommonJS `package.json`, so a `vite.config.js` is read as CommonJS. | Set `"type": "module"` in `package.json`, or rename the config to `vite.config.mjs`. |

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

## Websockets and requests

| Symptom | Cause | Fix |
|---|---|---|
| A request with a body answers `413` (no sentence is printed) | The view declares no `body` clause. | Add one: `body raw unvalidated` when the framework parses its own body, or `body json` or `body form`. |
| `no upgrade export in <entry>, so this websocket is refused with 403` (`<entry>` is the entry's file name) | The Node view has no `upgrade` export, so the upgrade is refused with `403`. | Add the `upgrade` export, as in [Websockets](websockets.md). |
| An upgrade answers `501` (no sentence is printed) | The route is a Python or PHP view, and neither takes a websocket. | Send the socket to a Node view. |
| An upgrade answers `404` (no sentence is printed) | The path is a static file, or no view matches it. | Route the path to a Node view with an `upgrade` export. |
| A request answers `502` (no sentence is printed) | The view that served it died mid-request. | Read the boot log for the view's own error. |
| The app's port does not answer (no sentence is printed) | Blastit serves only the entry's `handler` or `default`, and a port the app opens itself is not a Blastit route. Without `egress any` the view cannot create a socket, so `listen()` fails. | Export `handler` or `default`, and serve the app through its route, as [Production](production.md) describes. |

!!! note "Exit codes"

    A boot refusal exits `1`, and `blastit check` exits `2` on a stale or missing build. The `check` refusals print the same sentences as boots, after `blastit check:`.

## Where next

[Production](production.md) gives the boot order and the build command. [Security](security.md) lists the ownership rules. [Dev](dev.md) covers `blastit dev` with Vite, and [Websockets](websockets.md) covers the upgrade export.
