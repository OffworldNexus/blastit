# What a Node entry must export

The entry is the one file `entrypoint node "<file>"` names. `blastit` imports it once and needs one thing from it: a `(req, res)` function, or an object with `fetch(Request)`, exported as `handler` or `default`. Everything else is optional.

**1. Write the entry.**

```js title="handler.mjs"
export function handler(req, res) {
  res.setHeader("content-type", "text/plain");
  res.end("hello from your handler\n");
}
```

**2. Name it in a Blastfile.**

```text title="Blastfile"
app "hello"

entrypoint node "handler.mjs"

view hello GET "/*" {
}
```

**3. Run it and request it.**

```console
$ blastit dev
$ curl -i http://127.0.0.1:8080/      # in a second terminal
```

## The contract

| Part | Rule |
|---|---|
| `handler` | Served when exported, and `default` is then not read. The boot line names the one chosen: `blastit view: serving the handler export` or `blastit view: serving the default export`. |
| The answer | A `(req, res)` function, or an object with `fetch(Request) => Response`. |
| `upgrade` | Optional and named: `upgrade(req, socket, head)` takes websockets. Without it, each upgrade is answered `403` ([Websockets](websockets.md)). |
| `listen()` | Never call it. The view has no network listener, and without `egress any` it cannot open a socket, so the call fails. |

A `handler` of the wrong shape refuses the boot even when `default` is right, because the check stops at the first name it finds.

## What blastit checks before it serves

Without Vite, the entry is imported once in a contained probe view before the listener binds, so its top-level code runs one extra time. `blastit dev` with Vite skips that probe and loads the entry on the first request ([blastit dev](dev.md)).

```mermaid
flowchart TB
    boot(["entry loaded once, in a probe view"]) --> h{"handler exported?"}
    h -- yes --> hs{"(req, res) or fetch object?"}
    h -- no --> d{"default exported?"}
    d -- yes --> ds{"(req, res) or fetch object?"}
    d -- no --> stop(["exit 1: names the file and the exports found"])
    hs -- yes --> ok(["READY: serves the handler"])
    hs -- no --> stop
    ds -- yes --> ok
    ds -- no --> stop
```

An entry with no usable export never reports ready, so the boot exits `1` before anything listens. The refusal is one of three sentences, each prefixed `Node entry "<path>": `:

- `"handler" is not a (req, res) function or an object with fetch`: a `handler` or `default` export has the wrong shape, and the refusal names the key.
- `exports nothing; add export function handler(req, res) or export default { fetch }`: the module has no exports.
- `exports "named", "other"; add export function handler(req, res) or export default { fetch }`: the module exports names, and none is usable. The names are listed.

!!! note "Top-level code runs one extra time"

    The probe imports the entry before the view that serves it does, so side effects at the top of the file happen once more. Keep one-off startup work out of the top level.

## What each framework gives

| Framework | What the build or your project holds | The export blastit serves | Production with `entrypoint vite` |
|---|---|---|---|
| SvelteKit with `adapter-node` | `build/handler.js`, written by `npm run build` | `handler` | The convention: `build/handler.js` through the Node gate |
| React Router | A three-line `server/handler.mjs` you own, which imports your build | `handler` | Refused by the convention: name your file with the override |
| Nitro | Your build's server, which you name | your build's server export | Refused by the convention: name your file with the override |
| Hono | `export default app`, an object with `fetch` | `default` | Refused by the convention: name your file with the override |
| Vite, no server framework | No entry: the build is static files in `dist/` | none | `dist/` served as one static mount at `/`, with `index.html` as the fallback |

The convention also refuses Nitro, Nuxt, Next, Astro, Express, Fastify, Koa, Solid Start, TanStack Start and Remix, and each takes the override. The override line is in [Vite projects](blastfile.md#vite-projects).

A view that takes a POST body needs a `body` clause (`body raw unvalidated` for a framework's own parsing; without one, a request with a body gets `413`).

## Where next

- [Vite & Node](index.md): the quick start, and what runs.
- [The Blastfile for Node](blastfile.md): the fuller file and the Vite projects.
- [blastit dev and hot reload](dev.md): Vite inside the view, and what a save does.
- [Production](production.md): which output is served, and its checks.
- [Websockets](websockets.md): the `upgrade` export and its close codes.
- [Troubleshooting](troubleshooting.md): each refusal and its fix.
