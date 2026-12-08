---
status: Accepted
owner: architect
issue: "#610"
adr: ADR-0020
---
# CLI strategy: parsing, display, colour and UX patterns

One rulebook that every `blastit` command follows, and **one internal crate,
`blastit-term`, that is the only code in the workspace that knows about spaces,
widths, ANSI, terminals, `NO_COLOR` and layout**. Commands build typed values
(a `Refusal`, a `Table`, a `HelpPage`, a `Trace`, a check `Report`) and hand them
to it. One value produces both the human text and the `--json` document, so the two
cannot drift.

The user-facing conventions are in [`cli-conventions.md`](../reference/cli-conventions.md).
Slice S2 publishes them as `docs/reference/cli-conventions.md` once the behaviour
they describe ships. This document covers the internals and the migration.

## 1. Developer Experience target

### 1.1 What the developer types

```mermaid
flowchart LR
    blastit(["blastit [GLOBAL] [COMMAND] [ARGS]"]) --> none["(no command)<br/>production server"]
    blastit --> dev["dev<br/>this machine, no sudo"]
    blastit --> check["check · alias test<br/>CI verification"]
    blastit --> fmt["fmt<br/>canonical Blastfile"]
    blastit --> lsp["lsp<br/>editors"]
    blastit --> completions["completions SHELL<br/>bash · zsh · fish"]
    blastit --> help["help [COMMAND]"]
    global["GLOBAL, anywhere on the line:<br/>--color auto|always|never · -q · -v · -h · -V"] -.-> blastit
```

