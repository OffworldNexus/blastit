# Node in production

Production serves a server module: the file your `entrypoint node` names, or the server file a Vite build writes. `blastit` never builds it. Before anything listens, it checks Node 22 or later, root ownership, the shim beside `blastit`, a module that is present and fresh, and a probe view that reaches `READY`.

```console
$ npm ci && npm run build        # as you, no root: lockfile install, then the build output
```

The build command follows your lockfile. [Vite in production](../vite/production.md#the-build-follows-your-lockfile) has the table and the stale-build sentence.

!!! warning "Production runs as root"

    Production refuses an unprivileged boot, because each view drops to its own uid. `blastit dev` is the one-uid simulation, and [Deployments](../../deploy/index.md) covers a real install. [Vite in production](../vite/production.md#boot-the-build-as-root) walks through a root boot of a SvelteKit server build.

## What a server-module boot checks

Every check runs before anything listens. Node and ownership come first, then freshness, then the probe.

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

A failed check exits `1` at boot, and `blastit check` exits `2` on a stale or missing build.

For a server module, the last step forks one contained view before the listener binds and waits for its `READY`. An entry with no usable export never reaches `READY`, so the boot is refused there rather than on the first request. The probe's timing and its refusal sentences are in [What blastit checks](entry.md#what-blastit-checks-before-it-serves).

## Node 22 or later

A server module needs Node 22, 24 or 26. Production looks for `node` in `/usr/local/bin` and then `/usr/bin`. `blastit dev` and `blastit check` search each absolute directory on `PATH`. `BLASTIT_NODE` names the binary outright, and it is the only candidate when set.

A binary that is older, or that prints no version, is refused, and the refusal names `BLASTIT_NODE`:

```text
node at /usr/bin/node is v20.11.0; Node 22 or later is required: install Node 22 or later, or set BLASTIT_NODE to a Node 22+ binary
```

On Debian and Ubuntu, a `node` from the distro or from NodeSource both work. With `update-alternatives`, `/usr/bin/node` is a symbolic link. blastit follows that link to the file it names, judges and pins that file, and judges each link on the way by its own owner (see [Ownership rules](security.md)).

## The shim

A server module needs one file, `libblastit_node-<arch>-<libc>.node`, for example `libblastit_node-x86_64-gnu.node`. Production looks for it only beside the `blastit` executable. `make install` stages the release shim beside `blastit`. A source build runs `make node-shim`, which writes the file under `target/node-shim/`; `blastit dev` and `blastit check` find it there when they run from that `target/`. Otherwise copy the file beside `blastit` yourself. Production refuses a shim that another uid can write; [Ownership rules](security.md) gives the rule.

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

[What a Node entry must export](entry.md) gives the handler rules and the probe's refusals. [Ownership rules](security.md) lists the ownership rules and their refusal sentences. [Troubleshooting](troubleshooting.md) maps each sentence to its fix. [Vite in production](../vite/production.md) covers a Vite folder build and the lockfile build command, and [Websockets](websockets.md) covers the `upgrade` export. [Deployments](../../deploy/index.md) and [CI/CD](../../ci.md) cover the rest of the path.
