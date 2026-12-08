# PHP (embedded `libphp`)

Blastit runs `public/index.php` inside each view worker: no PHP server beside it, no rewrite rules,
one `entrypoint` line, and the host library is the only step that needs `sudo`.

```mermaid
flowchart LR
    client(["client"]) --> ingress["ingress"]
    ingress --> sched["scheduler"]
    sched --> api["view api · body json"]
    sched --> app["view app · body form"]
    sched -. "a file under public/" .-> static["static mount"]
    api -- "socket" --> dbproxy["dbproxy"]
    app -- "socket" --> dbproxy
    dbproxy --> db[("PostgreSQL")]
```

## Install

The same one-liner installs everything — `blastit`, `blastit-lsp` and the PHP shims —
from the signed repository ([install](../../install.md)):

```console
$ curl -fsSL https://offworldnexus.github.io/blastit/install.sh | sh
```

Then install the distro's NTS `libphp` for one of the [install table](../../install.md#one-package-per-language-version)'s minors and the PDO driver on the host
or in the CI runner:

```text
sudo apt install libphp-embed php-pgsql                 # Debian 13, Ubuntu 24.04+
sudo apk add php84-embed php84-pdo_pgsql                # Alpine
sudo dnf install php-embedded php-pgsql                 # Fedora / RHEL
```

That is the only privileged step for a PHP app; Blastit needs no `sudo` and writes nothing
under `/etc`. Debian 12 and Ubuntu 22.04 ship 8.2 or older, which the boot refuses by
design — a newer minor comes from the distro's backports or a signed third-party repository.
`BLASTIT_LIBPHP` must be an absolute path; an image you build adds the same library.

## The Blastfile

```text title="Blastfile"
app "shop"

entrypoint php "public/index.php"

postgres $DATABASE_URL

static "/" {
    root "public"
}

view api POST "/api/*" {
    body json
    postgres {
        insert orders(customer_id, total)
    }
}

view app {
    GET, DELETE, OPTIONS "/*"
    POST "/*" {
        body form
    }
    postgres {
        select products(id, name, price), carts(id)
        select cart_items(cart_id, product_id, quantity)
    }
}
```

`entrypoint php` is declared once at top level: every view reaches that one front controller, so a
PHP app is at least the catch-all. A JSON API is its own view above the catch-all with `body json`,
so the catch-all's `form` codec never sees it.

## Static assets

A regular file under `public/` is served first, every other path reaches the front controller, and
`.php`, `.phtml` and `.phar` files are `404`. The mount is the scheduler's, so an asset costs no
worker and carries an `ETag`; a `.env` never ships inside `public/`. Vite's hashed output takes one
`immutable "/build/assets/*"` line in the same block ([Laravel](laravel.md)).

## Dev reloads and grants

`blastit dev` compiles the entry (`public/index.php`) at first boot and on each save, and never runs it. A compile error there is one warning naming the file, PHP's error and the line, and every request for a view answers a small `500` page that repeats it until a save that compiles. The session keeps running; production refuses the same file at boot with exit `1`. A file the entry includes, or a failure at runtime, is not checked: that request answers PHP's own `500`.

`blastit dev` refuses at boot, naming the root, the `libphp` or the shim. Start `blastit dev --learn`,
send every route, stop it with ++ctrl+c++, read `git diff`, and run `blastit fmt`.

```console
$ blastit dev --learn
```

## Check in CI

`blastit fmt --check` is the gate: the file parses and is canonical, and it needs no PHP at all.
`blastit check` validates the file, every `root` and the libphp gate, then audits nothing without a
pytest suite ([exit codes](../../reference/blastfile.md#blastit-check)).

```console
$ blastit fmt --check
```

## Deploy

`blastit --preset digitalocean-paas` — or `compose-traefik` — runs the same file under real uids,
with the host's `libphp` beside the binary ([deployments](../../deploy/index.md)).

## Concurrency

Concurrent requests to one PHP route run in parallel in separate view processes, bounded by the
shared `BLASTIT_MAX_WORKERS` budget, because the distro's NTS `libphp` runs one request per process
([settings](../../reference/settings.md#admission-and-threads)). `BLASTIT_VIEW_MAX_WORKERS` caps one
process, not the route; there is no daemon or socket between Blastit and PHP.

## The database

Blastit reads the real `DATABASE_URL` or `DB_*` from its own environment and hands the app a local
socket URL, or local `DB_HOST`, `DB_PORT`, `DB_USERNAME` and `DB_DATABASE` with `DB_PASSWORD`
removed, so the real password never enters the app's `.env`. `$pdo->prepare()` binds a value only
when the driver prepares it server-side; an emulated prepare inlines it.

## Where next

[Symfony](symfony.md) · [Laravel](laravel.md) · [Static sites and SPAs](../static-and-spa.md).
