# Node troubleshooting

Find the sentence you see in the table, then apply its fix. A production boot prints `blastit: <sentence>` and exits `1` before anything listens. `blastit check` prints `blastit check: <sentence>` and exits `2` on a stale or missing build. The view's own lines keep their `blastit view:` prefix. Refusals for a Vite project are in [Vite troubleshooting](../vite/troubleshooting.md).

```mermaid
flowchart LR
    seen(["what you see"]) -->|"before listen"| gate["gate: node, build, owners"]
    seen -->|"before READY"| probe["probe view: entry export"]
    seen -->|"on a request"| live["live view: websocket, 502"]
```

## Production refusals: `blastit: <sentence>`, exit 1

| Symptom (the sentence) | Cause | Fix |
|---|---|---|
| `no Node view shim (libblastit_node-x86_64-gnu.node) beside the blastit executable` | The shim is missing from beside `blastit`. | Install the `blastit-node` package or the release archive ([Node views](../../install.md#node-views)). A file you copy in must be owned by root and not group- or other-writable. |
| `node at /usr/bin/node is v20.11.0; Node 22 or later is required: install Node 22 or later (NodeSource packages it), or set BLASTIT_NODE to a Node 22+ binary` | The `node` found is older than 22. | Install Node 22 or later, or point `BLASTIT_NODE` at one. |
| ``node at /usr/bin/node did not print a Node version for `--version`: install Node 22 or later (NodeSource packages it), or set BLASTIT_NODE to its path`` | The file found is not a Node binary. | Point `BLASTIT_NODE` at a real Node binary. |
| `BLASTIT_NODE: /opt/node does not exist or is not an executable file; point it at Node 22 or later` | The path is wrong, or the file lacks an execute bit. | Correct the path, or `chmod +x` it. |
| `no node found in /usr/local/bin or /usr/bin: install Node 22 or later (NodeSource packages it), or set BLASTIT_NODE to its path` | Production found no `node` in its two fixed folders. | Install Node there, or set `BLASTIT_NODE`. |
| `no node found on PATH: install Node 22 or later (NodeSource packages it), or set BLASTIT_NODE to its path` | `dev` or `check` found no absolute `PATH` entry with `node`. | Put Node on `PATH`, or set `BLASTIT_NODE`. |
| `no node found on PATH: /usr/local/bin/node is a dangling symbolic link to /opt/node-22/bin/node; install Node 22 or later (NodeSource packages it), or set BLASTIT_NODE to its path` | A link on `PATH` names a file that is gone. | Repair or remove the link, or set `BLASTIT_NODE`. |
| `dist/server/handler.mjs is missing; run npm run build first` | The build has not written the entry. The command named follows the lockfile. | Run the build command the sentence names. |
| `dist/server/handler.mjs is older than src/routes/+page.ts; run npm run build first` | A source file is newer than the built entry. | Rebuild and redeploy the new output. |
| `dist/server/handler.mjs is missing; package.json has no scripts.build: add the script that writes the entry` | `package.json` has no `scripts.build`. | Add the script that writes the entry. |
| `dist/server/handler.mjs is missing; add the lockfile your package manager writes (pnpm-lock.yaml, yarn.lock, bun.lock or package-lock.json) beside the Blastfile, so blastit can name the build` | No lockfile sits beside the Blastfile. | Add the lockfile your package manager writes. |
| `dist/server/handler.mjs is older than pnpm-lock.yaml; pnpm-lock.yaml and package-lock.json disagree on the build command: keep one lockfile beside the Blastfile` | Several lockfiles name different build commands. | Keep one lockfile. |
| `dist/server/handler.mjs is not a file; the entry is the built module` | The entry path is a folder, or a link to one. | Point the entry at the built file. |
| `dist/server/handler.mjs is missing; package.json is not valid JSON: fix it, then run the build` | `package.json` does not parse. | Fix the JSON. |
| `blastit check: the check suite runs Python tests (pytest), but this app's entrypoint is Node, and Node has no test runner yet, so nothing ran: run blastit dev to serve it` (exit `2`) | The Node gate passed, and `check` stops on purpose: a Node entry has no test runner, so no suite runs. Do not add pytest for a Node-only project. | Run `blastit dev` and request the app, as the [quick start](index.md) shows. |

## Entry and views

Under `blastit dev` with live reload on, an entry that fails on first boot (a syntax error, a top-level `throw`, a missing package, no usable export, or a load that outlives `BLASTIT_PROBE_TIMEOUT_MS`) prints its sentence once as a warning. The server keeps listening, and each request answers `500` with the error page until a save loads ([Node, your own server](index.md#blastit-dev)). Production refuses the boot before anything listens, as the tables show.

| Symptom (the sentence) | Cause | Fix |
|---|---|---|
| `blastit view: vite dev server in the view; the entry loads on the first request Vite passes on` | `blastit dev` found Vite, and a server file named by `entrypoint node` loads on the first request. | Expected. The first request is slow, and an error in that file shows there. |
| `blastit view: vite dev server in the view; no entry: Vite answers every request` | `blastit dev` found Vite by the search, and the Blastfile names no entrypoint, so Vite serves the view. | Expected. Nothing to fix. Name a server file with `entrypoint node "<file>"` if you want one to answer ([Node, your own server](index.md)). |
| ``blastit dev: found Vite in <where>, but there is no vite.config.* or index.html for it to serve; add a vite.config.js (or an index.html), or name a server file with entrypoint node "<file>"`` (`blastit dev` exits `1`) | Vite is found by the search, and the Blastfile has views and no `entrypoint` or `app`, but neither a `vite.config.*` nor an `index.html` sits beside the Blastfile ([Vite troubleshooting](../vite/troubleshooting.md#dev-with-vite)). | Add a `vite.config.js` (or `.mjs`, `.cjs`, `.ts`, `.mts` or `.cts`) or an `index.html` beside the Blastfile, or name the config with `entrypoint vite "<config>"`. |
| ``GET / answers `500` with `blastit dev: the entry "<entry>" did not load; the error is in this terminal.`, and the view's stderr says `blastit view: the entry did not load: <first line of the error>` `` | Under `blastit dev` with Vite, the file `entrypoint node` names exists, and loading it threw: a syntax error, or an import that does not resolve. | Fix the error the terminal line names. The next request loads the file again. |
| ``blastit dev: nothing answers GET <path>: no file in this project matches it, and the entrypoint node "<entry>" does not exist.`` (`404`, `text/plain`) | Under `blastit dev` with Vite, Vite has no file for the path, and the file `entrypoint node` names is missing. An entry under `dist/` exists only after `npm run build`. | Build the file the Blastfile names, or correct the path. The `404` ends once the file exists, with no restart. |
| ``blastit dev: your handler threw (<ErrorName>); the error is in this terminal.`` (`500`) | The entry's `handler` or `default` threw while it answered. | Read the terminal line `blastit view: stream <id> failed:` and fix the code it names. |
| ``Node entry "<path>": exports "named"; add export function handler(req, res) or export default { fetch }`` | The entry exports no `handler` or `default` that blastit serves. | Export `handler` or `default`, as in the [quick start](index.md). |
| ``Node entry "<path>": "handler" is not a (req, res) function or an object with fetch`` | `handler` or `default` exists but has the wrong shape. | Make it a `(req, res)` function or an object with `fetch`. |
| ``Node entry "<path>": exports nothing; add export function handler(req, res) or export default { fetch }`` | The entry has no exports. | Add an export. |
| ``Node entry "<path>": the Node app did not finish loading within 120000 ms (set by BLASTIT_PROBE_TIMEOUT_MS, in milliseconds; 120000 by default), so it was stopped; raise BLASTIT_PROBE_TIMEOUT_MS if this app needs longer to start`` | The entry's top-level code takes longer than the limit to load in the probe view. Under `blastit dev` with live reload on, the server keeps running and requests answer the error page instead; production refuses the boot. | Raise `BLASTIT_PROBE_TIMEOUT_MS`, or make the top-level code load faster; it runs once at boot. |
| ``Node entry "<path>": the entry did not load: <class>: <first line of the error> (<file>:<line>)`` under `blastit dev` (the location only when Node reports one; a missing package adds `; install it in the project`) | The entry failed on first boot under `blastit dev`: a syntax error, a top-level `throw`, or an import that does not resolve. The server keeps running, and requests answer the page until a save loads. | Fix the error the sentence names; the next save that loads is served. Production keeps the generic sentence below. |
| ``Node entry "<path>": the entry did not load: <class>: <first line of the error> (<file>:<line>); requests answer an error page until a save that loads`` (a save made under `blastit dev`) | The saved entry does not load: a syntax error, a throw while it loads, or an import that does not resolve. The page carries that line, and every request answers `500` until a save loads. | Fix the error the line names. The next save that loads is served. |
| ``Node entry "<path>": the view stopped (<status>) before it reported READY while loading the entry; its own error is not copied here, so run `node <entry file>` from the project to see what it prints`` | The probe view exited while loading and printed no line blastit can quote. | Run `node <entry file>` from the project to see its error. |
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

## Websockets and requests

| Symptom | Cause | Fix |
|---|---|---|
| A request with a body answers `413` (no sentence is printed) | The view declares no `body` clause. | Add one: `body raw unvalidated` when the framework parses its own body, or `body json` or `body form`. |
| `no upgrade export in <entry>, so this websocket is refused with 403` (`<entry>` is the entry's file name) | The Node view has no `upgrade` export, so the upgrade is refused with `403`. | Add the `upgrade` export, as in [Websockets](websockets.md). |
| An upgrade answers `501` (no sentence is printed) | The route is a Python or PHP view, and neither takes a websocket. | Send the socket to a Node view. |
| An upgrade answers `404` (no sentence is printed) | The path is a static file, or no view matches it. | Route the path to a Node view with an `upgrade` export. |
| A request answers `502` (no sentence is printed) | The view that served it died mid-request. | Read the boot log for the view's own error. |
| The app's port does not answer (no sentence is printed) | Blastit serves only the entry's `handler` or `default`, and a port the app opens itself is not a Blastit route. Without `egress any` the view cannot create a socket, so `listen()` fails. | Export `handler` or `default`, and serve the app through its route ([An app that calls `listen()`](blastfile.md#an-app-that-calls-listen)). |

!!! note "Exit codes"

    A boot refusal exits `1`, and `blastit check` exits `2` on a stale or missing build. The `check` refusals print the same sentences as boots, after `blastit check:`.

## Where next

[Production](production.md) gives the Node gate and the server-module boot. [Ownership rules](security.md) lists the ownership rules. [Vite troubleshooting](../vite/troubleshooting.md) covers the Vite refusals, and [Websockets](websockets.md) covers the upgrade export.
