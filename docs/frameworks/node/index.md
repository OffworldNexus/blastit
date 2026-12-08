# Node (your own server)

A Node view runs a server file you write. `entrypoint node "<file>"` names a module that exports `handler` or `default`, and blastit serves it through a route, in its own process, next to your Python, PHP and static views. A Vite project has its own track: [Vite & SvelteKit](../vite/index.md).

## Requirements

- Node 22 or later on `PATH` ([install](../../install.md#node-views)).
- The entry file: a `.mjs`, `.js` or `.cjs` module that exports `handler` or `default` ([What a Node entry must export](entry.md)).

## Three steps

**1. Install blastit and check Node.** Node 22 or later must be on `PATH` ([install](../../install.md#node-views)). Run the installer, then add `~/.local/bin` to `PATH` (bash/zsh; in fish, `fish_add_path ~/.local/bin`):

```console
$ curl -fsSL \
  https://offworldnexus.github.io/blastit/install.sh | sh
$ export PATH="$HOME/.local/bin:$PATH"
$ blastit --version
$ node --version
```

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

`/.*` is the route `"/*"` from the `Blastfile`, shown as a regular expression: it matches every path. In a second terminal:

```console
$ curl -i http://127.0.0.1:8080/
```

The body is `hello from your handler`.

## How a request flows

```mermaid
flowchart TB
    client(["client"]) --> http["http<br/>parses HTTP, own uid"] --> sched["scheduler"] --> view["node view<br/>your handler"] --> dbproxy["dbproxy<br/>holds the credential"] --> db[("PostgreSQL")]
```

The view never parses HTTP. `http` does that under its own uid, and the view receives only frames it has already checked.

## What runs

| You use | Status |
|---|---|
| `export default { fetch }` or `export function handler(req, res)` | Yes, through the [entry contract](entry.md#the-contract) |
| `export function upgrade(req, socket, head)` | Yes, for `ws` and `@hono/node-ws` ([websockets](websockets.md)) |
| An app that calls `listen()` | Served through the route as `handler` or `default`; a port the app opens itself is not a route, and `listen()` fails ([details](blastfile.md#an-app-that-calls-listen)) |
| A Vite project with no server file of your own | Yes, in [Vite & SvelteKit](../vite/index.md). `entrypoint vite` names it, and production serves its build |
| `blastit check` | Runs the Node gate, then exits `2` with one sentence and no suite ([CLI](../../reference/cli-check.md#blastit-check)) |

## blastit dev

`blastit dev` loads the entry once at boot, in the probe that [What blastit checks](entry.md#what-blastit-checks-before-it-serves) describes, and serves it on the Blastfile's URL.

- A save to the entry, `package.json`, the lockfile or the `Blastfile` is checked before the view restarts, and each check starts with one `reload.check` line. A probe view loads the entry under `BLASTIT_PROBE_TIMEOUT_MS`, and the view restarts on the same URL only once it loads.
- A save, or a first boot, that does not load gets one warning that names the entry and its error, for example `Node entry "<path>": <file>:<line>: SyntaxError: <message>; requests answer an error page until a save that loads`. Until a save loads, every request for a view answers `500` with that sentence on a small page (plain text, or HTML when the browser asks). The page quotes the entry's own `file:line` and error line, never a source line or a stack frame. A dev server bound beyond loopback (`--host`) answers a plain `500` with no detail.
- A save to a module the entry imports does not reload.
- In a `blastit dev` boot that has a Node view, a dispatched request may take up to `BLASTIT_PROBE_TIMEOUT_MS` (120 s by default) instead of `BLASTIT_REQUEST_TIMEOUT`. Every route of that boot gets the longer wait, and production keeps `BLASTIT_REQUEST_TIMEOUT`.
- `--host` binds beyond loopback ([Beyond loopback](../../local.md#beyond-loopback)), and a writable shim is printed as a `node:` line ([Ownership rules](security.md#the-shim-the-entry-and-the-folders)).

## Where next

- [What a Node entry must export](entry.md): the handler contract, the boot checks and the framework table.
- [The Blastfile for Node](blastfile.md): a fuller Blastfile, the entry path, React Router and the boot probe.
- [Websockets](websockets.md): the `upgrade` export, heartbeats and close codes.
- [Production](production.md): the Node 22 gate and the checks before a server module binds.
- [Ownership rules](security.md): what a Node view can reach, and what it cannot.
- [Troubleshooting](troubleshooting.md): each refusal and its fix.
- [Vite & SvelteKit](../vite/index.md) for a Vite project, and [CI/CD](../../ci.md) and [Deployments](../../deploy/index.md) for the rest of the path.
