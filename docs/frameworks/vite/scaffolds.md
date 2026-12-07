# SvelteKit and React Router

## SvelteKit

```console
$ npx sv create my-kit --template minimal --types ts --no-add-ons --install npm
$ cd my-kit && printf 'entrypoint vite\n\nview site "/*" {\n}\n' > Blastfile
$ blastit dev
```

Open `http://127.0.0.1:8080/` in a browser, or run `curl -s http://127.0.0.1:8080/ | grep -o '<h1>[^<]*</h1>'` in a second terminal.

```text title="Blastfile"
entrypoint vite

view site "/*" {
}
```

`blastit dev` prints the URL and the route, then stays in the foreground:

```text
  blastit dev · single-uid simulation · http://127.0.0.1:8080
  view  site  any method  /.*
```

The page is the SvelteKit welcome page, `<h1>Welcome to SvelteKit</h1>`. Edit `src/routes/+page.svelte` and save: the open page updates in place, without a reload.

For a production build, scaffold with the Node adapter instead, replacing the first command with `npx sv create my-kit --template minimal --types ts --add sveltekit-adapter=adapter:node --install npm`. Then `npm run build` writes `build/handler.js`, and the Blastfile stays the same. [Production](production.md) covers the build checks and the boot.

## React Router

```console
$ npx create-react-router@latest my-rr --yes
$ cd my-rr && printf 'entrypoint vite\n\nview site "/*" {\n}\n' > Blastfile
$ blastit dev
```

The same Blastfile serves the React Router welcome page: `GET /` returns `200`, the title is `New React Router App`, and the body shows "What's next?" beside the React Router links. Edit `app/routes/home.tsx` and save: the open page updates in place.

For a production boot, React Router needs a server handler that imports your build. [The Blastfile for Node](../node/blastfile.md#react-router) gives the three lines, and [Production](production.md) gives the rules.

| Framework | Scaffold | Page at `/` | Production |
|---|---|---|---|
| SvelteKit (Kit 3, Vite 8) | `sv create`, minimal, TypeScript | `<h1>Welcome to SvelteKit</h1>` | `adapter-node` writes `build/handler.js` |
| React Router (v8, Vite 8) | `create-react-router --yes` | the welcome page, title `New React Router App` | server handler, see [Blastfile](../node/blastfile.md#react-router) |

!!! note "The first request is slow"

    Vite starts inside the view on the first request, so `/` takes a second or three.

```mermaid
flowchart LR
    scaffold(["sv or create-react-router"]) --> bf["Blastfile<br/>entrypoint vite + view"]
    bf --> dev["blastit dev"]
    dev --> vite["Vite inside the node view"]
    vite --> page(["http://127.0.0.1:8080"])
    page -.->|"save: HMR update, same page"| vite
```

??? note "Versions these recipes ran on"

    Node 26.14.0 with the scaffolders as published on 2026-12-07: `sv` 1.7.1, which scaffolds SvelteKit 3 and Vite 8; and `create-react-router` 8.5.3, which scaffolds React Router 8 and Vite 8.

## Where next

- [The Blastfile for Vite](blastfile.md): the three `entrypoint vite` forms.
- [blastit dev and hot reload](dev.md): what a save reloads, and the form-origin note for SvelteKit.
- [Production](production.md): the build, the checks and the root boot.
- [Vite & SvelteKit](index.md): what runs, and the requirements.
- [Node, your own server](../node/index.md): a server file of your own, and React Router's handler.
