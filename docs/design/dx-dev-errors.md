# Your app's output in `blastit dev`

Under `blastit dev`, everything your app prints or logs appears between the request lines,
in the order it reached Blastit. Each line is marked on the left by what it is. A failing
request shows its error once, with the file and line in your own code: the same for
Python, PHP and Node.

```console
$ blastit dev                                # 1. in your app's directory (see Getting started)
$ curl -i http://127.0.0.1:8080/checkout     # 2. in a second terminal: a request that raises
$ BLASTIT_LOG_FORMAT=json blastit dev        # 3. after Ctrl-C: the same lines as JSON
```

```text
│ listing 3 products
┃ WARNING:shop:price missing for sku 1042, using 0
┗▶ 15:36:47 ✓ 200 GET /cart → shop  4.4ms
▌ ERROR:app:Exception on /checkout [GET]
┗▶ 15:36:48 ✗ 500 GET /checkout → shop  3.2ms
            ╰─ ValueError: price is missing
               at price_of  ./app.py:11  ← your code
               caused by KeyError: 'price' · ./app.py:9
```

!!! note "Draft"
    The outputs on this page are the target form, drawn by a stand-in renderer from
    the events of the real binary serving real apps. None was printed by `blastit`
    itself. The marks, their colours, whether plain output is shown, the terminal
    panel and the browser page are the recommended answers to open choices (#651).
    This note is removed when the page is published.

## How to read it

```mermaid
flowchart TB
    lane["│ ┃ ▌  lines your app wrote, as they arrived"] --> join["┗▶ the lines above arrived before this request line"]
    join --> row["✓ 200 / ✗ 500  GET /path → view"]
    row --> tree["╰─ the error of THIS request:<br/>core error · your file:line · cause"]
```

| Mark | Meaning |
|---|---|
| `│` grey | output, and log lines your logger marks as info or debug |
| `┃` orange | warnings, and anything on standard error no logger labelled |
| `▌` red | errors |
| `┗▶` | the lines above arrived before this request line; it does not mean they belong to it |
| `╰─` | the error of that request, exactly: the core error, `at … ← your code`, the cause |
| `… 4 library frames` | frames in installed packages, folded |
| `same … (2×)` | the same lines or the same error again |

A request line is written when its response ends. Lines your app writes while the request
runs therefore show above it. Lines written afterwards, such as cleanup code or shutdown
functions, show after it. Output that bypasses your app's own printing and logging, such
as native code or subprocesses, can arrive a moment later. Blastit never reorders it, and
never guesses which request printed what.

## What your logger says is respected

- Lines your logging library marks as `INFO` stay grey, even on standard error. That covers Python's `logging`, uvicorn, structlog, loguru, pino, winston and Monolog. PHP's `error_log` has no level, so it is orange.
- JSON log lines show as `LEVEL message  key=value`.
- A traceback your framework logs is shown once: its message stays in the lane, and the error goes under the request line.
- A logger that writes on its own, such as structlog's default printer, keeps its traceback as plain lines. Route structlog through Python's `logging` (`structlog.stdlib`) to get the short form.
- An error logged with no request behind it keeps its short form in the lane:

```text
▌ [2026-12-07T15:44:46.606890+00:00] shop.ERROR: checkout failed
▌   RuntimeException: price is missing
▌   at ./public/index.php:20  ← your code
```

!!! warning "Variables in tracebacks"
    loguru's default `diagnose=True` prints variable values inside tracebacks, so a
    secret or a user's data can end up in your production log. Set `diagnose=False`
    outside development.

## The kinds of failure

| Kind | Example | What happens to your app |
|---|---|---|
| `exception` | a raise in a view, a PHP fatal, a rejected promise | keeps serving |
| `warning` | a PHP notice or deprecation, a Python or Node warning | keeps serving |
| `crash` | a segfault, `exit(1)`, an abort | the next request starts it again, as always |
| `timeout` | a request that never answers | `504` at the request timeout, as always |
| `boot` | a syntax or import error at start | `blastit dev` stops and shows it |
| `reload` | a save that does not load | the last working version keeps serving |
| `refusal` | the port is already in use | `blastit dev` stops and says what to change |

Your app never waits for the terminal. If the terminal is paused, as in a scrolled-back
`less`, or cannot keep up, the oldest lines are dropped and one line says how many.

## Without colour

With `NO_COLOR`, the marks `│ ┃ ▌` still tell the lines apart. On `TERM=dumb`, or with a
locale that is not UTF-8, they become `|`, `!`, `#`, then `` `> `` and `` `- ``.

## In the terminal and the browser (#651)

- **The terminal:** the latest open error stays pinned under the scrolling log and turns to `✓ resolved` after the next good response. It never reads your keyboard, and it is not drawn when the output is piped.
- **The browser:** a failing request gets a page with the same facts, on `127.0.0.1` or `::1` only, unless the framework's own error page already shows them. A Vite app also shows the error in Vite's overlay.

## In CI and production

- `blastit check --json` lists the run's errors under `errors`. They do not fail the check on their own.
- Production writes everything to the log (`BLASTIT_LOG_FORMAT=json`) and sends the client a plain `500`, `502` or `504`, never a trace.

## Where next

- [Log events](log-events.md): the fields of `app.output` and `error`.
- [Command line](cli.md): `blastit dev` and its flags.
- [Local development](../local.md): working with `blastit dev`.
