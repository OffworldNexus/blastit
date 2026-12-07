# Vite & SvelteKit

A Vite project runs as one Node view, next to your Python, PHP and static views. `blastit dev` serves your source on one URL, with Vite running inside that view. In production, `blastit` serves the folder your build wrote, so a client-only app runs no Node at all.

## Requirements

- Node 22, 24 or 26 on `PATH` (`node --version` prints `v22` or later).
- Vite 6 or later in `node_modules`, beside the Blastfile or at the workspace root ([monorepo](monorepo.md)).
- A `vite.config.*` or an `index.html` beside the Blastfile.
- A `blastit` built with the Node view ([install](../../install.md)).

## Three steps

**1. Scaffold a Vite app.** No `sudo` is needed:

```console
$ npm create vite@latest my-app -- --template react
$ cd my-app && npm install
```

**2. Write the Blastfile beside `package.json`.**

```text title="Blastfile"
entrypoint vite

view site "/*" {
}
```

**3. Serve it and request it.**

```console
$ blastit dev
```

The banner prints the URL and the route. In a second terminal:

```console
$ curl -i http://127.0.0.1:8080/
```

The answer is the `index.html` that Vite serves, with the HMR client added. The first request takes a second or three while Vite starts inside the view.

!!! note "The Node view needs the shim beside blastit"

    `blastit dev` runs the Node view, so the `blastit` that runs it needs the shim beside it. [Node in production](../node/production.md#the-shim) says where the file goes.

```mermaid
flowchart LR
    browser(["browser"]) --> http["http<br/>parses HTTP, own uid"] --> view["node view<br/>Vite, from source"] --> page["index.html, modules, HMR"]
    build(["npm run build"]) --> dist[("dist/")] --> mount["one static mount at /"]
```

## What runs

| You use | Status |
|---|---|
| A Vite client app, such as the `react` template | Yes. `blastit dev` runs Vite inside the view from source, with HMR. Production serves the `dist/` build ([production](production.md)). |
| SvelteKit | Yes. [SvelteKit and React Router](scaffolds.md) scaffolds it. With `adapter-node`, production serves `build/handler.js` ([production](production.md#which-output-is-served)). |
| React Router | Yes under `blastit dev`, from source ([scaffolds](scaffolds.md)). Production needs a server handler that imports the build ([the Node Blastfile](../node/blastfile.md#react-router)). |
| A server file of your own, exporting `handler` or `default` | Not a Vite project: name it with `entrypoint node` ([Node, your own server](../node/index.md)). |

## Where next

- [The Blastfile for Vite](blastfile.md): the three `entrypoint vite` forms.
- [blastit dev](dev.md): Vite inside the view, and what a save reloads.
- [SvelteKit and React Router](scaffolds.md): scaffold each one, then run it.
- [Vite in a monorepo](monorepo.md): where `blastit dev` finds Vite.
- [Production](production.md): which output is served, and its checks.
- [Troubleshooting](troubleshooting.md): each refusal and its fix.
- [Node, your own server](../node/index.md) and [Ownership rules](../node/security.md) for a server module.
- [CI/CD](../../ci.md) runs the same file on a runner, and [Deployments](../../deploy/index.md) covers real uids.
