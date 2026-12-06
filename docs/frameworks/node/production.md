# Node in production

Production `blastit` serves the handler your build already wrote and never builds it. Before anything listens it checks the `node` binary, the shim, the entry and the build; `blastit check` runs the version and build checks too, but not the ownership ones.

```console
$ npm ci                          # installs from the lockfile, no root
$ npm run build                   # writes dist/server/handler.mjs, no root
$ blastit dev                     # serves the source on http://127.0.0.1:8080, one uid
```

!!! warning "Production runs as root"

    `blastit` in production refuses an unprivileged boot before any check runs, because each view drops to its own uid. `blastit dev` is the one-uid simulation; [Deployments](../../deploy/index.md) covers a real install.

## What a production boot checks

Every check runs before anything listens. A failed check exits `1` at boot, and `blastit check` exits `2` on a stale or missing build. The build gate prints nothing when it passes, but `blastit check` still prints its summary line, such as `blastit check: … , clean`. On a Node-only project `check` runs the project's pytest suite, so run `uv add --dev pytest` first (see [Troubleshooting](troubleshooting.md)).

```mermaid
flowchart TB
    boot(["blastit boot"]) --> found{"node found in /usr/local/bin or /usr/bin?"}
    found -- no --> stop1(["refused: no node"])
    found -- yes --> owned{"root owns node, shim, entry and folders?"}
    owned -- no --> stop2(["refused: owner or mode"])
    owned -- yes --> version{"Node 22 or later?"}
    version -- no --> stop3(["refused: too old"])
    version -- yes --> fresh{"dist/server/handler.mjs fresh?"}
    fresh -- no --> stop4(["refused: run the build"])
    fresh -- yes --> probe{"probe view reports READY?"}
    probe -- no --> stop5(["refused: view stopped"])
    probe -- yes --> serve(["serve"])
```

The last step forks one contained view before the listener binds and waits for its `READY`. An entry with no usable export never reaches `READY`, so the boot is refused there rather than on the first request. The probe is bounded by `BLASTIT_PROBE_TIMEOUT_MS`, a clock-time limit in milliseconds that defaults to `120000`; a probe still loading at that limit is stopped, and the refusal names the setting.

## The build follows your lockfile

`blastit` names the build command but never runs it. The lockfile picks the package manager, and the command is that manager running `scripts.build`. There is no fallback and no override.

| Lockfile beside the Blastfile | Build command the refusal names |
|---|---|
| `pnpm-lock.yaml` | `pnpm run build` |
| `yarn.lock` | `yarn build` |
| `bun.lock` or `bun.lockb` | `bun run build` |
| `package-lock.json` | `npm run build` |

A stale entry is refused with the newest source it is older than, for example `dist/server/handler.mjs is older than src/routes/+page.ts; run npm run build first`. The sources are `package.json`, the lockfile, `vite.config.*` and `src/`. A deploy that ships only `dist/` is checked for existence only. A missing `scripts.build`, no lockfile, or several lockfiles that disagree are refused with the one piece to add; [Troubleshooting](troubleshooting.md) lists each sentence.

## Node 22 or later

Node 22, 24 and 26 are the supported lines. Production looks for `node` in `/usr/local/bin` and then `/usr/bin`. `blastit dev` and `blastit check` search each absolute directory on `PATH`. `BLASTIT_NODE` names the binary outright, and it is the only candidate when set.

A binary that is older, or that prints no version, is refused, and the refusal names `BLASTIT_NODE`:

```text
node at /usr/bin/node is v20.11.0; Node 22 or later is required: install Node 22 or later, or set BLASTIT_NODE to a Node 22+ binary
```

The version shown is whatever the binary printed; `v20.11.0` is only an example.

On Debian and Ubuntu, a `node` from the distro or from NodeSource both work. With `update-alternatives`, `/usr/bin/node` is a symbolic link. blastit follows that link to the file it names, judges and pins that file, and judges each link on the way by its own owner (see [Security](security.md)).

## The shim

The shim is one file, `libblastit_node-<arch>-<libc>.node`, for example `libblastit_node-x86_64-gnu.node`. Production looks for it only beside the `blastit` executable. A source build runs `make node-shim`, which writes it under `target/node-shim/`, so copy the file beside `blastit` yourself: `make install` does not copy it. Production refuses a shim that another uid can write; [Security](security.md) gives the rule.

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

[Security](security.md) lists the ownership rules and their refusal sentences. [Troubleshooting](troubleshooting.md) maps each sentence to its fix. [Dev](dev.md) covers `blastit dev` with Vite, and [Websockets](websockets.md) covers the `upgrade` export. [Deployments](../../deploy/index.md) and [CI/CD](../../ci.md) cover the rest of the path.
