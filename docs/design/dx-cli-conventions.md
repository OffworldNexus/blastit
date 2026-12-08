# Command-line conventions

Every `blastit` command reads input, prints output and fails in the same way. These three commands show all of it:

```console
$ blastit --help                 # every command, one line each
$ blastit check --help           # purpose, usage, options, examples, exit codes
$ blastit chek                   # a typo: what was wrong, and the command to run
```

```text
error: blastit has no command `chek`
  fix: blastit check
```

!!! note "Draft"
    This page describes the behaviour of design `cli-ux.md` (#610). It is
    published as `docs/reference/cli-conventions.md` when that behaviour ships.
    The error layout, `--color`, `-q`/`-v`, completions, the waiting line and the
    colours show the recommended options of the owner's open choices (#617); the
    published page follows the answers.

## The shape of a command line

```mermaid
flowchart LR
    line(["blastit [OPTIONS] [COMMAND] [ARGS]"]) --> cmd{"command"}
    cmd -- "none" --> prod["production server"]
    cmd -- "dev · check · fmt · lsp" --> run["runs, reads ./Blastfile"]
    cmd -- "help · completions" --> info["prints, reads nothing"]
    run -- "--json (check)" --> doc["stdout: one JSON document"]
    run -- "human" --> txt["stdout: the result<br/>stderr: progress, warnings, errors"]
```

| Option | Where | Same as |
|---|---|---|
| `--color auto\|always\|never` | anywhere | overrides `NO_COLOR`, `TERM=dumb` and `CLICOLOR_FORCE` unless it is `auto` |
| `-q`, `--quiet` | anywhere | `BLASTIT_LOG_LEVEL=warn` |
| `-v`, `--verbose` | anywhere | `BLASTIT_LOG_LEVEL=debug` |
| `-h`, `--help` | anywhere | `blastit help COMMAND` |
| `-V`, `--version` | on its own | prints `blastit 0.2.1` |
| `dev --port N` | `dev` | `PORT=N` |
| `--preset NAME` | production | `BLASTIT_PRESET=NAME` |

A flag wins over its variable, and a variable wins over the default.
`blastit test` is another name for `blastit check`. Help fits 80 columns and is
never shown through a pager.

## Where output goes

- **stdout** is the result. That means the help you asked for, the `check` report, the `fmt --check` diff, a completion script, and the log stream of `blastit` and `blastit dev`.
- **stderr** is everything about the run: the `dev` banner with its clickable `http://127.0.0.1:8080`, progress lines, warnings, errors, and the output of your tests under `check`.
- **`--json`** puts exactly one document on stdout, or nothing if the command could not start. You can pipe it straight into `jq`.
- **Success** is one line: `ready in 0.4s`, `…, clean`, `rewrote ./Blastfile`.

## Errors and warnings

Every problem takes at most three lines: what happened, why, and the fix. The fix
is a command or an edit you can copy. Files are named relative to your project.

```text
warning: ./handler.mjs is writable by group or others (mode 664)
  why: production refuses an entry another user can change
  fix: chmod go-w ./handler.mjs
```

`error:` means the command stopped. `warning:` means it carried on, but production
would refuse this or something needs your attention. In the log stream, the same
problem is a single line whose source names the part of Blastit that found it.
`app.output` is reserved for what your app printed.

When your app raises an exception, the log shows it once, as one block: the class,
the message, then your own `file:line` frames, with library frames dimmed and
folded. If the same exception happens again, it takes one line with a count.
Production writes the same trace to its log and never sends it to the browser.

## Colour, width and symbols

- Colour is decided per stream, and the first rule that matches wins:
  1. `--color never` turns colour off.
  2. `--color always` turns it on.
  3. `NO_COLOR` turns it off.
  4. `TERM=dumb` turns it off.
  5. `CLICOLOR_FORCE` turns it on, even into a pipe.
  6. Otherwise, a terminal gets colour and a pipe or a file gets none.
- Colour never says anything on its own: `error:`, `WARN` and `404` are words first. Blastit uses 16 colours, with no background colour, readable on light and dark themes.
- On a terminal, tables shorten their long cells to fit (`…`). Addresses, commands and status codes are never shortened. Output sent to a pipe is never shortened, and log lines are never wrapped.
- `·`, `→` and `…` become `-`, `->` and `...` when the terminal is not UTF-8.
- Log times are UTC, the same as the `ts` field of the JSON logs.

## Waiting and stopping

- Before every wait that can take more than about a second, a line on stderr says what Blastit is waiting for. On a terminal, that line updates in place when the wait ends. Nothing spins or blinks.
- Ctrl-C, or a stop signal, on `blastit dev` or `blastit` finishes the requests in flight and prints one summary line. Press Ctrl-C again to stop at once (exit `130`).
- Ctrl-C on `blastit check` stops the run and says that nothing was verified.
- Blastit never asks a question and never waits for you to type.

## Exit codes

| Code | Meaning | Example |
|---|---|---|
| `0` | done, or stopped cleanly | `check` found nothing, `dev` stopped with Ctrl-C |
| `1` | the answer is no, or it could not run | `check` findings, `fmt --check` not canonical, port taken, production refused to start |
| `2` | a usage or configuration mistake | unknown flag, a `Blastfile` that does not parse, `node` below 22 under `check` |
| `3` | your tests failed (`check`) | the test run failed or collected no test |
| `130` | interrupted before it finished | Ctrl-C during `check`, a second Ctrl-C on `dev` |

## Shell completions

```console
$ mkdir -p ~/.local/share/bash-completion/completions && blastit completions bash > ~/.local/share/bash-completion/completions/blastit
$ mkdir -p ~/.zfunc && blastit completions zsh > ~/.zfunc/_blastit
$ mkdir -p ~/.config/fish/completions && blastit completions fish > ~/.config/fish/completions/blastit.fish
```

For zsh, add `fpath=(~/.zfunc $fpath)` before `compinit` in `~/.zshrc`.

They complete commands, flags and preset names.

??? note "What Blastit never prints"
    Emojis, animations, a pager, prompts, a full usage text after a mistake,
    shortened addresses or commands, colour in files or JSON, or a stack trace
    split into one log line per frame.

## Where next

- [Command line](../reference/cli.md): every command and every flag.
- [Log events](../reference/log-events.md): the fields behind each log line.
- [CI/CD](../ci.md): `blastit check --json` in a pipeline.