| Surface | Decision | Why |
|---|---|---|
| Commands | `dev`, `check` (alias `test`), `fmt`, `lsp`, `completions`, `help`. No command means production. | Production keeps the bare `blastit` that every container `CMD` already uses. There is no `serve` or `learn` command: learning is `dev --learn` / `check --learn`, a mode of a run that observes. |
| Global flags | `-h/--help` and `-V/--version` (alone, prints `blastit 0.2.1`), plus `--color WHEN` and `-q/--quiet`, `-v/--verbose` if the owner picks them (#617 choices 2 and 3, §1.3), accepted before or after the command | These are the switches every CLI user tries first. |
| Command flags | `dev`: `--port`, `--host`, `--learn`, `--no-reload`. `check`: `--json`, `--learn`, `--dry-run`, `-- ARGS`. `fmt`: `--check`, `PATH`. Production: `--preset NAME` | Unchanged. `--json` only exists where there is a document. |
| Environment | Blastit's own: `PORT` (`--port`), `BLASTIT_PRESET` (`--preset`), `BLASTIT_LOG_LEVEL` (`-q`/`-v`), `BLASTIT_LOG_FORMAT`. **Newly honoured standard variables**: `CLICOLOR_FORCE`, `COLUMNS`, `LC_ALL`/`LC_CTYPE`/`LANG` (glyphs), next to the existing `NO_COLOR` and `TERM` | No new `BLASTIT_*` variable. A flag wins over its variable, and a variable wins over the default. |
| Mistakes | Exit `2` on every public command (`dev` exits `1` today, and that changes), with one refusal naming the nearest valid word and the corrected command | AGENTS.md rule 4 |
| Cross-command flags | `blastit --port 8080` still answers with the production setting (`fix: PORT=8080 blastit`). `dev --preset` and `fmt --manifest` keep their hints. | The hints of today's parser survive (§4.4). |
| Internal re-exec grammar | `--stage=1`, `--role=…`, `--config-fd`, … are parsed by a **separate parser type** that help, suggestions and completions never see | clap suggests hidden flags and completes them, so hiding them is not enough (§4.4). |
| Completions | `blastit completions bash\|zsh\|fish` prints a script on stdout, if the owner picks it (#617 choice 4) | Generated from the same command model |

### 1.2 What the developer sees: before and after (captured from the real binary)

Every "before" block was captured on 2026-12-07 from `develop` at `55cb1baa`
(`blastit 0.2.1`, debug build), in a scratch project.

**A mistyped command.** Before: 17 lines, exit 2.

```text
$ blastit chek
blastit: unknown subcommand 'chek' — run 'blastit --help'
usage:
  blastit [--preset NAME]                    production: stage 0, the real environment
  blastit dev     [--port N] [--host ADDR] [--learn] [--no-reload]
  … 12 more lines of usage and presets, up to 112 columns wide …
```

After: 2 lines, exit 2.

```text
$ blastit chek
error: blastit has no command `chek`
  fix: blastit check
```

**A mistyped flag.** Before, `blastit dev --prot 3` printed
`blastit dev: unknown argument `--prot` — run 'blastit dev --help'` and **exited 1**,
while `check` exits 2 for the same mistake. After, exit 2:

```text
$ blastit dev --prot 3
error: blastit dev has no flag `--prot`
  fix: blastit dev --port 3
```

The fix line is the command the developer typed with the one token replaced, so it
can be pasted as is. With no close match, the fix is `blastit dev --help`.

**A flag that belongs elsewhere.** Today `blastit --port 8080` gives a
`--port is a blastit dev flag; production takes PORT=<n>` sentence. After:

```text
$ blastit --port 8080
error: production blastit has no flag `--port`; it reads the PORT setting
  fix: PORT=8080 blastit
```

**An unknown preset.** Before: one 230-column sentence repeating both preset
descriptions, then the 17-line usage. After, exit 2:

```text
$ blastit --preset nope
error: there is no preset `nope`
  why: the presets are digitalocean-paas and compose-traefik
  fix: blastit --help
```

**`blastit --help`.** Before: the 17-line block above, with column-45 alignment,
112-column preset lines, and "audit a pytest suite". After, at 80 columns:

```text
blastit: run each route of a web app in its own sandbox, with only the rights
it declares

Usage: blastit [OPTIONS] [COMMAND]

Commands:
  dev           run the app on this machine, no sudo, with live reload
  check         prove the Blastfile matches what the app does (CI); alias: test
  fmt           rewrite a Blastfile in its canonical layout
  lsp           language server for editors, on stdin and stdout
  completions   print shell completions for bash, zsh or fish
  help          show the help of a command
  (none)        serve in production: needs root or capabilities, fails closed

Options:
  --preset NAME   production defaults for a platform: digitalocean-paas,
                  compose-traefik (also BLASTIT_PRESET)
  --color WHEN    auto, always or never (default auto)
  -q, --quiet     only problems and results
  -v, --verbose   also debug events
  -h, --help      show this help
  -V, --version   print the version

Exit codes: 0 done · 1 refused or failed · 2 usage or configuration error

See also: blastit help dev, https://offworldnexus.github.io/blastit/
```

**`blastit test --help`.** Before (the text #609 quotes): no sentence saying what
the command does, and `pytest` named in a multi-runtime tool. After, at 80
columns, with every line generated from the `HelpPage` value (§4.4):

```text
blastit check: prove the Blastfile matches what the app really does

Runs the app's tests through Blastit, then fails if a request reached no view,
a query was not granted, or a grant or view was never used.

Usage: blastit check [OPTIONS] [-- TEST_ARGS...]
       blastit test …   (the same command)

Options:
  --json          one JSON report on stdout; everything else on stderr
  --learn         write what the run needed into the Blastfile
  --dry-run       with --learn: show the change, write nothing
  -- TEST_ARGS    passed to the app's test runner (pytest for Python)
  -h, --help      show this help

Examples:
  blastit check           run the tests and verify the Blastfile
  blastit check --json    the same, as one document for CI and agents

Exit codes:
  0  clean    1  findings    2  could not start    3  the tests failed

See also: blastit dev --help, https://offworldnexus.github.io/blastit/ci/
```

**`blastit check` on a Node project (#608).** Before:

```text
node: the entry /tmp/claude-1000/-home-remy-…/nodeapp/handler.mjs (mode 664) is group- or other-writable; production refuses it. Fix: chmod go-w on the file(s) named above
blastit check: the check suite runs Python tests (pytest), but this app's entrypoint is Node, and Node has no test runner yet, so nothing ran: run blastit dev to serve it
```

After (stderr, exit 2 unchanged; #608 owns the final words):

```text
warning: ./handler.mjs is writable by group or others (mode 664)
  why: production refuses an entry another user can change
  fix: chmod go-w ./handler.mjs
error: nothing was verified: blastit check runs no test suite for Node apps
  why: the Node gate passed (node 26.14.0, fresh build); that is all check runs for Node
  fix: blastit dev, then exercise the app
```

**The same advisory in the `blastit dev` log.** Before:

```text
10:55:38.136 WARN  app.output             stderr  node: the entry /tmp/claude-1000/-home-remy-…/nodeapp/handler.mjs (mode 664) is group- or other-writable; production refuses it. Fix: chmod go-w on the file(s) named above
```

After: Blastit's own line carries its own source, the path is relative, and the fix
is a command. An event row is one line by rule (R7), so it may be wider than the
terminal.

```text
10:55:38.136 WARN  node                   ./handler.mjs is writable by group or others (mode 664); production refuses it · fix: chmod go-w ./handler.mjs
```

**The `blastit dev` banner.** Before: stdout, hand-padded, internal component
names, and `0 routes` while it serves a site.

```text
  blastit dev · single-uid simulation · http://127.0.0.1:18432
  Not a sandbox. Production `blastit` refuses to run like this.
  http · scheduler · dbproxy · 0 routes
  static  /  GET, HEAD  public
```

After: stderr. The table is a `Table` value, the URL a `Link`, and the `learn`
badge appears when `--learn` is on.

```text
blastit dev · single-uid simulation · http://127.0.0.1:18432 · learn
  not a sandbox: production blastit refuses to run like this
  static  /  GET, HEAD  ./public
ready in 0.4s · 1 mount, 0 views
```

**A dead grant in the `check` report.** The wording stays (it is pinned by
`e2e_check_fmt.rs:421`). Only the producer changes: the human lines and the JSON
member come from one `Finding` value, and its `fix.to` is both the `fix:` text and
the JSON `fix.to`:

```text
  view shop: 1 grant never used on proxy db
    SELECT "p"."id" FROM "p" WHERE "p"."id" = $?
      fix: remove it from view shop postgres
```

```json
{"kind": "dead_grant", "view": "shop", "proxy": "db", "sql": "SELECT \"p\".\"id\" FROM \"p\" WHERE \"p\".\"id\" = $?", "fix": {"op": "remove_query", "to": "view shop postgres"}}
```

**An exception in the app (#614).** Before (owner's SvelteKit paste): there is no
trace, only the framework's one-liner as `WARN app.output stderr 500 GET /` and the
request line. The display model the design provides (§5.10) is below. #614 owns the
capture and its exact content.

```text
12:01:03.114 ERROR exception              GET / → site  TypeError: Cannot read properties of undefined (reading 'title')
                                          at load  src/routes/+page.server.ts:12:18
                                          at fetchData  src/lib/data.ts:40:9
                                          … 9 library frames (node_modules)
12:01:03.120 ERROR request                GET / → site  500  6.1ms
12:01:09.402 ERROR exception              GET / → site  TypeError: Cannot read properties of undefined (reading 'title') · same as 12:01:03.114 (2nd time)
```

### 1.3 Pending owner choices (#617)

Six things the developer sees or types are **open questions for the owner in #617**.
This document writes the recommended option (A) wherever an example or a
requirement needs a concrete form. That form is a recommendation, not a decision.
Each row lists what depends on the choice and what changes under the other options.
The types, the parser model, the crate boundary, the stream contract and the exit
codes are the same under every option.

| #617 choice | Recommended (A), as written here | Depends on it | Under B | Under C |
|---|---|---|---|---|
| 1. Error and warning layout | `error:`/`warning:` head, indented `why:`/`fix:` lines | R2, R3; §1.2 refusal examples; §5.5; `blocks.rs` render + goldens (S1); boot refusals (S3); stories "Typos answered with the fix", "Every problem says what, why and how to fix it" | One line: `blastit dev: <what> — fix: <fix>`. The `Refusal { what, why, fix }` value is unchanged; only its render function, the goldens and the §1.2 examples change. R3's "one line each" becomes "one line in total, wrapped at 80" | A, with the command name in the head (`blastit dev: error: …`): one extra span in the render function |
| 2. Colour switch | `--color auto\|always\|never`, and R4's precedence rows (1)–(2) | §1.1 global flags; R4 rows 1–2; R11 (`--color` values); `Facts.choice`/`ColorChoice` (§4.3); `Global` (§4.4); slice S2; story "Colour only where it helps" (`--color` wording); conventions page option table | `--colour`, with `--color` accepted as an alias; same precedence | No flag: R4 loses rows 1–2, `Facts` has no `choice`, nothing in S2, and the story and page drop the `--color` wording. `NO_COLOR`, `TERM=dumb`, `CLICOLOR_FORCE` and the TTY rule stay |
| 3. Quieter and louder | `-q/--quiet`, `-v/--verbose` | R12; §1.1; §4.5 verbosity override; §5.1; slice S2; story "Quiet and verbose"; conventions page table | No flags: R12 and the §4.5 override are dropped, `BLASTIT_LOG_LEVEL` stays the only switch, and the story is withdrawn | — |
| 4. Shell completions | `blastit completions bash\|zsh\|fish` with `clap_complete` | R11; §1.1 command list; §4.4 "Completions"; the `clap_complete` dependency (ADR-0020 Consequences); slice S2; story "Shell completions"; conventions page section | No `completions` command and no `clap_complete`: R11, the story, the S2 item and the page section are dropped. The `Reexec` split stays, because it also keeps internal flags out of suggestions | — |
| 5. Waiting indicator | A static `Phase` line, rewritten in place once when the wait ends | §5.6; §5.8; R16 ("animation"); `Phase` (§4.3); slice S3; story "Waiting is visible"; ADR-0020 point 7 | A spinner on a rewrite-capable TTY. Its frames are redrawn by the wait's existing poll loop (one redraw per poll timeout of at most 100 ms), never by a thread, so §6.3 still holds. A non-TTY gets the plain line. R16 and §5.8 allow animation on a rewrite-capable TTY only, and the story says "an indicator moves while it waits" | — |
| 6. Colours | §5.4 palette: bold red errors, bold yellow warnings, green success, cyan links and commands, bold paths and values, dim secondary text | §5.4; `sgr.rs` role table + goldens (S1); status colours (§5.3); exception frame dimming (§5.10) | Only `Error` and `Warning` roles get SGR. Every other role renders in the default colour, and R5 is unchanged. A one-table change in `sgr.rs` plus the goldens | — |

**Slices.** S1 (the crate, the parser, refusals, exit 2) ships under any answer. It
depends on choices 1 and 6 only through `blocks.rs`'s render function and
`sgr.rs`'s role table, which are written to whatever the owner answers. `--color`,
`-q`/`-v` and `completions` are in S2, and each is built only if its choice is A or B.
The spinner variant, if chosen, is in S3.

## 2. Goals and non-goals

**Goals:**
- one parser library and one rendering crate;
- one help template for every command;
- one refusal shape;
- one palette, with defined fallbacks;
- one width model;
- one stream contract (stdout and stderr, human and `--json`);
- one exception display model;
- one exit-code table;
- enforcement by crate, type and compiler boundaries;
- a migration in four slices that deletes every hand-formatting site.

**Non-goals:**
- a TUI, interactive prompts or a pager;
- themes or palettes the user can configure;
- localisation;
- OSC 8 hyperlinks, 256-colour or truecolor;
- `--json` for commands that produce no document (`dev`, `fmt`);
- changing what `check` admits (#608 keeps that out of scope);
- capturing exceptions per runtime, and the browser-side error page (#614 and the owner).

## 3. Requirements

User-visible. R1 to R15 each map to a proposed story in §9 and to an E2E test
against the real binary:

- **R1** `blastit --help` lists every public command with one line saying what it does. `blastit <cmd> --help` and `blastit help <cmd>` print the same page: a one-line purpose, a 1–3 line description, usage, options with their meaning, 2 examples, exit codes, and "see also". The wording is runtime-neutral, the page fits 80 columns, and no internal flag appears.
- **R2** *(layout pending #617 choice 1)* Every usage mistake on a public command exits `2` and prints, on stderr only, one refusal of at most 3 lines that names the offending token. When the token is close to a valid command, flag or preset, the `fix:` line is the typed command with that token replaced. A flag that belongs to another command or to a setting gets that hint (§1.2).
- **R3** *(pending #617 choice 1; §1.3 gives the B/C forms)* Every refusal and warning has the shape `error:` or `warning:` + what happened, then an optional `  why:` and an optional `  fix:`. Each part is one line; past 80 columns it wraps with a hanging indent. A `fix:` is a command or an edit the developer can copy, and files are named relative to the working directory.
- **R4** *(rows 1–2 and the flag spelling pending #617 choice 2)* Colour is decided per stream, by the first rule that applies: (1) `--color never` → none; (2) `--color always` → colour, even on a pipe; (3) a non-empty `NO_COLOR` → none; (4) `TERM=dumb` → none; (5) `CLICOLOR_FORCE` set, non-empty and not `0` → colour, even on a pipe; (6) otherwise, colour if and only if the stream is a terminal. JSON never carries colour.
- **R5** Colour never carries meaning alone: every coloured role also has a word (`error:`, `WARN`, `200`, `clean`).
- **R6** With `--json`, stdout carries exactly one JSON document, or nothing if the command refused before it had one. Everything else goes to stderr, including the app's test output.
- **R7** Tables fit the terminal by shortening long cells (paths in the middle, prose at the end, `…`). URLs, commands and statuses are never shortened, and nothing is shortened on a non-terminal stream. Event rows and exception frames are never wrapped or shortened, so they stay grep-able; `MAX_EVENT_BYTES` remains the only cap.
- **R8** Each of the check report, the learn proposal, the boot summary, a refusal and an exception is one value that produces both the human text and the JSON. No fact appears in only one of the two, except for the human count wording.
- **R9** Log rows separate the app's output from Blastit's. `app.output` is used only for bytes the app wrote: `info` for both streams, with the stream shown. Blastit's own lines carry their component (`node`, `view`, `pin`, `manifest`, …) and a level that matches what they mean.
- **R10** Signals. The first Ctrl-C or SIGTERM on `blastit` or `blastit dev` drains, prints one summary line on stderr (`stopped after 4m12s · 37 requests · 2 refused queries`) and exits `0`. A second one stops at once with exit `130`. On `check` and `fmt`, Ctrl-C prints `error: interrupted: nothing was verified` and exits `130` (`143` for SIGTERM).
- **R11** *(pending #617 choice 4; dropped under 4B)* `blastit completions bash|zsh|fish` prints a script that completes public commands, flags, `--color` values and preset names, and never an internal flag.
- **R12** *(pending #617 choice 3; dropped under 3B)* `-q` prints only refusals, warnings and the command's product. `-v` adds `debug` events. They override `BLASTIT_LOG_LEVEL` (`warn` and `debug`).
- **R13** Success is one line: `fmt` prints `rewrote ./Blastfile` or `./Blastfile is canonical`; a clean `check` prints its header ending in `, clean`; `dev` prints `ready in 0.4s · 1 mount, 0 views` after the banner.
- **R14** `--learn --dry-run` prints the proposed `Blastfile` snippet as a `Code` block on stdout and writes nothing. Learning never records `..` or dotfile scanner probes. This behaviour is unchanged; only its producer moves.
- **R15** *(superseded in part by ADR-0021, see §5.10)* An app exception under `blastit dev`, in `check` runs and in production logs is one `exception` event: level `error`, source the view, the request line, class and message, and the frames with file:line (source-mapped where the runtime maps them). It is never one `app.output` line per stack line. An identical trace that repeats prints as one line with its ordinal. Production logs the whole trace and never sends it to the client (§5.10).
- **R16** *(the animation clause pending #617 choice 5)* No output contains an emoji, an animation, a `\r` rewrite on a non-rewrite stream, a background colour, or a usage dump after an error. The goldens check this.

Internal, checked by the compiler, Cargo's graph and the renderer's golden lab:

- **R17** `blastit-term` is the only crate with an SGR sequence, a column width, a padding rule, or a writer to fd 1/2. Workspace clippy denies `print_stdout`, `print_stderr` and `dbg_macro`, and `clippy.toml` disallows the safe routes to fd 1/2 (§4.7). Each remaining route is either `unsafe` (and so justified in review) or an `#[expect(…, reason)]` exception listed in §4.7.
- **R18** Every text that enters a `blastit-term` value is escaped on construction: C0/C1 controls, DEL, and the bidi and direction marks (U+061C, U+200E, U+200F, U+202A–U+202E, U+2066–U+2069). It is trimmed at both ends, and runs of whitespace collapse to one space in every kind of text except a `Code` block, which is a whole multi-line snippet (Blastfile, diff). Hand padding or hand escapes fed through a value are therefore flattened or shown escaped, never effective.
- **R19** Presentation facts are read only by the composition root: `NO_COLOR`, `CLICOLOR_FORCE`, `TERM`, `LC_*`, `COLUMNS`, `BLASTIT_LOG_FORMAT`, `IsTerminal` and `TIOCGWINSZ`. The root also reads the CLI-level variables (`PORT`, `BLASTIT_PRESET`, the handoff variables) that today's `cli/parse/dev.rs:111`, `cli/preset.rs:49`, `cli/handoff.rs:198-241` and `logs/refuse.rs:83` read below it. Stage-0 configuration (`config/env.rs`) stays the stage-0 boot read it already is.
- **R20** Writing to stdout requires a `Human` token: `--json` mode never hands one out, and the `JsonSlot` is consumed by its single write.
- **R21** `main` collects `args_os()` (today `std::env::args()` at `crates/blastit/src/main.rs:15` panics on non-UTF-8), and the parser never panics on any argv. A seeded random-argv test supports this, alongside the table of known hostile shapes. The internal grammar keeps exit `1`. The hand-rolled parser and every help constant are deleted.
- **R22** Golden tests render every block type at 40, 80 and 120 columns, with colour on and off, in Unicode and in ASCII, through the `vt100` terminal emulator, and assert screen text and cell attributes. A fixed codepoint table (CJK, emoji, ZWJ sequences, combining marks) pins widths independently of `unicode-width`.

## 4. Architecture

### 4.1 The output pipeline

```mermaid
flowchart LR
    subgraph root["composition root (main → cli::main, once per process)"]
        env["args_os · NO_COLOR · CLICOLOR_FORCE · TERM<br/>LC_* · COLUMNS · BLASTIT_LOG_FORMAT<br/>isatty + TIOCGWINSZ on fd 1 and fd 2<br/>--color · -q · -v"] --> facts["Facts (plain data)"]
        facts --> caps["Caps per stream"]
        caps --> out["Out { stdout, stderr, product: Human | Json(JsonSlot) }"]
    end
    subgraph cmd["commands and stages (blastit, blastit-lsp)"]
        data["typed values<br/>Report · LearnPlan · BootSummary · Refusal<br/>Warning · Phase · HelpPage · Event · Trace"]
    end
    data -- "impl Render: fn doc() -> Doc" --> doc["Doc = [Block]<br/>Line · Table · Row · KeyValues · Refusal<br/>Warning · Phase · Help · Trace · Diff · Code"]
    data -- "impl Serialize" --> json["serde_json"]
    doc --> render["Renderer(Caps)<br/>width · wrap · shrink · glyphs · SGR"]
    render --> out
    json -- "JsonSlot::write(self, &T)" --> out
    out --> fd1["fd 1"]
    out --> fd2["fd 2"]
```

Each value has two encoders, `Serialize` for machines and `Render` for humans, over
the same struct. A field added for one is in front of the reviewer of the other. The
E2E test that renders the parsed `--json` document and compares it with the human
output covers the rest (R8).

### 4.2 Crate boundary

```mermaid
flowchart TB
    term["blastit-term (leaf)<br/>deps: unicode-width, serde, serde_json, rustix (unix)"]
    blastit["blastit"] --> term
    lsp["blastit-lsp (Linux, macOS, Windows)"] --> term
    blastit --> events["blastit-events<br/>(data + JSON only)"]
    others["blastit-http · blastit-scheduler · blastit-dbproxy<br/>blastit-view-* · blastit-sys · blastit-frame"] --> events
    clap["clap + clap_complete + strsim"] --> blastit
    clap --> lsp
```

- `blastit-term` depends on no workspace crate and knows no Blastit noun: no view, no grant, no event.
- `blastit-events` keeps the event model and the JSON codec. Its `pretty.rs`, which only `blastit` calls, moves to `blastit/src/logs/rows.rs` as `Event → Row`, so that `blastit-http` and `blastit-scheduler`, which depend on `blastit-events`, never reach `blastit-term`. `escape_inline` is deleted; `Text` is the one escaper.
- The **only** dependents of `blastit-term` are `blastit` and `blastit-lsp`. `make rs-lint` asserts this with `cargo tree --workspace -e normal -i blastit-term --prefix none --depth 1`, which must list exactly those two plus the root, using the line-count recipe of ADR-0019.
- `blastit-dbproxy`'s role refusals go to its stderr pipe, which init collects and renders. `Reexec` gives the `--role=dbproxy` image no `Caps`: it was started with an empty environment, its output is a pipe, so it is plain by construction.
- `blastit-term` is portable, because `blastit-lsp` ships for macOS and Windows: `Sink` uses `rustix` on Unix and `std::io` handles elsewhere, in one `cfg`'d module. A Windows process never forks.
- `clap` is already in `Cargo.lock` (4.6.7, through `pregresql` in `blastit-dbproxy`, with `derive` and `env`). See ADR-0020 for the feature consequences.

### 4.3 `blastit-term` modules (each under 500 LOC)

| Module | Public types | Role |
|---|---|---|
| `caps.rs` | `Facts { tty, no_color, clicolor_force, term, utf8_locale, columns, winsize, choice }`, `ColorChoice`, `Caps { colour, glyphs, width, rewrite }`, `Glyphs { Unicode, Ascii }` | A pure decision, with the R4 table in rule order. `width` is `Some(COLUMNS, else TIOCGWINSZ when non-zero, clamped to 20..=500)` on a TTY and `None` otherwise. `rewrite` is true only on a TTY whose `TERM` is not `dumb`. |
| `text.rs` | `Text` (escaped, trimmed, collapsed), `Span { text, role }`, `Line(Vec<Span>)`, `Role { Error, Warning, Info, Success, Dim, Link, Command, Path, Value, Heading }` | The injection boundary (R18) |
| `measure.rs` | `width`, `truncate_end`, `truncate_middle`, `wrap(hanging_indent)` | Display width (`unicode-width`), grapheme-safe cuts, `…` or `...` |
| `table.rs` | `Table`, `Column { header, align, shrink }`, `Align`, `Shrink { Never, End, Middle }` | Collected tables: banner, check sections, help options, command list |
| `row.rs` | `RowSpec { columns: &'static [usize] }`, `Row { cells, rest: Line, continuation: Vec<Line> }` | Streamed rows (the event log). Fixed widths. A wider cell pushes its own line out and keeps one space. Continuation lines indent under the `rest` column. Never shortened or wrapped (R7). |
| `blocks.rs` | `Refusal`, `Warning` (`{ what, why, fix }`), `Fix { Command, Edit }`, `Phase`, `KeyValues`, `Diff`, `Code`, `Link` | §5 |
| `trace.rs` | `Trace { class, message, frames, cause: Option<Box<Trace>>, repeat: Option<RepeatOf> }`, `Frame { function, file: ShownPath, line, column, origin }`, `Origin { App, Library, Runtime }` | The exception display model (§5.10) |
| `help.rs` | `HelpPage { name, purpose, about, usage, commands, options, examples, exit_codes, see_also }` | One template (§5.2) |
| `doc.rs` | `Doc(Vec<Block>)`, `Block`, `trait Render { fn doc(&self) -> Doc }` | The one shape commands hand over. `Render` has a dozen implementors (`Report`, `LearnPlan`, `BootSummary`, `Refusal`, `HelpPage`, …), so it is not a single-impl seam. |
| `sgr.rs` | private | The only place that holds escape codes (§5.4) |
| `out.rs` | `Sink { Stdout, Stderr, Buffer(Vec<u8>) }`, `Out`, `Human` (zero-sized, built only by `Out::new`), `JsonSlot` | `Out::stdout(&self, &Human, &impl Render)`, `Out::stderr(&self, &impl Render)`, `JsonSlot::write(self, &impl Serialize)`. Writes keep today's `EINTR` and partial-write loop (`logs/lines.rs:34-48`). The one `unsafe` fd borrow of today's `lines.rs:37` moves here, under `#![deny(unsafe_code)]` with one `#[expect(unsafe_code)]`. |
| `units.rs` | `Count`, `Elapsed`, `ShownPath { path, cwd }` | The one plural rule (it replaces the duplicated `plural`, `learn_line` and `summary_line`), `12.3ms` / `1.2s` / `3m12s`, and relative paths |

**Budgets.** `Caps` is `Copy`. A `Doc` holds only what it shows: a few KiB for a check
report, a few hundred bytes for a refusal. A `Row` or `Trace` is built per event and
capped by `MAX_EVENT_BYTES` (2048) in JSON. The crate allocates nothing at rest and
starts no thread.

### 4.4 Parsing: clap derive, two parser types

- **Public grammar.** `cli/args.rs`: `#[derive(Parser)] struct Cli { #[command(flatten)] global: Global, #[command(subcommand)] command: Option<Public>, preset: Option<Preset> }`, where `enum Public { Dev(DevArgs), Check(CheckArgs), Fmt(FmtArgs), Lsp, Completions { shell }, Help { command } }`. Its `about`/`help` strings are the single source for `HelpPage` and the completions.
- **Internal grammar.** `cli/reexec.rs`: `#[derive(Parser)] struct Reexec`, with `--stage`, `--role`, the `--*-fd` family, `--dev-*`, `--py-*-fd` and `--seccomp`. `cli::main` keeps **today's selection rule**: any argument whose key is `--stage` or `--role` selects `Reexec` (`cli/parse.rs:139-146`). Its errors exit `1`. Today's cross-argument rules (`--dev-*` only with `--stage=1`, paired descriptors) become `requires`/`conflicts_with` plus one `validate()`.
  - `Cli` has no field for any internal flag. A `hide = true` flag would not be enough: clap's did-you-mean candidates and `clap_complete`'s bash/zsh/fish output both include hidden arguments and subcommands (`docs/research/cli-libraries.md` §3). The split is a security boundary.
  - `dev`'s hidden `--random-source` test hook (`cli/parse/dev.rs:30`) leaves the public grammar. `DevOptions.random_source` is already a constructor value, so `e2e_dev.rs:280-310`'s refusal case moves to a crate-level boot test that passes a real unopenable node by constructor.
- **Handoff.** The handoff to a project-pinned binary still decides on the raw first word, before parsing, so the pinned version judges its own flags. `cli/handoff.rs` is unchanged, apart from where its variables are read (R19).
- **Errors.** `Cli::try_parse_from(args_os)` never prints. `cli/refuse.rs` maps `clap::Error::kind()` and its context (`InvalidArg`, `InvalidSubcommand`, `SuggestedArg`, `SuggestedSubcommand`, `InvalidValue`, `ValidValue`) to a `Refusal`.
  - The suggestion comes from clap's context when present. Otherwise `cli/refuse.rs` runs `strsim::jaro_winkler` itself over the failing command's metadata (`get_arguments`, `get_subcommands`), so `strsim` becomes a direct dependency, already in the graph through clap. The `fix:` is then the original argv with the token replaced.
  - A **hint table** in the same module keeps today's cross-command sentences: `--port`/`-p` on production (`cli/parse.rs:115-122`), `--manifest` and `--preset` on `dev`/`check`/`fmt` (`cli/parse/dev.rs:37-50`).
  - clap's own error text and exit codes are never used.
- **Help.** `disable_help_flag(true)`, `disable_help_subcommand(true)` and `disable_version_flag(true)` are set explicitly, because `pregresql` already turns clap's `help`/`usage`/`color` features on by unification, and we do not want clap to answer anything. `-h`/`-V` are plain `bool`s in `Global`. `cli/help.rs` builds a `HelpPage` from `clap::Command` metadata (`get_about`, `get_arguments`, `get_value_names`, `is_hide_set`; ungated in 4.6.7) plus a `CommandDoc { examples, exit_codes, see_also }` constant next to each `*Args` struct. A page fits 40 lines at 80 columns and is never paged.
- **Completions** (only under #617 choice 4A). `clap_complete` generates them from `Cli::command()`. `Reexec` is a different type, so it is not in the tree.
- **Values.** `--preset` values, and `--color` values if #617 choice 2 keeps the flag, are clap `PossibleValue`s from the preset registry and `ColorChoice`. The refusal lists them and the completion offers them.
- **`blastit-lsp`** parses its own argv (`--version`, `--help`, nothing else; `main.rs:14` already uses `args_os`) with a one-struct clap `LspCli`. It renders through `blastit-term`. Its exit codes are in §5.7.

### 4.5 Composition root and IoC

`main` collects `args_os()`. `cli::main(host, argv: Vec<OsString>)` reads the facts
of R19 once, parses, builds `Facts` per stream (the `--color` flag included), and
constructs `Out`. `Out` replaces today's `Colour` value and is passed by `&` to
every command and stage constructor.

- **Verbosity** (only under #617 choice 3A). `-q`/`-v` become a `LogLevel` override that the root passes into `Config::from_env(env, overrides)`. They are not written back into the environment.
- **Stage 1.** It is `execve`d without `BLASTIT_*`, so it receives its two `Caps` through the configuration document, the way `probe_timeout_ms` crosses (LESSONS).
- **Forked roles** inherit the fds and the `Caps`.
- **The `Emitter`** keeps the event policy (format, level filter, single writer). It writes through `Out`, and its pretty path is `Event → Row → Renderer`.

There is no global, no `OnceLock`, and no presentation read below the root.

### 4.6 Stream and product contract

| Output | Stream | Human | `--json` |
|---|---|---|---|
| `--help`, `help`, `--version`, `completions` | stdout | `HelpPage`, one line, script | — |
| `check` report, learn proposal, `--dry-run` snippet | stdout | `Doc` | the same value through `JsonSlot` |
| `fmt --check` diff, `fmt` success line | stdout | `Diff`, one line | — |
| `blastit` / `dev` event stream, exceptions included | stdout | `Row` (pretty) | one JSON event per line (`BLASTIT_LOG_FORMAT=json`) |
| banner, ready line, phase lines, warnings, refusals, the stop summary, the test runner's output under `check` | stderr | blocks | under `--json`: still stderr, never colour-forced |

`Product` is decided at the root. In `--json` mode no `Human` token exists, so
the code holding the product cannot write human text to stdout (R20).

### 4.7 Enforcement (R17), with no source scan

1. **Compiler.**
   - In `[workspace.lints.clippy]`: `print_stdout = "deny"`, `print_stderr = "deny"`, `dbg_macro = "deny"`.
   - In `clippy.toml`: `allow-print-in-tests = true`, which covers `#[cfg(test)]` modules such as `stage0/gates/node.rs:594`, `blastit-py-sapi/src/loader.rs:814` and `blastit-view-php/src/discovery/object.rs:371`.
   - Also in `clippy.toml`, `disallowed-methods`: `std::io::stdout`, `std::io::stderr`, `rustix::stdio::stdout`, `rustix::stdio::stderr`.
   - Clippy resolves paths and `use … as` aliases (ADR-0019). Each slice turns the lints on for the crates it finished, and S4 makes them workspace-wide.
2. **Documented exceptions** (`#[expect(…, reason)]`, which fail `-D warnings` the day the call goes):
   - `blastit-term`'s `out.rs`;
   - `blastit-lsp`'s protocol stdout (`lib.rs:226,241,242`), which is the LSP stream and not a terminal;
   - `blastit-view-php`'s worker pipe writes (`worker/chan.rs:409-410`), which are app output to init's pipes;
   - `blastit-sys::child_exit`'s raw `write(2)` after `fork` (`child.rs:447`);
   - the `php-sapi-probe` bin;
   - every `build.rs` (31 `println!`s of the `cargo:` protocol in `blastit`, `blastit-php-sapi`, `blastit-py-sapi`, `blastit-py-shim` and `blastit-view-php`), with one crate-level `#![expect(clippy::print_stdout, reason = "cargo build-script protocol")]` each.
3. **What clippy cannot see, and why it is acceptable.** `libc::write(1, …)`, `BorrowedFd::borrow_raw(1)`, `File::from_raw_fd(1)` all need `unsafe`, which already needs a `SAFETY:` comment and review. `visibility/wire.rs:160`'s `libc::write` targets a pipe and stays. Opening `/dev/stdout` is safe code; no site does it, and it is the one accepted residual route. The panic hook is installed by the root. It formats the payload through `Text` (escaped), because a panic message can echo argv.
4. **Types.** Only `blastit-term` holds a `Sink`. Every constructor escapes, trims and collapses whitespace (R18), so a hand-made `"\x1b[31m"` shows as `\u{1b}[31m` and `format!("{x:<12}")` collapses to one space, both visibly. What the type cannot stop: padding typed inside a `Code` block. A `Code` block is reserved for whole snippets that are copied from a file, and review guards that.
5. **Graph.** The `cargo tree -i blastit-term` assertion of §4.2.

## 5. UX patterns (the rulebook)

### 5.1 Streams, modes and verbosity

See §4.6 for the stream contract. `-q` hides the banner, the phase lines and
`info` events. `-v` shows `debug`.

Blastit never prompts, never reads the terminal and never blocks on stdin; `lsp`
is the exception, because its stdin is the protocol. Commands that write do so only
through explicit flags (`--learn`, `fmt`), and each has a preview (`--dry-run`,
`--check`).

### 5.2 Help template

Every help page has the same sections, in this order:

1. `name: purpose`, one line of at most 72 columns.
2. A 1–3 line description.
3. `Usage:`
4. `Commands:` (top level only).
5. `Options:`, a two-column `Table` that gives each meaning in words, with the default inside the meaning.
6. `Examples:`, two of them, each with a one-line comment.
7. `Exit codes:`
8. `See also:`

The wording is runtime-neutral: a runtime-specific runner is named only inside the
option it concerns. Help wraps at `min(width, 80)`, and at 80 on a non-TTY. There
is no pager.

### 5.3 Display

- **Event rows.** `HH:MM:SS.mmm` (UTC, the same as the JSON `ts`), `LEVEL` (5), `source or event` (23), then the detail. The detail is a list of typed fields joined by the renderer's separator. Statuses are coloured by class: 2xx success, 3xx info, 4xx warning, 5xx error.
- **Tables.** Aligned by display width. They shrink per §4.3, and use `Shrink::Never` for URLs, commands and statuses.
- **Glyphs.** Unicode uses `·`, `→` and `…`. ASCII (`TERM=dumb`, or a locale that does not name UTF-8) uses `-`, `->` and `...`. The choice is made per stream.
- **Links.** The full `http://host:port` (`http://[::1]:port` for IPv6), never cut or wrapped, in the `Link` role. No OSC 8.
- **Paths.** Relative to the working directory when they are inside it (`./handler.mjs`), absolute otherwise. Never `~`, and never shortened inside a `fix:`.
- **Numbers.** `Count` gives `1 request` and `2 requests`. `Elapsed` gives `12.3ms`, `1.2s` and `3m12s`.

### 5.4 Palette (16-colour SGR only; the role colours are pending #617 choice 6)

| Role | Rendering | Used for |
|---|---|---|
| Error | bold red | `error:` head, `ERROR`, 5xx, the exception class |
| Warning | bold yellow | `warning:` head, `WARN`, 4xx |
| Info | default colour | `INFO`, 3xx, app frames |
| Success | green | `clean`, 2xx, the ready line |
| Dim | faint | timestamps, `why:`, library and runtime frames, `same as …` |
| Link | cyan, underlined | URLs |
| Command | cyan | `fix:` commands, examples |
| Path, Value | bold | file names, view and trait names, counts |
| Heading | bold | help section titles |

There are no background colours. There is no black or white foreground either,
because each is invisible on one of the two themes; Blastit uses the terminal's
default colour instead. No blink and no italic.

Colour is never used in JSON, in completions, in `--version`, in any file Blastit
writes, or on a stream that is not colour-capable (R4).

### 5.5 Refusals, warnings and levels (the layout is pending #617 choice 1)

There are two heads:
- `error:` means the command stopped.
- `warning:` means it carries on, but production would refuse this, or the developer should act.

Each problem is one line saying what happened, then an optional `  why:` and an
optional `  fix:` line; the renderer aligns the labels. In a JSON log stream, the
same `Refusal` value is an event with `what`, `why` and `fix` members.

Event levels:
- `error`: an operation failed, including an exception.
- `warn`: act on this.
- `info`: a fact.
- `debug`: detail.

`app.output` is always `info` (R9).

### 5.6 Waiting (pending #617 choice 5)

- Before every wait that can last more than about 1 s, a `Phase` line goes to stderr (`  starting  node view`).
- On a rewrite-capable TTY, the renderer rewrites that line in place when the phase ends (`  started   node view in 1.4s`), but only if nothing else was printed since. The renderer owns every write, so it knows.
- Otherwise nothing more is printed; the event stream says the rest.
- Recommended (#617 choice 5A): no animated spinner, because it garbles logs saved to a file. If the owner picks 5B, a rewrite-capable TTY gets a spinner whose frames the wait's existing poll loop redraws, one per poll timeout of at most 100 ms. No thread is involved, so §6.3 holds. Every other stream keeps the plain line.

### 5.7 Exit codes

| Code | `blastit` (production) | `dev` | `check` / `test` | `fmt` | `lsp`, `blastit-lsp` |
|---|---|---|---|---|---|
| 0 | stopped cleanly (first SIGTERM/Ctrl-C) | stopped cleanly (first Ctrl-C/SIGTERM) | clean | canonical or rewritten | after `shutdown`; `--version`, `--help` |
| 1 | refused to start (fail-closed), crashed | could not start (port taken) | findings | `--check`: not canonical | the client vanished |
| 2 | usage | usage (was `1`) | could not start: usage, a bad Blastfile, or a gate refusal | usage, or an unreadable or unparsable file | usage |
| 3 | — | — | the tests failed | — | — |
| 130 / 143 | second Ctrl-C | second Ctrl-C | Ctrl-C / SIGTERM | Ctrl-C / SIGTERM | — |

### 5.8 What Blastit refuses to do

- Emojis, animations or spinners.
- `\r` on a stream that cannot rewrite.
- Background colours, or colour as the only signal.
- A pager, or a prompt.
- A usage dump after an error.
- Refusals longer than 3 lines. (A `Table` of findings is a report, not a refusal.)
- Cut URLs or commands.
- Timestamps in refusals.
- Escape codes in files or JSON.
- A stack trace spread over one log line per frame.

### 5.9 Success

Success is one line, never a paragraph (R13): `ready in 0.4s · 1 mount, 0 views`,
`blastit check: 5 requests, 3 statements, 5/5 views, 2 proxies, clean`,
`rewrote ./Blastfile`. Nothing is printed for success that a script must parse;
that is what `--json` and the exit code are for.

### 5.10 Exceptions in the app (display model for #614)

!!! note "Superseded in part by ADR-0021"
    `docs/design/dev-errors.md` §4.4 replaces this section's event name (`error`, `kind: exception`), repeat wording (`(N×)`), frame order (app frames first), size rule (lossless `error.part`), provenance (`component` is the emitting process, the view's text under `app`) and `request`-row folding. R15, the §1.2 exception example and the S3 row's "exception event" follow it.

An exception is **one `exception` event**, carrying a `Trace` value and the request
it belongs to. It is never one `app.output` line per stack line.

- **Capture contract (for #614).** The view's runtime reports a structured record on the view's existing event path: class, message, frames (`function`, `file`, `line`, `column`, `origin`) and an optional `cause`. Frames are source-mapped where the runtime maps them, such as Vite SSR's `ssrFixStacktrace`. Re-parsing stderr text into a trace is rejected: it is fragile, and any app line could pose as a trace. Text the runtime prints anyway stays `app.output`.
- **Human form.** The head is a `Row` (`ERROR exception  GET / → site  Class: message`), followed by continuation lines indented under the detail column, one per frame: `at function  file:line:col`.
  - `App` frames are shown normally, with the file in the `Path` role.
  - `Library` frames (`node_modules`, `site-packages`, `vendor`) and `Runtime` frames (`node:internal`, the interpreter) are dimmed. On a TTY, 3 or more consecutive ones fold into `… 9 library frames (node_modules)`; non-TTY output and JSON keep them all.
  - A `cause` prints as `caused by: Class: message` with its own frames.
  - The `request` row with its 500 follows, as it does today.
- **Repeats.** The fingerprint is the class plus the app frames' `file:line`. A trace with the same fingerprint within the same reload generation prints as its head line only, with `· same as HH:MM:SS.mmm (Nth time)`. JSON always carries the full event plus `"repeat": N`, so both forms hold the same facts (R8).
- **JSON shape.** `{"event":"exception","level":"error","component":"view","route":…,"request_id":…,"class":…,"message":…,"frames":[{"function":…,"file":…,"line":…,"column":…,"origin":"app"}],"cause":null,"repeat":1,"frames_omitted":0}`. It is kept under `MAX_EVENT_BYTES` by dropping middle library frames first, then middle app frames, then cutting the message under the existing `truncated` rule. `frames_omitted` counts what was dropped.
- **Production.** The full trace is in the log (JSON). The client gets the runtime's plain 500 with no trace. What the browser shows in `dev` is the owner's question, which #614 asks after reproduction.
- **Secrets.** Views hold no real credentials (stage-0 swap), so a trace cannot carry them. Frames carry no local variables. The message is escaped like any text (R18).

## 6. Security analysis

### 6.1 Terminal escape injection (CWE-150)

Request paths, SQL statements, app output, exception messages, Blastfile text, file
names and argv are all attacker- or developer-controlled, and they are rendered on
an operator's terminal, sometimes by a root process. This is the class of kubectl's
CVE-2021-25743 (unfiltered escape sequences in output) and Trojan Source's
CVE-2021-42574 (bidi overrides), and it includes OSC 52 clipboard writes and OSC 8
link spoofing.

The defence is one boundary: `Text`'s constructor (R18). Nothing reaches a fd
without passing through it. The goldens feed `\x1b[2J`, `\x1b]52;c;…\x07`,
`\x1b]8;;evil\x07`, `\r`, U+202E, U+200F, zero-width joiners, combining marks and
double-width CJK, and assert that the cursor did not move and the alignment held
(§7).

### 6.2 Hostile argv at stage 0

Stage 0 may run as root, so argv comes from whoever starts it.

- **Today's root panics.** `crates/blastit/src/main.rs:15` collects `std::env::args()`, which panics on a non-UTF-8 argument; S1 switches it to `args_os()` (R21). `try_parse_from` over `OsString` turns invalid UTF-8 into a refusal (exit 2). It handles empty strings and long arguments (bounded by `ARG_MAX`) with no known panic.
- **clap's panics.** Its `debug_assert`s on the command definition fire in a `Cli::command().debug_assert()` test. The internal `expect`/`unreachable!` sites in `parser.rs` guard invariants that the research note found unreachable from argv. The seeded random-argv test (§7) is there to catch a counter-example.
- **`unsafe`.** `clap_builder` is `#![forbid(unsafe_code)]`. `clap_lex` has four documented `unsafe` sites, which split `OsStr` bytes at ASCII boundaries (ADR-0020 records the accepted risk and its re-check trigger).
- **Suggestions.** `strsim` costs O(|argument|·|candidate|), with no quadratic blow-up.
- **Internal grammar.** It is a separate type (§4.4).
- **Environment.** No clap `env` attribute is used, so every environment read stays at the root.
- **Widths.** `COLUMNS` is clamped to `20..=500`, and a `TIOCGWINSZ` of 0 means "no width".

### 6.3 Fork safety

`std::io::Stdout` holds a reentrant mutex. A process that `fork`s while another
thread holds that mutex gives the child a lock that nobody will release. Stage 0
and init fork roles and views.

`Sink` writes with `rustix::io::write` on fd 1 or fd 2 and takes no lock, the same
property today's `logs/lines.rs` has, made true of every write. That makes the
`println!` ban a correctness rule, not a style rule, and it is also why there is
no spinner thread.

### 6.4 Secrets

The renderer prints only what it is given:
- No type that carries a secret value has a `Render` impl.
- `BootSummary` holds the environment-variable *names* the boot event already carries.
- A `Refusal` built from an `io::Error` names the path, never the file's contents.

## 7. Lab-first validation

- **Renderer goldens** (`crates/blastit-term/tests/golden_*.rs`, under the proposed §7 "terminal rendering" entry):
  - Every block type is rendered at 40, 80 and 120 columns, with colour on and off, in Unicode and in ASCII.
  - The bytes go through `vt100::Parser` at that width, and the tests assert the screen text, the per-cell fg colour, bold and faint, and the cursor position.
  - The adversarial inputs are those listed in §6.1, plus `"a      b"` (it collapses) and a hand-made SGR (it renders escaped).
  - A fixed codepoint table pins the widths independently of `unicode-width`.
  - The colour decision of R4 is a table over the same pure function.
  - No mock: the emulator is the terminal.
- **Parsing** (under the proposed §7 "command-line parsing" entry):
  - `Cli::command().debug_assert()` and `Reexec::command().debug_assert()`.
  - A table of hostile argv: non-UTF-8, `--=`, `-`, 100 KiB arguments, and every internal flag fed to `Cli`, each of which must be a refusal and never a suggestion.
  - A seeded random-argv test (xorshift over a token alphabet, 10 000 cases, no new dependency) asserting no panic and an exit of `1` or `2`.
- **Real-binary E2E** (`crates/blastit/tests/e2e_cli_ux.rs` plus the existing `e2e_cli.rs`, `e2e_dev.rs`, `e2e_check_fmt.rs`, `e2e_prod_refusals.rs`):
  - R1: one pinned help page per command at `COLUMNS=80`.
  - R2: `chek`, `dev --prot 3`, `--port 8080` and `--preset nope` each produce exit 2, the exact 2–3 lines, and an empty stdout.
  - R6, R8: `check --json` on a fixture produces exactly one stdout document, and the human report equals the rendering of the same parsed value.
  - R4: the precedence table, run over environment and flag combinations, with and without a pty.
  - R11: bash sources `<(blastit completions bash)`, completing `blastit ch` yields `check`, and `blastit dev --` offers no `--stage`.
  - R9: the Node fixture's stderr holds the exact advisory line, with no `pytest`, and the app's stderr shows as `app.output` at `info`.
  - R10: SIGINT then SIGTERM on `dev` gives the summary and exit 0, then exit 130; SIGINT on `check` gives exit 130.
  - A pty (`script -qec`, already used by the harness) is used only where the TTY decision is the point.
- **Exceptions.** The per-runtime real-binary tests belong to #614. This design adds the `Trace` goldens (folding, `same as`, `cause`, the 2048-byte cap).
- **Mutation.** `cargo mutants -p blastit-term` on `caps.rs`, `text.rs` and `measure.rs`.

## 8. Vertical slices and migration

The order is parsing, then help, then logs and boot, then reports. There is one
Cargo writer at a time (`Cargo.lock`). Each slice deletes what it replaces, and
turns the lints on for the code it finished. S1 lands as two commits, (a) the crate
with its goldens and no behaviour change, then (b) the parser; the planner may split
there.

| # | Slice | Paths | Closes |
|---|---|---|---|
| **S1** | **Parsing and refusals.** `blastit-term` (`caps`, `text`, `measure`, `blocks`, `sgr`, `out`, `units`) with its goldens and the `vt100` dev-dependency. clap, plus `strsim` as a direct dependency. `main` moves to `args_os`. `Cli` and `Reexec` replace `cli/parse.rs`, `cli/parse/*` and the argv half of `cli/preset.rs`, together with the hint table. `term.rs` becomes the `Facts` builder, with the R19 reads moved to the root. Every CLI refusal becomes a `Refusal`, with exit 2 for `dev` too. It is rendered in the layout of #617 choice 1, with the role table of choice 6. Both are render-only; the types are the same under every option. The `--random-source` test moves. S1 adds no flag that depends on #617. Measure the release-binary delta and record it in ADR-0020. | `crates/blastit-term/**`, `Cargo.toml`, `Cargo.lock`, `clippy.toml`, `crates/blastit/Cargo.toml`, `crates/blastit/src/{main.rs,cli.rs,cli/**,term.rs,logs/refuse.rs,config/env.rs}`, `crates/blastit/tests/{e2e_cli.rs,e2e_dev.rs,e2e_prod_refusals.rs,e2e_cli_ux.rs}`, `docs/reference/cli.md`, `docs/decisions/ADR-0020-*.md` | part of #609 |
| **S2** | **Help pages, and the flags that depend on #617.** `help.rs` and `table.rs` in the crate. `HelpPage` is built from clap metadata and `CommandDoc`. `USAGE`, `*_USAGE` and the text of `preset_help` are deleted. Only as #617 answers: `--color` and its precedence rows (choice 2A, or `--colour` under 2B; none under 2C), `-q`/`-v` with the §4.5 override (choice 3A), and `blastit completions` with `clap_complete` (choice 4A). `blastit-lsp`'s `LspCli` and its help page. `docs/design/dx-cli-conventions.md` is published as `docs/reference/cli-conventions.md`, with the Draft admonition removed and the links rebased, and `cli.md` is split under 130 lines (#599). | `crates/blastit-term/src/{help,table}.rs`, `crates/blastit/src/{cli/**,config/preset.rs}`, `crates/blastit-lsp/src/**`, `crates/blastit-lsp/Cargo.toml`, `Cargo.lock`, `crates/blastit/tests/e2e_cli*.rs`, `docs/reference/**`, `docs/design/dx-cli-conventions.md`, `zensical.toml` | #609 |
| **S3** | **Logs, boot, signals and exceptions.** `row.rs` and `trace.rs`. `blastit-events/src/pretty.rs` moves to `blastit/src/logs/rows.rs` as `Event → Row`, and `escape_inline` and `logs/pretty.rs`'s fallback layout are deleted (one set of widths, one palette). `BootSummary` produces the banner (stderr), the ready line and the `ready` fields. `Phase` replaces `phase_line`. `logs/refuse.rs`, `stage0/dev/abort.rs`, `stage1/load_probe.rs` and `supervise/reexec.rs` produce `Refusal`s, and the ~140 `fail(emitter, "…")` sentences are split into what, why and fix. The stop summary and the second-signal exit. `app.output` becomes `info`, and Blastit's own lines carry their own source (#608 items 2–3). The `exception` event and its `Trace` rendering (the capture is #614's). | `crates/blastit-term/src/{row,trace}.rs`, `crates/blastit-events/**`, `crates/blastit/src/{logs/**,stage0/**,stage1/**,supervise/**,dev_learn/banner.rs}`, `crates/blastit-view-node/**` (bootstrap lines), the tests that pin these lines, `docs/reference/log-events.md`, `ARCHITECTURE.md` §8.1, `CHANGELOG.md` | #608 (2, 3) |
| **S4** | **Reports and the workspace ban.** `Report`, `LearnPlan` and the `fmt` diff implement `Render`, and `check/report.rs` uses `Product`/`JsonSlot`. Deleted: `check/human.rs`'s string building, `learn_line`/`summary_line`, `unified.rs`'s hand-made diff, and the `eprintln!`s in `handoff`, `lsp` and `dbproxy`. `check`'s Node sentence (#608 item 1). The workspace-wide lints, the `#[expect]` exceptions (build scripts included), and the `cargo tree` assertion in `rs-lint`. | `crates/blastit/src/{check/**,dev_learn/**,unified.rs,cli/{run,handoff}.rs}`, `crates/blastit-lsp/src/**`, `crates/blastit-dbproxy/src/{role,server}.rs`, every `crates/*/build.rs`, `crates/blastit-view-php/src/worker/chan.rs`, `crates/blastit-sys/src/child.rs`, `crates/blastit-php-sapi/src/probe/main.rs`, `Cargo.toml`, `clippy.toml`, `Makefile`, `crates/blastit/tests/e2e_check_fmt.rs`, `docs/reference/cli.md`, `docs/ci.md` | #608 (1) |

Each slice is accepted with `make fast-check`, and S4 ends with the epic's
`make check`. No `crates/*/tests/critical_*.rs` or `python/tests/critical/` file
pins help or refusal text today (checked with grep on `55cb1baa`); a slice that
touches one lists it in its Paths. The first code task is blocked on the human
validation of the `TESTING_PLAN.md` update (§9) and of the owner's answers.

### 8.1 Migration table: every hand-formatting site today

On `develop` `55cb1baa`, `crates/*/src` holds 71 `print!`-family sites outside
`#[cfg(test)]` and build scripts. Of those, 14 are in `cli.rs` and 11 in
`check/report.rs`. On top of that come 31 build-script `println!`s and 6
`std::io::stdout/stderr` users.

| Site today | What it does | Fix | Slice |
|---|---|---|---|
| `main.rs:15` | `std::env::args()` panics on non-UTF-8 | `args_os` | S1 |
| `cli/parse.rs`, `cli/parse/{check,dev}.rs`, `cli/preset.rs` (argv half) | Hand parser, refusal strings, `dev` usage exit 1, hidden `--random-source` | `Cli`/`Reexec`, `Refusal`, hint table, exit 2 | S1 |
| `cli/help.rs:53-65,177-187` | Hand-made bold/cyan/red ANSI; usage dump after an error | `Refusal` without usage; `sgr` | S1 |
| `cli.rs` (14 sites, `:205-301` help, version and refusals, `:370-459` internal-grammar refusals) | Prints | `Out` | S1 |
| `term.rs:18-27`, `logs/emit.rs:287-298` (`Colour::new`), `logs/refuse.rs:83` (`BLASTIT_LOG_FORMAT`) | Colour decision without `CLICOLOR_FORCE`, width or locale | `Facts` → `Caps` at the root | S1 |
| `cli/help.rs:74,103,118,136,157`, `config/preset.rs:147-153`, `blastit-lsp/src/lib.rs:120,268,272` | Help constants aligned at column 45, preset lines 112 columns wide | `HelpPage` + `CommandDoc` | S2 |
| `blastit-events/src/pretty.rs:8-63,76-175,223-306,400-418` | `NAME_COLUMN`, `{:<5}`, literal two-space separators, palette #1, `escape_inline` | `logs/rows.rs` → `Row`; `Text` | S3 |
| `logs/pretty.rs:33-99` | Fallback dump, `{:<6}`/`{:<12}`, palette #2 | `Row` with `key=value` fields | S3 |
| `dev_learn/banner.rs:22-124`, `stage0/dev.rs:330` | Banner on stdout, hand-made `{:<width$}` table | `BootSummary` → `Doc` on stderr | S3 |
| `logs/refuse.rs:21-103` (`fail`, `fail_sentence`, `refuse_text`, `phase_line`) | Two refusal shapes, `{label:<10}` | `Refusal`, `Phase` | S3 |
| `stage0/dev/abort.rs:17-34`, `stage0/dev.rs:93`, `stage1/load_probe.rs:31-65`, `supervise/reexec.rs:113` | `eprintln!`/`write_line` refusals with hand-made `blastit …:` heads | `Refusal` | S3 |
| ~140 `fail(emitter, …)` call sites (stage0 ≈ 56, stage1 ≈ 32, supervise ≈ 28) | Sentences with an embedded `Fix:` | `fail(emitter, Refusal)` | S3 |
| Node bootstrap lines logged as `app.output` (`blastit-view-node`) | Wrong source and level | Own source, level by meaning | S3 |
| Exceptions (#614): one `app.output` line, or none, per stack line | No grouping, no frames | `exception` event + `Trace` (display here; capture in #614) | S3 + #614 |
| `check/report.rs:61-170` (11), `check/human.rs:17-310`, `check/mod.rs:192,228,283,415`, `check/session.rs:189-190`, `check/static_roots.rs:62`, `check/learn.rs:67-81` | Report strings, literal indents, a separate `json!` for learn, raw `stderr()` handles | `Render` + `Serialize` on `Report`/`LearnPlan`, `JsonSlot`, `Out` | S4 |
| `dev_learn/learn.rs:170-216`, `dev_learn/names.rs:12-30` | Learn summary that duplicates `learn_line` | `LearnPlan` `Render`, one `Count` | S4 |
| `cli/run.rs:55-118`, `unified.rs:28-105` | `fmt` messages and a hand-built diff | `Diff` block, `Refusal`, success line | S4 |
| `cli/handoff.rs:150,173,206`, `blastit-lsp/src/lib.rs:224,469-492` | Skip warnings, LSP stderr sentences | `Warning`, `Refusal` | S4 |
| `blastit-dbproxy/src/{role.rs:53,78,server.rs:597}` | `blastit: dbproxy:` on its stderr pipe | One line on its pipe, rendered by init; `#[expect]` | S4 |
| `blastit-view-php/src/worker/chan.rs:409-410`, `blastit-sys/src/child.rs:447`, `blastit-sys/src/fanotify.rs` (2), probe bin, 31 build-script `println!`s | App pipes, post-fork last words, a test bin, cargo protocol | `#[expect]` with reason (§4.7) | S4 |

## 9. Proposed `TESTING_PLAN.md` update (human gate, not applied by this PR)

A new **§8 "Command line"**, appended so that §7's number, which AGENTS.md cites,
does not change:

- **Help that teaches:** `blastit --help` lists each command with one line saying what it does. Each command's help starts with its purpose, then gives usage, options with their meaning, two examples and the exit codes. It is readable in an 80-column terminal, shows no internal option, and names no runtime where none applies.
- **Typos answered with the fix:** A mistyped command, flag or preset stops with exit 2 and a short message naming what was wrong and the corrected command to run, without a wall of usage; a production setting typed as a flag is pointed at the setting.
- **Every problem says what, why and how to fix it:** Refusals and warnings name files relative to the project and end with a command or an edit the developer can copy.
- **Colour only where it helps** *(the `--color` wording depends on #617 choice 2)*: Output is coloured on a terminal. It is plain when piped or redirected, with `NO_COLOR`, on a dumb terminal, or with `--color never`. `--color always` or `CLICOLOR_FORCE` forces colour. Nothing is said by colour alone.
- **Machine output stays clean:** With `--json`, standard output holds exactly one document, and everything else goes to standard error.
- **Readable at any width:** Tables fit narrow terminals by shortening long cells, never addresses or commands. Log lines stay whole for searching.
- **Who said it:** Log lines distinguish what the app printed from Blastit's own messages, each at a level that matches its meaning.
- **Exceptions in one piece:** When the app raises an exception, the log shows it once, as one block: class, message and the app's own file:line frames first, with library frames folded. A repeat is one line with its count. Production logs the same trace and never sends it to the client.
- **Quiet and verbose** *(depends on #617 choice 3; withdrawn under 3B)*: `-q` shows only problems and results, and `-v` adds debug detail.
- **Waiting is visible** *(depends on #617 choice 5; under 5B it reads "an indicator moves while it waits" on a terminal)*: Before any wait over about a second, a line says what is being waited for. On a terminal it updates when the wait ends. Nothing animates.
- **Stopping cleanly:** Ctrl-C or a stop signal on `blastit dev` or `blastit` finishes in-flight requests and prints one summary line; a second one stops at once. On `blastit check` it stops the run and says nothing was verified.
- **One exit-code table:** Every command exits 0 on success, 1 when the answer is no or it could not run, 2 on a usage or configuration mistake, and 3 when `blastit check`'s tests failed, as its help says.
- **Shell completions** *(depends on #617 choice 4; withdrawn under 4B)*: `blastit completions` for bash, zsh and fish completes commands, flags and preset names, never an internal option.

Two entries are added to §7's focused surfaces:
- **"Terminal rendering:** tables, help pages, refusals, exceptions and log rows at 40, 80 and 120 columns, with and without colour, in Unicode and plain text, verified through a real terminal emulator; hostile text (escape sequences, direction overrides, wide characters) can neither move the cursor nor break alignment."
- **"Command-line parsing:** every argument shape, including malformed and non-text ones, ends in help, a run or a refusal, never a crash."

## 10. Alternatives considered

- **Keep the hand parser and the help constants.** Rejected. That approach produced #609. It has no suggestions and no completions, and the exit codes already drift (`dev` exits 1 where `check` exits 2).
- **clap with its own help, colour and error rendering.** Rejected. It brings a second palette and width model (`anstyle`/`anstream`) outside our renderer, has no structured examples or exit codes, and escapes nothing.
- **lexopt or pico-args with our renderer.** Rejected. Both are smaller and `unsafe`-free, but suggestions, value lists, constraints and completions would be rebuilt by hand, which is the code #609 asks us to stop writing. clap is already in the lock. See ADR-0020.
- **Third-party output crates** (`console`, `owo-colors`, `termcolor`, `comfy-table`, `indicatif`). Rejected. Each brings its own TTY detection (`console` keeps a process-global toggle), none of them escapes untrusted text, and `indicatif` starts threads in a forking process.
- **Exceptions re-parsed from stderr.** Rejected. Fragile per framework, and spoofable by any app line (§5.10).
- **A `scripts/check_*.py` scan for `println!` or `\x1b`.** Forbidden (AGENTS.md rule 3). Clippy and the types do this better (§4.7).

## 11. Review Resolution

One parallel round: `review-ux` (FAIL, 1 blocker, 20 majors) and `review-arch`
(FAIL, 4 blockers, 9 majors). The exception display model the owner added (#614)
was folded into the same fix pass.

**review-arch**
- [BLOCKER] `blastit-events → blastit-term` drags `blastit-term` into http and scheduler. **Fixed:** `pretty.rs` moves to `blastit/src/logs/rows.rs`; the only dependents are `blastit` and `blastit-lsp` (§4.2).
- [BLOCKER] clap is already in the graph with `help`/`color`/`env` turned on through `pregresql`. **Fixed:** stated in §4.2 and ADR-0020. We explicitly disable `help`, `version` and the help subcommand, never call clap's renderer, and use no `env` attribute. Turning `pregresql`'s defaults off is a follow-up.
- [BLOCKER] Hand padding was not made inert. **Fixed:** whitespace runs collapse in all text except whole-snippet `Code` blocks, with a golden test. §4.7(4) states the limit.
- [BLOCKER] `args()` panics before the parser runs. **Fixed:** `args_os` (R21, §6.2, S1).
- [MAJOR] The panic claim was understated. **Fixed:** a seeded random-argv test (§7).
- [MAJOR] R17 left escape routes open. **Fixed:** `rustix::stdio` is added to `disallowed-methods`, the `unsafe` routes are named and accepted, `/dev/stdout` is the accepted residual, and the panic hook escapes (§4.7).
- [MAJOR] The `Sink` design was unclear. **Fixed:** `Sink { Stdout, Stderr, Buffer }`, with the `EINTR` loop kept and the one `unsafe` borrow moved into `out.rs`; `termios` goes in `blastit`.
- [MAJOR] R20 was not a type rule. **Fixed:** every stdout write takes `&Human`.
- [MAJOR] R19 claimed no environment reads below the root. **Fixed:** the scope is narrowed to presentation and CLI reads, and the moved sites are listed.
- [MAJOR] The protected-test path was wrong. **Fixed:** no `critical_*` pins this text; the real e2e files are in S1's Paths.
- [MAJOR] The migration table was incomplete. **Fixed:** build scripts, `stderr()` users, `fanotify.rs`, and the counts are now listed.
- [MAJOR] Hints and the test hook were lost. **Fixed:** the hint table, and the `--random-source` move (§4.4).
- [MAJOR] The subcommand suggestion source was wrong. **Fixed:** our own `strsim` fallback.
- [MINOR] Re-exec selection. **Fixed:** today's rule is kept. dbproxy `Caps`: plain by construction. Bidi list: completed. `unicode-width`/`vt100`/`clap_complete` are new. Fixed-width table: added. S1 is split into two commits.

**review-ux**
- [BLOCKER] `clap_lex`'s `unsafe` was not addressed. **Fixed:** ADR-0020's accepted-risk paragraph, with a re-check trigger.
- [MAJOR] The size figures were unmeasured. **Fixed:** worded as upstream figures; S1 measures them. Wrong dependency facts: **fixed**.
- [MAJOR] The "no new variable" claim. **Fixed:** the newly honoured standard variables are named (§1.1, conventions page, owner question 2).
- [MAJOR] The preset fix was not copyable. **Fixed:** `fix: blastit --help`.
- [MAJOR] There was no after-example for the top-level help. **Fixed:** added.
- [MAJOR] The banner had lost its learn badge and single-uid label. **Fixed:** both kept.
- [MAJOR] There was no dead-grant example. **Fixed:** human and JSON shown together.
- [MAJOR] There was no Node check sentence. **Fixed:** added (§1.2).
- [MAJOR] The R4 precedence was incomplete. **Fixed:** an ordered rule list, mirrored on the conventions page.
- [MAJOR] Stories were missing for R12 and R13. **Fixed:** verbosity, waiting and exit-code stories added; R16 is checked by goldens.
- [MAJOR] The TESTING_PLAN numbering broke a reference. **Fixed:** new §8, and the §7 entries added.
- [MAJOR] Non-E2E tests sat outside §7. **Fixed:** two proposed §7 entries.
- [MAJOR] Weak oracles. **Fixed:** the bash completion run and the exact advisory line.
- [MAJOR] There was no SIGTERM rule. **Fixed:** R10 and §5.7.
- [MAJOR] Success messages were missing. **Fixed:** R13 and §5.9.
- [MAJOR] `blastit-lsp`'s argv was not covered. **Fixed:** `LspCli`, plus the exit-code table.
- [MAJOR] The conventions page's exit wording. **Fixed:** the exit 1, exit 2 and 130 wording.
- [MAJOR] The `check` exit-2 phrase differed. **Fixed:** one phrase, "could not start".
- [MAJOR] The `--learn --dry-run` and probe rules were missing. **Fixed:** R14.
- [MINOR] The over-width line is now noted. The black/white wording, the counts and the `--port` example are fixed. The publish task now changes the admonition and the links. `-V` is explained. The owner issue's jargon is removed.
