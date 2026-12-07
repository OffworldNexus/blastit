# Node in production

Production `blastit` serves what your build already wrote, and never builds it. It never runs Vite or your JavaScript either: it reads `package.json` and the lockfile beside the Blastfile, then checks the output exists and is fresh before anything listens.

```console
$ npm ci && npm run build        # as you, no root: lockfile install, then the build output
```

!!! warning "Production runs as root"

    `blastit` in production refuses an unprivileged boot before any check runs, because each view drops to its own uid. `blastit dev` is the one-uid simulation; [Deployments](../../deploy/index.md) covers a real install.

## Boot the build as root

With `sudo`, copy the project to `/opt/x/app`, the `blastit` executable and its shim to `/opt/x/bin/`, and a Node 22+ binary to `/opt/x/node`. The Blastfile is `entrypoint vite` plus `view site "/*" { }` with no grants. Then give the tree to root and boot it; `BLASTIT_NODE` names the Node binary because a host `node` older than 22 is refused.

```console
$ sudo chown -R root:root /opt/x && sudo chmod -R go-w /opt/x
$ cd /opt/x/app && sudo env BLASTIT_NODE=/opt/x/node /opt/x/bin/blastit
$ curl -i http://127.0.0.1:8080/        # from a second shell: 200 with the SvelteKit HTML
```

Production logs one JSON line per event and prints no URL. It logs a `ready` event once it listens on `0.0.0.0:8080`, and `/_app/immutable/` assets answer `200` too.

