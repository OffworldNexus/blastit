# Command line: dev and fmt

The overview and global options are on [Command line](cli.md).

## `blastit dev`

```console
$ blastit dev
$ blastit dev --port 9000
$ blastit dev --learn
$ blastit dev --no-reload
```

| Flag | Default | What it does |
|---|---|---|
| `--port N` | `8080`, or `PORT` | listen on `N` |
| `--host ADDR` | `127.0.0.1` | expose the server on another address; also needs `BLASTIT_DEV_EXPOSE=1`, and the boot line names the address and your uid |
| `--learn` | off | allow what the file lacks and record it; writes exact `query` lines to the `Blastfile` when it stops. A statement that inlines a literal value is refused instead of written — one `learn: refused` line on stderr — and the run exits `1` |
| `--no-reload` | reload on | turn live reload off: nothing is watched, and no `dev.reload.unavailable` is printed. An app that fails at first boot then refuses the boot (exit `1`) instead of serving the error page |

Every mistake on a public command is one refusal on stderr and exit `2`, the same
for `dev`, `check` (and `test`), `fmt` and `lsp`. It names the token that was wrong,
and its `fix:` line is the command you typed with that token corrected, for example
`blastit dev --prot 3` answers `fix: blastit dev --port 3`.

It runs the real process topology — http, scheduler, dbproxy and one view per
route — on your own uid, with the stage-0 secret swap and the policy checks. It
is not a sandbox: the banner says so, and the `boot` event reports
`"privilege": "unprivileged-dev"`. Logs are pretty; `BLASTIT_LOG_FORMAT` wins.
Reload is on by default in `dev` only and needs the host kernel to allow it: a
container profile that denies it gets one warning at boot, and serving continues.
A taken port exits `1` with `binding 127.0.0.1:8080: Address already in use`; pick
another with `--port`.

## `blastit fmt`

`blastit fmt [PATH]` rewrites `./Blastfile` (or `PATH`) to its [canonical
layout](blastfile.md#formatting), preserving comments; `blastit fmt --check
[PATH]` writes nothing and exits `0` when the file is canonical, `1` when it
needs formatting, or `2` when the file does not parse or cannot be read.

