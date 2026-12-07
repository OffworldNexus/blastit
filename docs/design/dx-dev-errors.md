# When your app fails

Under `blastit dev`, every failure is reported once, in the same way for Python, PHP and
Node, with the file and line in your own code. That covers an exception, a crash, a
timeout, and a file that does not load. This example uses a Flask app whose `/broken`
view raises:

```console
$ blastit dev                              # terminal 1: serve the app
$ curl -i http://127.0.0.1:8080/broken     # terminal 2: a request that raises
$ BLASTIT_LOG_FORMAT=json blastit dev      # terminal 1, instead: the same report as JSON
```

```text
14:15:11.874 ERROR error                  GET /broken → shop  500  ValueError: price is missing
                                          at checkout  ./shop/views.py:23
                                          … 4 library frames
```

!!! note "Draft"
    This page describes design `dev-errors.md` (#616). It is published as
    `docs/reference/dev-errors.md` when the behaviour ships. The outputs shown here are
    the target form, drawn by a stand-in renderer from the binary's events. None of
    them was captured from `blastit` itself. The terminal view and the browser page
    show the recommended answers to the owner's open choices (#651).

## How a failure reaches you

```mermaid
flowchart LR
    app(["your app raises, crashes or hangs"]) --> blastit["Blastit"]
    blastit --> log["the log: one entry<br/>(always)"]
    blastit --> term["the terminal: the open<br/>error stays visible"]
    blastit --> page["the browser: an error page<br/>(dev, this machine only)"]
    blastit -. "production" .-> plain["the log in full;<br/>the client gets a plain error"]
```

## What one entry tells you

| You see | Meaning |
|---|---|
| `ValueError: price is missing` | the error and its message, as your code raised it |
| `at checkout  ./shop/views.py:23` | where it happened in your code, shown first; library frames follow, folded (`… 4 library frames`) |
| `GET /broken → shop  500` | the request it broke, its view, and the status that was sent |
| `· same as 14:15:11.874 (3×)` | the same error again, as one line with a count |
| `serving the last version that loaded` | a save broke the app, and the last working version is still serving |
| `restarting on the next request` | the view stopped; the next request starts a new one |
| `paused after 3 crashes; saving a file resumes it` | the view keeps crashing, so requests get `503` until you save |
| `hint: …` | what to change, when Blastit knows it |

Your app's own prints and logs still appear as they are, as `app` lines.

## The kinds of failure

| Kind | Example | What happens to your app |
|---|---|---|
| `exception` | a raise in a view, a PHP fatal, a rejected promise | keeps serving |
| `warning` | a PHP notice or deprecation, a Python or Node warning | keeps serving |
| `crash` | a segfault, `exit(1)`, an abort | restarted; paused after 3 crashes in a minute |
| `timeout` | a request that never answers | a `still waiting` line at 10 s, then `504` |
| `boot` | a syntax or import error at start | `blastit dev` stops and shows it |
| `reload` | a save that does not load | the last working version keeps serving |
| `compile` | a Vite, Svelte or Tailwind compile error | keeps serving; the page shows it |
| `refusal` | the port is already in use | `blastit dev` stops and says what to change |

!!! warning "This machine only"
    The browser page shows your code and your error messages. It exists only under
    `blastit dev` on `127.0.0.1` or `::1`, and only for requests addressed to that host.
    With `--host` and `BLASTIT_DEV_EXPOSE=1`, and in production, the client gets a
    plain error.

## In the terminal

On a terminal, the latest open error stays pinned under the scrolling log. It turns to
`✓ resolved` after the next good response:

```text
─────────────────────────────────────────────────────────────────────────────
 ● 1 open · 3 errors this session · last 14:15:16
   ValueError: price is missing
   shop  ./shop/views.py:23  still serving
```

It never takes over the screen and never reads your keyboard. It is not drawn when the
output is piped, or with `-q`.

## In the browser

A request that fails gets a page with the same facts. A framework page that already
shows the error, such as Django's debug page or React Router's error page, is kept. A
Vite app also shows the error in Vite's overlay. `curl` gets the same facts as plain
text.

## In CI and production

- `blastit check --json` lists the run's errors under `errors`. They do not fail the check on their own.
- Production writes the same entry, with every detail, to the log (`BLASTIT_LOG_FORMAT=json`). The client gets a plain `500`, `502`, `503` or `504`, never a trace.

## Where next

- [Log events](log-events.md): every field of the `error` event.
- [Command line](cli.md): `blastit dev` and its flags.
- [Local development](../local.md): working with `blastit dev`.
