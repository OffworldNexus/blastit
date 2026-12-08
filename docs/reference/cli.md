# Command line

| Command | For |
|---|---|
| `blastit dev` | your machine, no root; a Node view runs Vite inside it ([dev](../frameworks/vite/dev.md)) |
| `blastit check` | CI (`blastit test` is an alias) |
| `blastit fmt` | canonical `Blastfile` formatting (`--check` in CI) |
| `blastit lsp` | your editor, Linux |
| `blastit-lsp` | your editor, Linux/macOS/Windows |
| `blastit help [COMMAND]` | the usage text for one command (`dev`, `check`, `fmt`, `lsp`, `completions`) |
| `blastit completions bash\|zsh\|fish` | your shell's tab completion ([below](#blastit-completions)) |
| `blastit` | production |

`dev`, `check`, `fmt` and `blastit` read `./Blastfile` here; `BLASTIT_MANIFEST`
names another file, the only way to move it. There is no upward search.

Every example in this reference writes `blastit`. One binary serves Python, PHP and static, and the
installer's package — or a `uv add --dev blastit` pin — puts that name on `PATH`. A project
that pinned its own copy still runs it: `dev`, `check`, `fmt` and `lsp` hand off to
`./.venv/bin/blastit`, `./vendor/bin/blastit` or `./node_modules/.bin/blastit` when one is
present and safe, and `BLASTIT_NO_LOCAL_HANDOFF=1` keeps the global binary for every command
([which binary answers](#blastit)).

Colour is decided **per stream**: a stream that is not a terminal, a non-empty
`NO_COLOR`, or `TERM=dumb` gets plain text, so `blastit --help >help.txt` writes
none while the refusal it prints on stderr keeps its own.

Output, colour, errors and exit codes: [Conventions](cli-conventions.md).

`--color auto|always|never` (default `auto`) may stand before or after the command, and
`always` or `never` overrides `NO_COLOR`, `TERM=dumb` and `CLICOLOR_FORCE`. `always`
colours refusals and event rows even into a pipe; the help page and `--json` output stay
plain whatever the flag says.

```console
$ blastit --color never dev
```

`-q` and `-v` may stand before or after the command, as `--color` does, and giving both
is refused. They have no effect on `fmt`, `lsp`, `help` or `completions`: `fmt` writes its
own output, `lsp` speaks the protocol on stdout, and `help` and `completions` print a page or a script.

## Per command

* [dev and fmt](cli-dev-fmt.md) · [check](cli-check.md) · [lsp and blastit-lsp](cli-lsp.md)

## `blastit`

```console
$ blastit
$ blastit --preset digitalocean-paas
$ blastit --help
```

| Argument | What it does |
|---|---|
| *(none)* | runs the server, configuration from the environment |
| `--preset NAME`, `--preset=NAME` | one platform's defaults; a set `BLASTIT_*` or `PORT` still wins |
| `--help`, `-h` | prints the usage and the preset list |
| `-q`, `--quiet` | only problems and results: no banner, no `info` rows, app output included; warnings and errors still print (default: `info`) |
| `-v`, `--verbose` | add `debug` events (default level: `info`) |
| `-V`, `--version` | prints one line, `blastit <version>`, and answers only when the command line carries nothing else; `--help` and `--version` always answer from the global `blastit` |

There is no `--port` here: the listener is a [setting](settings.md) (`PORT` or
`BLASTIT_*`), and `blastit --port 8080` exits `2`, naming `--port` and pointing at
`PORT=<n>`; the `-p` spelling is refused the same way. An unknown `--preset` is
the same usage error: it exits `2` **before stage 0** and names both presets
(`digitalocean-paas`, `compose-traefik`), so a typo never becomes an unprivileged
boot.

Production **fails closed**: without root or the capability set in
[the settings](settings.md#privileges-and-the-uid-layout), and without seccomp,
it exits `1` and points at `blastit dev`. `--preset` belongs to stage 0;
`--stage=1` and `--role=…` are internal and refuse it. For a Node app,
[production](../frameworks/node/production.md) covers the prebuilt handler and the
checks made before it binds.

### Which binary answers { #which-binary }

`dev`, `check`, `fmt` and `lsp` run the project's own `blastit` when
`./.venv/bin/blastit`, `./vendor/bin/blastit` or `./node_modules/.bin/blastit` is present
and safe. An activated `$VIRTUAL_ENV` names the first candidate instead of the `./.venv`
beside the working directory. An ambient candidate that fails a safety check is **skipped**
with one warning line — an unusual checkout or a third-party `node_modules` never bricks
the command — and probing continues with the next candidate, then the global binary.
`BLASTIT_BIN` is the one path you name yourself: it is probed last, and a failure there is
a **refusal** (`1`), not a skip, because you pointed at it. `BLASTIT_NO_LOCAL_HANDOFF`
keeps the global binary for every command. `Serve` never hands off: `--version` and
`--help` answer from the binary you typed.

## `blastit completions`

```console
$ source <(blastit completions bash)                 # put it in ~/.bashrc
$ blastit completions fish | source                  # put it in config.fish
$ mkdir -p ~/.zfunc && blastit completions zsh > ~/.zfunc/_blastit
```

zsh: add `fpath=(~/.zfunc $fpath)` before `compinit` in `~/.zshrc`.

`blastit completions bash`, `zsh` or `fish` prints that shell's completion script on
stdout and exits `0`. The script completes the public commands and their flags, the
`--color` and `--preset` values, and no internal flag. It answers without a handoff and
without a configuration, so it works in any directory. A missing or unknown shell exits
`2`.
