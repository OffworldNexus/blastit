<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/brand/header-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset=".github/brand/header-light.svg">
  <img src=".github/brand/header-light.svg" alt="blastit — Small bird. Small blast radius." width="960">
</picture>

<p align="center">
  <a href="https://offworldnexus.github.io/blastit/">Documentation</a> · <a href="ARCHITECTURE.md">Architecture</a> · <a href="LICENSE">Apache 2.0</a>
</p>

**Blastit is a Linux application server that sits behind your cloud ingress.**
Traefik, DigitalOcean App Platform, Cloudflare or nginx terminate TLS and HTTP/2;
blastit runs what they forward and splits it into one sandbox per route: each
`view` gets its own process, its own Unix user and its own SQL allowlist, so a bug
in the least important page is worth that page, not the app.

Linux only; on macOS or Windows run it in Docker/Compose or a Linux VM ([Local](https://offworldnexus.github.io/blastit/local/)).

## Try it in an empty directory

```console
$ curl -fsSL https://offworldnexus.github.io/blastit/install.sh | sh
$ export PATH="$HOME/.local/bin:$PATH"   # the installer prints this when ~/.local/bin is not on PATH (no root)
```

Python views need CPython 3.13, 3.14 or 3.15 on the host ([install table](https://offworldnexus.github.io/blastit/install/#one-package-per-language-version)); on another version use the pinned path under `blastit check` below.

The installer adds the signed Blastit APT (Debian/Ubuntu) or RPM (Fedora/RHEL/Rocky/Alma)
repository and installs `blastit` plus a shim for each runtime it finds; with no root it puts
the archive in `~/.local/bin` ([install reference](https://offworldnexus.github.io/blastit/install/)).
The `export` and heredocs are bash/zsh; in fish, run `fish_add_path ~/.local/bin` and write the files in an editor.

```sh title="the two files"
cat > hello.py <<'EOF'
def application(environ, start_response):
    start_response("200 OK", [("Content-Type", "text/plain")])
    return [b"hello from blastit\n"]
EOF
cat > Blastfile <<'EOF'
app "hello"

entrypoint python "hello:application"

view hello GET "/*" {
}
EOF
```

```console
$ blastit dev
  blastit dev · single-uid simulation · http://127.0.0.1:8080
  Not a sandbox. Production `blastit` refuses to run like this.
  http · scheduler · dbproxy · 1 route
  view  hello  GET, HEAD  /.*

$ curl localhost:8080/whatever      # in a second terminal
hello from blastit
```

Each interface is one line in the `Blastfile`:

- `entrypoint php "public/index.php"`: a PSR-7/PSR-15 front controller on the host's embedded NTS `libphp`.
- `entrypoint vite`: a Vite project, run from source by `blastit dev`.
- `entrypoint node "handler.mjs"`: your own Node server module.
- No `entrypoint`, only a `static` mount: a built front end, with no interpreter at all.

Vite and Node views need Node 22 or later ([install](https://offworldnexus.github.io/blastit/install/#node-views)).

```mermaid
flowchart LR
    client(["client"]) --> edge["cloud ingress · TLS, HTTP/2"]
    edge --> ingress["ingress · validates"] --> sched["scheduler · fair queue"]
    sched --> view["view · own uid"]
    view -- "socket" --> dbproxy["dbproxy · credentials"]
    dbproxy --> db[("PostgreSQL")]
```

> [!NOTE]
> `blastit dev` runs every process as you: the credential barrier and the grants
> are real, the uid split is not. Production `blastit` refuses to boot without
> root or the capabilities a preset names.

## Try it with Vite

```console
$ npm create vite@latest my-app -- --template react
$ cd my-app && npm install      # then write the Blastfile beside package.json
```

```text title="Blastfile"
entrypoint vite

view site "/*" {
}
```

```console
$ blastit dev                   # open the URL it prints
```

The React app runs from source on that one URL, with HMR through Vite's socket and no second port.
`npm run build` writes `dist/`, and production serves that folder with no Node. SvelteKit and React Router
run the same way: the track is [Vite & SvelteKit](https://offworldnexus.github.io/blastit/frameworks/vite/).

## Try it with your own Node handler

```sh title="the two files"
cat > handler.mjs <<'EOF'
export default {
  fetch: () =>
    new Response("hello from your handler\n", {
      headers: { "content-type": "text/plain" },
    }),
};
EOF
cat > Blastfile <<'EOF'
app "site"

entrypoint node "handler.mjs"

view site GET "/*" {
}
EOF
```

```console
$ blastit dev
$ curl localhost:8080/            # in a second terminal
hello from your handler
```

The track: [Node (your own server)](https://offworldnexus.github.io/blastit/frameworks/node/).

## What `blastit check` prints

`check` runs your suite through the real route proxies and names every gap in the
`Blastfile`'s own words. It needs a suite to run, so add pytest and run the gate:

```console
$ uv init --app --python 3.14
$ uv add --dev blastit pytest
$ blastit check     # exits 3 with "no tests ran" until you add a test
```

```text title="a failing run — two of its six findings"
blastit check: 4 requests, 2 statements, 3/4 views, 2 proxies
  view catalog: 1 statement not granted on proxy db
    SELECT "shop_product"."price" FROM "shop_product" WHERE "shop_product"."id" = $?
      fix: add it to view catalog postgres
  view upload: takes a body and declares no ingress validation; observed application/x-www-form-urlencoded
      fix: write `body form`
blastit check: 6 problems · `--json` for the machine-readable list
```

A clean run with requests is one line — `blastit check: 412 requests, 977 statements,
3/3 views, clean` — and that is the deploy gate. `--json` is the same document for an agent.

## Three places it has to work

| Where | Command | What it gives you |
|---|---|---|
| Your laptop | `blastit dev` | the real process topology, unprivileged |
| CI | `blastit check` | proof no request, grant or view was forgotten |
| Production | `blastit` / `--preset …` | real uids and capabilities, or it refuses to start |

**Read the documentation →**
[Install](https://offworldnexus.github.io/blastit/install/) ·
[Local](https://offworldnexus.github.io/blastit/local/) ·
[CI/CD](https://offworldnexus.github.io/blastit/ci/) ·
[Deployments](https://offworldnexus.github.io/blastit/deploy/) ·
[Reference](https://offworldnexus.github.io/blastit/reference/cli/)

## License

Apache 2.0 — see [`LICENSE`](LICENSE).
