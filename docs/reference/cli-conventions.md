# Command-line conventions

Every `blastit` command reads input, prints output and fails in the same way.
These three commands show the pattern:

```console
$ blastit --help                 # every command, one line each
$ blastit check --help           # purpose, usage, options, examples, exit codes
$ blastit chek                   # a typo: what was wrong, and the command to run
```

```text
error: blastit has no command `chek`
  fix: blastit check
```

```mermaid
flowchart LR
    line(["blastit [OPTIONS] [COMMAND] [ARGS]"]) --> cmd{"command"}
    cmd -- "none" --> prod["production server"]
    cmd -- "dev · check · fmt · lsp" --> run["runs, reads ./Blastfile"]
    cmd -- "help · completions" --> info["prints, reads nothing"]
    run -- "--json (check)" --> doc["stdout: one JSON document"]
    run -- "human" --> txt["stdout: the result or event rows<br/>stderr: banner, phases, warnings, refusals"]
```

## The shape of a command line

| Option | Where | Same as |
|---|---|---|
| `--color auto\|always\|never` | anywhere | overrides `NO_COLOR`, `TERM=dumb`, `CLICOLOR_FORCE` unless `auto` |
| `-q`, `--quiet` | anywhere | `BLASTIT_LOG_LEVEL=warn` |
| `-v`, `--verbose` | anywhere | `BLASTIT_LOG_LEVEL=debug` |
| `-h`, `--help` | anywhere | `blastit help COMMAND` |
| `-V`, `--version` | on its own | prints the version |
| `dev --port N` | `dev` | `PORT=N` |
| `--preset NAME` | production | `BLASTIT_PRESET=NAME` |

A flag wins over its variable, and a variable wins over the default.
`blastit test` is another name for `blastit check`.

`blastit help COMMAND`, `COMMAND --help` and `-h` print the same page. Each page
starts with one sentence saying what the command does, then usage, options, two
examples (three for `completions`), exit codes and see also. Help wraps at 80
columns, is plain text, and is never paged.

## Where output goes

- **stdout** is the result: the help you asked for, the `check` report, the `fmt --check` diff, a completion script, and the event stream of `blastit` and `blastit dev`, exceptions included.
- **stderr** is everything around the result: the `dev` banner with its clickable `http://127.0.0.1:8080`, the ready line, phase lines, warnings, boot refusals, the stop summary, and the output of your tests under `check`.
- **`--json`** puts exactly one document on stdout, or nothing if the command could not start. Everything else goes to stderr.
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
would refuse this or something needs your attention. A boot refusal, such as
production refusing to start without privileges, is written to stderr and exits `1`.
An unknown command or flag exits `2` and names the nearest valid one on a `fix:`
line: `blastit dev --prot 3` answers `fix: blastit dev --port 3`.

## Colour, width and symbols

- Colour is decided per stream. The first match wins: `--color never`, `--color always`, `NO_COLOR`, `TERM=dumb`, `CLICOLOR_FORCE`; otherwise a terminal gets colour and a pipe or file gets none.
- The help page and `--json` output stay plain whatever `--color` says.
- Colour never says anything on its own: `error:`, `WARN` and `404` are words first. Blastit uses 16 colours, with no background colour, readable on light and dark themes.
- On a terminal, tables shorten long cells to fit (`…`). Addresses, commands and status codes are never shortened, and output sent to a pipe is never shortened.
- `·`, `→` and `…` become `-`, `->` and `...` when the terminal is not UTF-8.
- Log times are UTC, the same as the `ts` field of the JSON logs.

## Waiting and stopping

- Before every wait that can take more than about a second, a line on stderr says what Blastit is waiting for. On a terminal, that line updates in place when the wait ends. Nothing spins or blinks.
- Ctrl-C on `blastit dev` or `blastit` finishes the requests in flight and prints one summary line. A second Ctrl-C stops at once (exit `130`).
- Ctrl-C on `blastit check` stops the run and says that nothing was verified.
- Blastit never asks a question and never waits for you to type.

## Exit codes

| Code | Meaning | Example |
|---|---|---|
| `0` | done, or stopped cleanly | `check` found nothing; `dev` stopped with Ctrl-C |
| `1` | the answer is no, or it could not run | `check` findings; port taken |
| `2` | a usage or configuration mistake | unknown flag; a `Blastfile` that does not parse |
| `3` | your tests failed (`check`) | the test run failed or collected no test |
| `130` | interrupted before it finished | Ctrl-C during `check` |

## Shell completions

```console
$ source <(blastit completions bash)                 # bash: add it to ~/.bashrc
$ blastit completions fish | source                  # fish: add it to config.fish
$ blastit completions zsh > ~/.zfunc/_blastit        # zsh: on $fpath, before compinit
```

For zsh, create `~/.zfunc` if it does not exist, and add `fpath=(~/.zfunc $fpath)`
before `compinit` in `~/.zshrc`. The scripts complete commands, flags, the `--color`
and `--preset` values, and no internal flag.

??? note "What Blastit never prints"
    Emojis, animations, a pager, prompts, a full usage text after a mistake,
    shortened addresses or commands, colour in files or JSON, or a stack trace
    split into one log line per frame.

## Where next

- [Command line](cli.md): every command and every flag.
- [Settings](settings.md): the variables named above and the rest.
- [Log events](log-events.md): the fields behind each log line.
- [CI/CD](../ci.md): `blastit check --json` in a pipeline.