!!! note "What must be root-owned"

    The project, the `blastit` executable, the shim and the Node binary must be owned by root and not group- or other-writable. The shim goes beside `blastit`. [Security](security.md) gives the ownership rules, and [A Node view](../../deploy/anything-else.md#node-view) covers the deploy layout.

## Which output is served

| Your project | Blastfile | Production serves |
|---|---|---|
| A Vite front end, no server framework | `entrypoint vite` | `dist/` as one static mount at `/`, with `index.html` as the fallback. No Node is needed, and the file's views are dropped. |
| SvelteKit with `@sveltejs/adapter-node` | `entrypoint vite` | `build/handler.js`, through the Node gate |
| Anything else: React Router, Nuxt, SvelteKit without `adapter-node` | `entrypoint vite "<config>" "<target>"` | The target you name: a `.mjs`, `.js` or `.cjs` file is a server module, anything else a folder |

SvelteKit's minimal scaffold uses `adapter-auto`, which writes no `build/handler.js`. Run `npm i -D @sveltejs/adapter-node`, change the import in `vite.config.ts` to the line below, and `npm run build` writes the handler.

```js title="vite.config.ts"
import adapter from '@sveltejs/adapter-node';
```

Production reads no config file. A Vite front end whose build writes somewhere other than `dist/` is refused: the refusal says `dist/index.html is missing` and hints the override line that names its folder. A project the convention cannot read is refused with one sentence that gives the override line to write ([Troubleshooting](troubleshooting.md#entrypoint-vite-refusals)).

## What a production boot checks

Every check runs before anything listens. The output is chosen first, and only a server module reaches the Node checks.

A folder build is checked for its `index.html` and its freshness, then served:

```mermaid
flowchart LR
    folder(["folder build"]) --> fresh{"index.html present and fresh?"}
    fresh -- yes --> mount(["one static mount at /"])
    fresh -- no --> stop1(["refused: run the build"])
```

A server module passes the Node checks and a probe before it serves:

```mermaid
flowchart LR
    server(["server module"]) --> node{"node 22+ found, root-owned?"}
    node -- no --> stop2(["refused: node, owner or version"])
    node -- yes --> fresh2{"module present and fresh?"}
    fresh2 -- no --> stop3(["refused: run the build"])
    fresh2 -- yes --> probe{"probe view reports READY?"}
    probe -- no --> stop4(["refused: view stopped"])
    probe -- yes --> serve(["serve"])
```

A failed check exits `1` at boot, and `blastit check` exits `2` on a stale or missing build. A static folder runs no suite.

For a server module, the last step forks one contained view before the listener binds and waits for its `READY`. An entry with no usable export never reaches `READY`, so the boot is refused there rather than on the first request. The probe is bounded by `BLASTIT_PROBE_TIMEOUT_MS`, a clock-time limit in milliseconds that defaults to `120000`; a probe still loading at that limit is stopped, and the refusal names the setting.

## The build follows your lockfile

`blastit` names the build command but never runs it. The lockfile picks the package manager, and the command is that manager running `scripts.build`. There is no fallback, and the override names the output, never the command.

| Lockfile beside the Blastfile | Build command the refusal names |
|---|---|
| `pnpm-lock.yaml` | `pnpm run build` |
| `yarn.lock` | `yarn build` |
| `bun.lock` or `bun.lockb` | `bun run build` |
| `package-lock.json` | `npm run build` |

A stale build is refused with the newest source it is older than, for example `dist/index.html is older than src/main.ts; run npm run build first`. The sources are `package.json`, the lockfile, `vite.config.*`, `index.html`, `src/` and `public/`. A deploy that ships only the output is checked for existence only. A missing `scripts.build`, no lockfile, or several lockfiles that disagree are refused with the one piece to add; [Troubleshooting](troubleshooting.md) lists each sentence.

## Node 22 or later

A server module needs Node 22, 24 or 26. Production looks for `node` in `/usr/local/bin` and then `/usr/bin`. `blastit dev` and `blastit check` search each absolute directory on `PATH`. `BLASTIT_NODE` names the binary outright, and it is the only candidate when set.

A binary that is older, or that prints no version, is refused, and the refusal names `BLASTIT_NODE`:

```text
node at /usr/bin/node is v20.11.0; Node 22 or later is required: install Node 22 or later, or set BLASTIT_NODE to a Node 22+ binary
```

On Debian and Ubuntu, a `node` from the distro or from NodeSource both work. With `update-alternatives`, `/usr/bin/node` is a symbolic link. blastit follows that link to the file it names, judges and pins that file, and judges each link on the way by its own owner (see [Security](security.md)).

## The shim

A server module needs one file, `libblastit_node-<arch>-<libc>.node`, for example `libblastit_node-x86_64-gnu.node`. Production looks for it only beside the `blastit` executable. A source build runs `make node-shim`, which writes it under `target/node-shim/`, so copy the file beside `blastit` yourself: `make install` does not copy it. Production refuses a shim that another uid can write; [Security](security.md) gives the rule.

## A Dockerfile

Copy the built output and `node_modules`, then make every pinned path owned by root in a `RUN` step before any `USER` line. A pinned path must be owned by root or by init's uid, and the shim gets the same rule: owned by root and not group- or other-writable. A `USER` line placed earlier would stop the `chown` from working.

```dockerfile
# The image's Node 22+ lives in /usr/bin or /usr/local/bin.
COPY blastit libblastit_node-x86_64-gnu.node /usr/local/bin/
WORKDIR /app
COPY node_modules/ ./node_modules/
COPY dist/ ./dist/
COPY Blastfile package.json package-lock.json ./
RUN chown -R root:root /app && chmod -R go-w /app \
 && chown root:root /usr/local/bin/blastit /usr/local/bin/libblastit_node-x86_64-gnu.node \
 && chmod go-w /usr/local/bin/blastit /usr/local/bin/libblastit_node-x86_64-gnu.node
CMD ["blastit"]
```

## Symlinked releases

If `current` is a symbolic link to a release folder, read [Release layout](../../deploy/release-layout.md) first. Every link on the path is judged by its owner, so a release folder another uid can write is refused whatever `current` names.

## Where next

[Vite projects](blastfile.md#vite-projects) gives the three `entrypoint vite` forms, and [What a Node entry must export](entry.md) gives the handler rules. [Security](security.md) lists the ownership rules and their refusal sentences. [Troubleshooting](troubleshooting.md) maps each sentence to its fix. [Dev](dev.md) covers `blastit dev` with Vite, and [Websockets](websockets.md) covers the `upgrade` export. [Deployments](../../deploy/index.md) and [CI/CD](../../ci.md) cover the rest of the path.
