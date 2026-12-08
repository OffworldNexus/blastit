# Command line: lsp and blastit-lsp

The overview and global options are on [Command line](cli.md).

## `blastit lsp` (Linux)

An editor spawns it; the one thing you run by hand is `blastit lsp --help`, which
prints the usage and exits `0`. The editor starts the session with no arguments —
`blastit lsp` — and registers the extensionless name `Blastfile` for the buffers it
serves. It speaks the Language Server Protocol on stdin/stdout: the editor sends
each document, so it reads no `./Blastfile`, no config and no network, and needs no
privileges; logs go to stderr, so stdout stays the protocol. An error carries the
sentence `blastit check` prints after its `Blastfile:` prefix, and a refusal with
no position is already one sentence — grants, queries and coverage stay with
[`blastit check`](cli-check.md#blastit-check). Formatting rewrites the file to the [canonical
layout](blastfile.md#formatting). It exits `0` after the client's `shutdown`; `1`
when the session ends without one — the client disappears, sends `exit` first, or
its stream cannot be framed; `2` for an argument it does not take. Never because a
document is broken. This command delegates to the same implementation as the
portable [`blastit-lsp`](#blastit-lsp).

## `blastit-lsp`

The same server as [`blastit lsp`](#blastit-lsp-linux), packaged as its own binary
for Linux, macOS and Windows. It is a console script of the `blastit` package (and of the
`py3-none` wheel), so `blastit-lsp --version` prints one line and exits `0` — the probe a
package manager or an editor extension makes before it spawns anything. An editor starts
it with no arguments — `<path>/blastit-lsp` — on stdin/stdout, and registers the
extensionless name `Blastfile`. Any other argument is one sentence on stderr and exit `2`. Started by
hand, it waits on stdin and exits `1` when the input ends. It
reads no `./Blastfile`, no `BLASTIT_*` variable and no configuration, opens no
socket, serves no application and holds no privilege. `blastit` itself stays the
Linux-only server: macOS and Windows get the **editor** only, because serving an app
needs Linux, as root or with the capability set ([deployments](../deploy/index.md)).
It exits `0` after the client's `shutdown`; `1` when the session ends without one —
the client disappears, sends `exit` first, or its stream cannot be framed. Never
because a document is broken.

The parser is the visible check: a `query` that does not parse gets one diagnostic
at its first token — the sentence `blastit check` prints on Linux.

Zed's extension finds the server itself, first match wins: an
`lsp.blastit-lsp.binary.path` you set, then `blastit-lsp` on the `PATH` it sees,
then `blastit lsp` there. Last, it takes this release's asset for your platform, unpacked
once and then reused from disk; a later start needs no network. To pin a
version, work offline, or use another editor, take the asset for your target from
[a release](https://github.com/OffworldNexus/blastit/releases) and unpack it — one
directory holding `blastit-lsp` (`blastit-lsp.exe` on Windows):

```text
# macOS, Apple silicon; Intel uses x86_64-apple-darwin, Linux the same command
tar -xzf blastit-lsp-aarch64-apple-darwin.tar.gz
# Windows (PowerShell)
Expand-Archive blastit-lsp-x86_64-pc-windows-msvc.zip -DestinationPath "$env:LOCALAPPDATA\blastit-lsp"
```

| Target | Asset |
|---|---|
| Linux x86_64 | `blastit-lsp-x86_64-unknown-linux-gnu.tar.gz` |
| Linux aarch64 | `blastit-lsp-aarch64-unknown-linux-gnu.tar.gz` |
| macOS Apple silicon | `blastit-lsp-aarch64-apple-darwin.tar.gz` |
| macOS Intel | `blastit-lsp-x86_64-apple-darwin.tar.gz` |
| Windows x86_64 | `blastit-lsp-x86_64-pc-windows-msvc.zip` |

Nothing else is built for the editor: no 32-bit target, no musl, no Windows on ARM.
Each asset is
`https://github.com/OffworldNexus/blastit/releases/latest/download/<asset>`, or the
same name under a tag. Shipped from the release that carries the portable server;
earlier tags have no `blastit-lsp-*` asset.

Keep that file anywhere permanent and name its absolute path — not its folder — in
`zed: open settings`, merging:

```json
{ "lsp": { "blastit-lsp": { "binary": { "path": "/Users/you/bin/blastit-lsp" } } } }
```

On Windows that value is `C:/Users/you/bin/blastit-lsp.exe` — forward slashes are
valid JSON and paste anywhere. That object is Zed's; another LSP client
needs only the file. On Linux a `blastit` binary works instead:

```json
{ "lsp": { "blastit-lsp": { "binary": { "path": "/usr/local/bin/blastit", "arguments": ["lsp"] } } } }
```

Without `arguments` it starts the serving server and fails closed — and `"arguments"`
belongs only beside a `blastit` path, never beside `blastit-lsp`. A macOS browser
download is quarantined: `xattr -d com.apple.quarantine blastit-lsp` clears it.

