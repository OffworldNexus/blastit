# Vite & Node

A Vite-built app runs as one Node view, next to your Python, PHP and static views. `blastit` serves what your build writes: a folder of static files for a Vite front end, or the handler a server framework builds. `blastit dev` serves your source on one URL, with Vite running inside that view.

## Three steps

**1. Install blastit and check Node.** Follow [Install](../../install.md), then:

```console
$ blastit --version
$ node --version
```

The Node answer must be `v22` or later. Node 22, 24 and 26 are supported.

!!! note "A Node view needs the shim beside blastit"

    A Node view needs a `blastit` that has `entrypoint node`. `make node-shim` writes only `target/node-shim/libblastit_node-<arch>-<libc>.node`. `blastit dev` and `blastit check` find it there when blastit runs from the same `target/`. Every other boot, production included, needs that file copied beside the `blastit` executable.

**2. Write the two files.**

```console
$ cat > handler.mjs <<'EOF'
export default {
  fetch: () =>
    new Response("hello from your handler\n", {
      headers: { "content-type": "text/plain" },
    }),
};
EOF
$ cat > Blastfile <<'EOF'
app "site"

entrypoint node "handler.mjs"

view site GET "/*" {
}
EOF
```

**3. Serve it and request it.**

```console
$ blastit dev
```

The banner ends with the route:

```text
view  site  GET, HEAD  /.*
```

`/.*` is the route `"/*"` from the `Blastfile`, shown as a regular expression: it matches every path.

In a second terminal:

```console
$ curl -i http://127.0.0.1:8080/
```

The body is `hello from your handler`. In a project with Vite, the first request takes a few seconds while Vite starts inside the view.

A Vite project needs no handler file: `entrypoint vite` names it, and [Vite projects](blastfile.md#vite-projects) gives the forms. What the handler export must look like is in [What a Node entry must export](entry.md).

## How a request flows

```mermaid
flowchart LR
    client(["client"]) --> http["http<br/>parses HTTP, own uid"] --> sched["scheduler"] --> view["node view<br/>your handler"] --> dbproxy["dbproxy<br/>holds the credential"] --> db[("PostgreSQL")]
```

The view never parses HTTP. `http` does that under its own uid, and the view receives only frames it has already checked.

## What runs

| You use | Status |
|---|---|
| `export default { fetch }` or `export function handler(req, res)` | Yes, through the [handler contract](blastfile.md#the-handler-contract) |
| Vite 6+ in `node_modules` (beside the Blastfile or at the workspace root), with a `vite.config.*` or an `index.html` beside the Blastfile, with or without a handler entry | Yes, inside `blastit dev`, from source with hot reload ([dev.md](dev.md)). `entrypoint vite` names the project, and production serves its build ([production.md](production.md)). A minimal Blastfile (`view site "/*" {` and `}`) serves a Vite client app with no entry. [SvelteKit and React Router](scaffolds.md) run from source under `blastit dev`. |
| `export function upgrade(req, socket, head)` | Yes, for `ws` and `@hono/node-ws` ([websockets.md](websockets.md)) |
| An app that calls `listen()` | Blastit serves the entry's `handler` or `default` through the route; a port the app opens itself is not a Blastit route. Without `egress any` the view cannot create an IPv4 or IPv6 socket, so `listen()` fails |
| `blastit check` | Runs the Node gate (binary, version, fresh build), then exits `2` with one sentence and runs no suite: Node has no test runner ([CLI](../../reference/cli.md#blastit-check)) |

## Where next

- [What a Node entry must export](entry.md): the handler, the `upgrade` export and the boot probe, in one place.
- [The Blastfile for Node](blastfile.md): a fuller Blastfile, the Vite forms and the boot probe.
- [blastit dev and hot reload](dev.md): Vite inside the view, and what a save does.
- [Websockets](websockets.md): the `upgrade` export, heartbeats and close codes.
- [Production](production.md): the prebuilt handler and the checks before it binds.
- [Security rules](security.md): what a Node view can reach, and what it cannot.
- [Troubleshooting](troubleshooting.md): each refusal and its fix.
- [CI/CD](../../ci.md) runs the same file on a runner, and [Deployments](../../deploy/index.md) covers real uids.
