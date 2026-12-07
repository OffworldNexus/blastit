# The Blastfile

`./Blastfile` is Blastit's whole routing table and permission model: one plain-text
file, no `version` header, no `=` between a keyword and its value. It is read from
the working directory (`BLASTIT_MANIFEST` names another path; no upward search).

```console
$ blastit dev        # your machine, no root
$ blastit check
$ blastit fmt --check
```

## The file

=== "Python (WSGI)"
    ```text title="Blastfile"
    app "shop"

    entrypoint python "shop.wsgi:application"

    postgres $DATABASE_URL

    view products GET "/products/{id:int}" {
        postgres {
            select products(id, name, price)
        }
    }

    view checkout POST "/checkout" {
        body json
        postgres {
            insert orders(customer_id, total)
        }
    }
    ```

=== "PHP"
    ```text title="Blastfile"
    app "shop"

    entrypoint php "public/index.php"

    view app GET "/*" {
    }
    ```

=== "Node (Vite)"
    ```text title="Blastfile"
    app "shop"

    entrypoint node "dist/server/handler.mjs"

    static "/" {
        root "dist/client"
        immutable "/assets/*"
    }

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

`entrypoint` is declared once at top level and every runtime declares itself there;
grants nest inside the `view` that may run them. Views are tried in the order
written, so a specific pattern goes above a catch-all. A Node view takes websocket
upgrades through an `upgrade` export in its handler; nothing is declared here.

```mermaid
flowchart LR
    req(["a request"]) --> view["view · first pattern that matches"] --> grant["grant · the SQL it may run"]
```

## Formatting { #formatting }

!!! note "What `fmt` rewrites"

    One directive per line, one-line blocks expanded; `blastit fmt --check` prints the
    diff and exits `1` in CI.

## Local development

`DATABASE_URL` is the app's normal libpq URL; the real password stays with Blastit,
which hands the app a local socket URL ([Local development](local.md)).

```console
$ uv add --dev blastit pytest    # Python (WSGI) and PHP; static needs no runtime
$ blastit dev
```

PHP runs on the host's NTS `libphp`; a static site needs no language runtime. A Node view
needs Node 22 or later and a `blastit` built with the Node view and its shim ([Vite & SvelteKit](frameworks/vite/index.md) or [Node (your own server)](frameworks/node/index.md)).

It binds `127.0.0.1:8080` (`--port` moves it) and reloads every view on save.
`blastit dev --learn` allows what the file does not cover and records it: stop with
`Ctrl-C`, read `git diff Blastfile`, then run `blastit check`. It adds views and their
exact statements, never a `body` codec, and refuses an inlined value — bind it, learn again.

## CI/CD

One unprivileged command proves nothing your suite exercised was left out:

```console
$ blastit check           # exits 3, "no tests ran", until a test exists
$ blastit fmt --check      # the gate for a PHP front controller: parses and is canonical
```

For PHP, `check` parses the file and audits every `root`, then exits `2` without a pytest
suite, so the HTTP smoke run in [CI/CD](ci.md) is what proves a PHP app answers. A Node app
runs the build its lockfile names first (`npm run build` for `package-lock.json`): `check`
never builds or loads Vite, and audits every statement its tests make. An all-static file audits its roots only. Exit `0` clean, `1` findings, `2`
could not start, `3` suite failed; `--json` adds one finding per problem and the `fix:` node
it edits ([the reference](reference/blastfile.md#blastit-check)).

## Where next

* [Local development](local.md) — PostgreSQL, `--learn`, a denial.
* [CI/CD](ci.md) — the same gate in a runner.
* [Deployments](deploy/index.md) — production refuses to start on one uid.
* [Vite & SvelteKit](frameworks/vite/index.md) · [Node (your own server)](frameworks/node/index.md) · [Blastfile reference](reference/blastfile.md) · [CLI reference](reference/cli.md).
