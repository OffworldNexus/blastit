# Getting started

Blastit is a **Linux** application server: three steps from a `./Blastfile`, no root, no `sudo`. One binary serves Python WSGI, embedded NTS PHP (one shim per `libphp` minor — the [install table](install.md#one-package-per-language-version) lists them), Vite and Node projects, and static sites.

## 1. Install

```console
$ curl -fsSL https://offworldnexus.github.io/blastit/install.sh | sh
$ export PATH="$HOME/.local/bin:$PATH"   # bash/zsh; fish: fish_add_path ~/.local/bin
```

Python views need CPython 3.13, 3.14 or 3.15 on the host ([install table](install.md#one-package-per-language-version)); on another version pin it in your project ([per-project pins](install.md#per-project-pins)). The installer adds the signed Blastit APT (Debian/Ubuntu) or RPM (Fedora/RHEL/Rocky/Alma) repository and installs `blastit` plus a shim per runtime it finds. With no root it uses `~/.local/bin` and prints the `PATH` line above when that directory is not on `PATH`. musl needs `apk add libgcc` ([install reference](install.md)).

## 2. Write two files

=== "Python (WSGI)"
    Create the project first, in the folder that holds these files. Needs [uv](https://docs.astral.sh/uv/). `blastit check` runs `pytest -q`, so add pytest:
    ```console
    $ uv init --app --python 3.14
    $ uv add --dev blastit pytest
    ```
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
    $ blastit check   # exits 3, "no tests ran", until a test exists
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

=== "Vite / SvelteKit"
    Scaffold a Vite app, then write this Blastfile beside its `package.json`. No server file is needed.
    ```console
    $ npm create vite@latest my-app -- --template react
    $ cd my-app && npm install
    ```

    ```text title="Blastfile"
    entrypoint vite

    view site "/*" {
    }
    ```

=== "Node (your own server)"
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

`entrypoint` names the WSGI callable, the PHP front controller, the Vite project or your Node module, which exports `handler` or `default`. Vite and Node views need Node 22 or later ([install](install.md#node-views)).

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
