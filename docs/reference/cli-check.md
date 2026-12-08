# Command line: check

The overview and global options are on [Command line](cli.md).

## `blastit check`

```console
$ blastit check
$ blastit check --json
$ blastit check --learn
$ blastit check --learn --dry-run
$ blastit check -- -k products
```

| Flag | Default | What it does |
|---|---|---|
| *(none)* | — | run `pytest -q`, then check every request and statement against the `Blastfile`; an all-static file audits every `root` and runs no `pytest` |
| `--json` | off | one JSON document on stdout; everything else on stderr |
| `--learn` | off | record instead of failing: write the exact `query '<sql>'` for every statement the audit reports missing into the `view`/`trait` that owns it, plus a `view` for an unrouted path; never widen a view it did not have to edit; an all-static file has nothing to learn (`2`) |
| `--dry-run` | off | with `--learn`: print the proposal, write nothing |
| `-- ARGS…` | — | pass `ARGS` to pytest; Blastit's own `--blastit-manifest` and `--blastit-live-server` are refused (`2`) |

`--json` prints one document on stdout: `schema_version`, `ok`, `requests`,
`statements`, `routes`, `proxies`, `findings`. Under `--learn` the document is
the proposal instead: `{"proposed": {"routes": N, "queries": N}, "wrote":
true|false}`, and `--dry-run` writes nothing (`"wrote": false`). `--learn`
replaces the `Blastfile` atomically, and only after the suite passed: a failed run
leaves it untouched ([details](../ci.md#bootstrap-an-existing-project)).

Exit codes: `0` clean, `1` findings, `2` it could not start, `3` the suite
failed (`pytest` exit `5`, no tests collected, is `3`). An all-static file
stops at `0` or `2`, with nothing run. [What it checks](../ci.md#what-it-fails-on)
and [the `--json` contract](../ci.md#for-agents-json) are on the CI page.
`blastit test` is the same command under its other name.

For an `entrypoint node` file, or an `entrypoint vite` file that builds a server module,
`check` first runs the Node gate: the `node` binary (`BLASTIT_NODE`, or `node` on `PATH`),
its version (Node 22 or later), and a fresh build of the entry. A refusal is exit `2`,
with the sentence [Node troubleshooting](../frameworks/node/troubleshooting.md) lists. If the
shim or the entry is group- or other-writable, one `node:` advisory line goes to stderr.
When the gate passes, `check` runs no pytest suite and exits `2` with one sentence:

```text
blastit check: the check suite runs Python tests (pytest), but this app's entrypoint is Node, and Node has no test runner yet, so nothing ran: run blastit dev to serve it
```

An `entrypoint vite` file that serves a built folder, such as `dist`, is static-only: it
needs no Node, runs nothing, and exits `0` after one warning line for each view it does
not serve, such as `blastit check: warning: view "site" is not served: entrypoint vite serves the built folder "dist" at /`.
Vite app details: [Vite & SvelteKit](../frameworks/vite/index.md). Node server details: [Node (your own server)](../frameworks/node/index.md).

