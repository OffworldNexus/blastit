---
description: "A Linux zero-trust application server for Python WSGI, embedded PHP, Node/Vite and static sites: one sandbox per route, no database credentials in the app."
hide:
  - toc
---

![A Eurasian nuthatch in flat poster colours](brand/mascot.svg){ align=right width=200 }

# Small bird. Small blast radius.

**Blastit is a Linux application server behind your ingress.** Traefik, DigitalOcean,
Cloudflare or nginx terminate TLS; blastit isolates what they forward, one `view` per
route with its own process, uid and SQL allowlist. Linux only; on macOS or Windows run it
in Docker/Compose or a Linux VM ([Local](local.md)).

[Get started](getting-started.md){ .md-button .md-button--primary } [How it works](how-it-works.md){ .md-button }

Python views need CPython 3.13, 3.14 or 3.15 on the host ([install table](install.md#one-package-per-language-version)); on another version use the pinned path under `blastit check` below. The `export` and heredocs are bash/zsh; in fish, use `fish_add_path ~/.local/bin`.

```console
$ curl -fsSL https://offworldnexus.github.io/blastit/install.sh | sh
$ export PATH="$HOME/.local/bin:$PATH"   # printed when ~/.local/bin is not on PATH (no root)
```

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
  view  hello  GET, HEAD  /.*
$ curl localhost:8080/whatever      # in a second terminal
hello from blastit
```

```console
$ uv init --app --python 3.14
$ uv add --dev blastit pytest
$ blastit check     # exits 3 with "no tests ran" until you add a test
```

`blastit check` fails on an unrouted request, a dead or missing grant, an unexercised view or an undeclared body; production is `blastit --preset digitalocean-paas` under real uids.

## One file, no code changes

=== "Python (WSGI)"
    ```text title="Blastfile"
    app "myshop"

    entrypoint python "myshop.wsgi:application"

    postgres $DATABASE_URL

    view catalog GET "/products/*" {
        postgres {
            select products(id, name, price)
        }
    }
    ```

=== "PHP"
    ```text title="Blastfile"
    app "myshop"

    entrypoint php "public/index.php"

    postgres $DATABASE_URL

    view api POST "/api/*" {
        body json
        postgres {
            insert orders(customer_id, total)
        }
    }

    view app GET "/*" {
    }
    ```

=== "Node (Vite)"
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
    ```text title="Blastfile"
    static "/" {
        root "public"
        fallback "index.html"
        immutable "/assets/*"
    }
    ```

!!! note "Node needs a blastit built with the Node view"

    The installer's `blastit` 0.2.1 stops on a Node file. A Node view needs `entrypoint node` and the shim beside `blastit`; `make node-shim` writes `target/node-shim/libblastit_node-<arch>-<libc>.node`, which `blastit dev` and `blastit check` find only when run from that `target/`. With Vite 6+ in `node_modules` (beside the Blastfile or at the workspace root) and a `vite.config.*` or an `index.html` beside the Blastfile, `blastit dev` runs Vite inside the view, with or without a server entry; a handler entry adds `entrypoint node`.

```mermaid
flowchart LR
    client(["client"]) --> view["view · own uid"] -- "socket" --> dbproxy["dbproxy · the only credentials"] --> db[("PostgreSQL")]
```

No view holds a database password or opens a TCP socket unless its own block says so ([Security model](security.md)). Next: [Getting started](getting-started.md) · [The Blastfile](blastfile.md) · [Vite & SvelteKit](frameworks/vite/index.md) · [Node (your own server)](frameworks/node/index.md) · [Install](install.md) · [CI/CD](ci.md) · [Deployments](deploy/index.md)
