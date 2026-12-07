# Getting started

Blastit is a **Linux** application server: three steps from a `./Blastfile`, no root, no `sudo`.
One binary serves Python WSGI, embedded NTS PHP (one shim per `libphp` minor — the [install table](install.md#one-package-per-language-version) lists them), Node (Vite) and static sites.

## 1. Install

Python views need CPython 3.13, 3.14 or 3.15 on the host ([install table](install.md#one-package-per-language-version)); on another version use the [pinned path](#or-pin-it-in-your-project) below.

```console
$ curl -fsSL https://offworldnexus.github.io/blastit/install.sh | sh
$ export PATH="$HOME/.local/bin:$PATH"   # bash/zsh; fish: fish_add_path ~/.local/bin
```

The installer adds the signed Blastit APT (Debian/Ubuntu) or RPM (Fedora/RHEL/Rocky/Alma) repository and installs `blastit` plus a shim per runtime it finds; with no root it uses `~/.local/bin` and prints the `PATH` line above when that directory is not already on `PATH`. musl needs `apk add libgcc` ([install reference](install.md)).

### Or pin it in your project

```console
$ uv init --app --python 3.14
$ uv add --dev blastit
```

## 2. Write two files

=== "Python (WSGI)"
    `blastit check` runs `pytest -q`, so the project needs it: `uv add --dev pytest`.

    ```python title="hello.py"
    def application(environ, start_response):
        start_response("200 OK", [("Content-Type", "text/plain")])
        return [b"hello from blastit\n"]
    ```

    ```text title="Blastfile"
    app "hello"

    entrypoint python "hello:application"

    view hello GET "/*" {
    }
    ```

    ```console
    $ blastit dev
      blastit dev · single-uid simulation · http://127.0.0.1:8080
      view  hello  GET, HEAD  /.*
    ```

=== "PHP"
    ```text title="public/index.php"
    <?php
    header("Content-Type: text/plain");
    echo "hello from blastit\n";
    ```

    ```text title="Blastfile"
    app "hello"

    entrypoint php "public/index.php"

    static "/" {
        root "public"
    }

    view app GET "/*" {
    }
    ```

    ```console
    $ blastit dev
      view    app  GET, HEAD  /.*
      static  /    GET, HEAD  public
      http · scheduler · dbproxy · 1 route
    ```

=== "Node (Vite)"
    Node views need a `blastit` that has `entrypoint node` and the shim beside it: the installer's 0.2.1 stops on a Node file with `expected python or php, found node`.
    `make node-shim` writes only `target/node-shim/libblastit_node-<arch>-<libc>.node`, which `blastit dev` and `blastit check` find when run from that `target/`. Vite 6+ must be in `node_modules`, beside the `Blastfile` or at its workspace root ([monorepo](frameworks/vite/monorepo.md)), with a `vite.config.*` or an `index.html` beside the `Blastfile`; `blastit check` on a Node file runs the Node gate, then exits `2` with one sentence and runs no suite ([CLI](reference/cli.md#blastit-check)).

    ```js title="handler.mjs"
    export default {
      fetch: () => new Response("hello from your handler\n", { headers: { "content-type": "text/plain" } }),
    };
    ```

    ```text title="Blastfile"
    app "site"

    entrypoint node "handler.mjs"

    view site GET "/*" {
    }
    ```

=== "Static & SPA"
    ```text title="public/index.html"
    <!doctype html><title>hello</title><p>hello from blastit</p>
    ```

    ```text title="Blastfile"
    static "/" {
        root "public"
    }
    ```

    ```console
    $ blastit dev
      http · scheduler · dbproxy · 0 routes
      static  /  GET, HEAD  public
    ```

`entrypoint` names the WSGI callable, the PHP front controller or the Node handler (a `.mjs`, `.js` or `.cjs` file exporting `handler` or `default`; Node 22 or later).

## 3. Run it

Run `blastit dev` in the directory with the `Blastfile`: one request, one view, one process, no credential in that path. `blastit check` is the gate ([CI/CD](ci.md)).

```console
$ blastit dev                # keep this one running
$ curl -i localhost:8080/    # in a second terminal
```

```mermaid
flowchart LR
    curl(["curl :8080"]) --> ingress["ingress"] -- "scheduler" --> view["view hello<br/>own process"] --> app["hello:application"]
```

Next: [The Blastfile](blastfile.md) · [Vite & SvelteKit](frameworks/vite/index.md) · [Node (your own server)](frameworks/node/index.md) · [Install](install.md) · [Local](local.md) · [CI/CD](ci.md) · [Deployments](deploy/index.md)
