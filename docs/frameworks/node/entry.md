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
# in a second terminal
$ curl -i http://127.0.0.1:8080/
```

## The contract

| Part | Rule |
|---|---|
| `handler` | Served when exported, and `default` is then not read. The boot line names the one chosen: `blastit view: serving the handler export` or `blastit view: serving the default export`. |
| The answer | A `(req, res)` function, or an object with `fetch(Request) => Response`. |
| `upgrade` | Optional and named: `upgrade(req, socket, head)` takes websockets. Without it, each upgrade is answered `403` ([Websockets](websockets.md)). |
| `listen()` | Never call it. The view has no network listener, and without `egress any` it cannot open a socket, so the call fails ([the Blastfile](blastfile.md#an-app-that-calls-listen)). |
| Request body | A view with no `body` clause answers a request with a body `413`. `body raw unvalidated` hands the raw bytes to your handler, which is what a handler that parses its own input needs. `body json` and `body form` answer `400` to anything that is not valid JSON or a form, before the handler runs. Production refuses `body raw` until you add `unvalidated`. |

In production, a `handler` of the wrong shape refuses the boot even when `default` is right, because the check stops at the first name it finds.

## What blastit checks before it serves

Without Vite, the entry is imported once in a contained probe view before the listener binds, so its top-level code runs one extra time. The probe's timing is in [The Blastfile for Node](blastfile.md#the-boot-probe). `blastit dev` with Vite skips that probe and loads the entry on the first request ([blastit dev](index.md#blastit-dev)).

```mermaid
flowchart TB
    boot(["entry loaded once, in a probe view"]) --> h{"handler exported?"}
    h -- yes --> hs{"(req, res) or fetch object?"}
    h -- no --> d{"default exported?"}
    d -- yes --> ds{"(req, res) or fetch object?"}
    d -- no --> stop(["exit 1 in production or --no-reload; the error page under dev"])
    hs -- yes --> ok(["READY: serves the handler"])
    hs -- no --> stop
    ds -- yes --> ok
    ds -- no --> stop
```

An entry with no usable export never reports ready. In production, and under `blastit dev --no-reload`, the boot exits `1` before anything listens. Under `blastit dev` with live reload on, the same sentence is one warning and the server keeps running ([blastit dev](index.md#blastit-dev)). The refusal is one of three sentences, each prefixed `Node entry "<path>": `:

- `"handler" is not a (req, res) function or an object with fetch`: a `handler` or `default` export has the wrong shape, and the refusal names the key.
- `exports nothing; add export function handler(req, res) or export default { fetch }`: the module has no exports.
- `exports "named", "other"; add export function handler(req, res) or export default { fetch }`: the module exports names, and none is usable. The names are listed.

!!! note "Top-level code runs one extra time"

    The probe imports the entry before the view that serves it does, so side effects at the top of the file happen once more. Keep one-off startup work out of the top level.

## What each framework gives

| Framework | What the build or your project holds | The export blastit serves |
|---|---|---|
| React Router | A three-line `server/handler.mjs` you own, which imports your build | `handler` |
| Nitro | Your build's server, which you name | your build's server export |
| Hono | `export default app`, an object with `fetch` | `default` |

A SvelteKit `adapter-node` build is a Vite project: [Vite & SvelteKit](../vite/index.md) names it, and its three `entrypoint vite` forms are in [The Blastfile for Vite](../vite/blastfile.md).

## Where next

- [Node, your own server](index.md): the quick start, and what runs.
- [The Blastfile for Node](blastfile.md): the fuller file, the entry path, React Router and the boot probe.
- [blastit dev](index.md#blastit-dev): the watched set and what a save reloads.
- [Production](production.md): the Node checks before a server module binds.
- [Websockets](websockets.md): the `upgrade` export and its close codes.
- [Troubleshooting](troubleshooting.md): each refusal and its fix.
