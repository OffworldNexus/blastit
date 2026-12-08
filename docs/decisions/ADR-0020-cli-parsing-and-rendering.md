# ADR-0020: clap Parses, `blastit-term` Renders, and Nothing Else Writes to the Terminal

- **Status:** Accepted (strategist, 2026-12-07). The six on-screen forms stay pending owner decision #617. **Decision 8 is superseded in part by ADR-0021**: the event name, repeat wording, frame order, size rule, `component`/provenance and `request`-row folding of an app exception.
- **Date:** 2026-12-07
- **Node:** #610. It unblocks #609 (help and parser) and #608 (log sources, the check sentence), and gives #614 its exception display model.
- **Owner:** architect
- **Design:** `docs/design/cli-ux.md`, [`cli-conventions.md`](../reference/cli-conventions.md) (published). **Research:** `docs/research/cli-libraries.md`.

## Context

Every piece of CLI output is written by hand, one site at a time. On `develop` (`55cb1baa`):

- 71 `print!`-family sites in production code, plus 6 raw `stdout()`/`stderr()` users.
- Three ANSI palettes, in `cli/help.rs`, `blastit-events/src/pretty.rs` and `logs/pretty.rs`.
- Two event column layouts: level 5 + name 23, and level 6 + name 12.
- Two refusal shapes.
- Help constants aligned by hand at column 45, with lines up to 112 columns.
- A parser whose usage-error exit code depends on the command: `dev` exits 1, `check` exits 2.
- A root that panics on a non-UTF-8 argument (`main.rs:15`, `std::env::args()`).

Our code calls no argument-parsing library, although clap 4.6.7 is already in `Cargo.lock` through `pregresql`. Help names `pytest` in a multi-runtime tool (#609). Blastit's own advisories are logged as `app.output WARN` (#608). An app's exception shows no trace at all (#614).

The owner asked for "meta patterns and internal libs", enforced by crate and type boundaries, not by spaces typed by hand.

## Decision

1. **clap 4 (derive) parses argv, and nothing else.**
   - The workspace pins `clap = { version = "4.6", default-features = false, features = ["std", "derive", "error-context", "suggestions"] }`.
   - `pregresql` (in `blastit-dbproxy`) already requests `derive` and `env` with the default features, so Cargo's feature unification turns `help`, `usage`, `color` and `env` on for the build anyway. We do not rely on them being off. `disable_help_flag`, `disable_version_flag` and `disable_help_subcommand` are set to `true`, and clap's renderer, `print` and `exit` are never called. We use no `env` attribute, so environment reads stay at the composition root. Turning `pregresql`'s defaults off is follow-up #620 (blocked until S1), and it changes nothing here.
   - `try_parse_from(args_os)` is the only entry point, and `main` collects `args_os()`.
   - `clap::Error` becomes our `Refusal` through `kind()` and its context. When the context carries no suggestion, our own `strsim` match runs over the failing command's metadata.
   - If the owner picks completions (#617 choice 4A), `clap_complete` generates `blastit completions bash|zsh|fish`.
   - The hand-rolled parser and every `*_USAGE` constant are deleted.
2. **Two parser types.**
   - `Cli` is the public grammar. `Reexec` is the internal `--stage=1` / `--role=…` / `--*-fd` grammar that `blastit` writes for itself.
   - `Reexec` is selected, as today, when any argument's key is `--stage` or `--role`. It keeps exit `1`. Every public usage error exits `2`.
   - `Cli` has no field for an internal flag. A `hide = true` flag would not be enough, because clap suggests hidden arguments and `clap_complete` emits them (research note §3).
3. **One rendering crate: `crates/blastit-term`.**
   - It is a portable leaf. It depends on `unicode-width`, `serde`, `serde_json`, and `rustix` on Unix (`std::io` elsewhere, since `blastit-lsp` ships for macOS and Windows). It depends on no workspace crate, and not on clap.
   - Its only dependents are `blastit` and `blastit-lsp`. `blastit-events` stays data plus JSON, and its pretty encoder moves into `blastit`, so http, scheduler and the views never reach the renderer.
   - It holds the workspace's only SGR codes, width arithmetic, alignment, shrinking, wrapping, glyph fallback, and writer to fd 1/fd 2.
   - Commands hand it semantic values: `Text`/`Span`/`Role`, `Table`, `RowSpec`/`Row`, `Refusal`/`Warning`/`Fix`, `Phase`, `HelpPage`, `Trace`/`Frame`/`Origin`, `KeyValues`, `Diff`, `Code`, `Link`, `Count`, `Elapsed` and `ShownPath`. These are gathered in a `Doc` through `trait Render`, which has a dozen implementors.
4. **One value, two encodings.**
   - A product (the check `Report`, `LearnPlan`, `BootSummary`, `Refusal`, an exception) implements both `Serialize` and `Render`.
   - Writing to stdout requires a `Human` token, which `--json` mode never hands out.
   - JSON goes through a `JsonSlot` that its one write consumes. "At most one document on stdout" is therefore a type rule.
5. **Capabilities are data, decided once.**
   - The composition root is the only reader of the presentation facts (`NO_COLOR`, `CLICOLOR_FORCE`, `TERM`, `LC_*`, `COLUMNS`, `BLASTIT_LOG_FORMAT`, `IsTerminal`, `TIOCGWINSZ`) and of the CLI-level variables (`PORT`, `BLASTIT_PRESET`, the handoff variables).
   - It builds a `Facts` per stream, and turns each into `Caps` with a pure function. Precedence: `NO_COLOR` > `TERM=dumb` > `CLICOLOR_FORCE` > TTY. If #617 choice 2 keeps a colour flag (`--color`, or `--colour` under 2B), `never` and then `always` come before all of these.
   - `Out` is injected by constructor. Stage 1 receives its `Caps` in the configuration document.
6. **The boundary is enforced by the compiler and Cargo, never by a source scan.**
   - Workspace clippy denies `print_stdout`, `print_stderr` and `dbg_macro`, with `allow-print-in-tests = true`. `clippy.toml` disallows `std::io::{stdout, stderr}` and `rustix::stdio::{stdout, stderr}`.
   - Exceptions carry `#[expect(…, reason)]`: `blastit-term`'s writer, the LSP protocol stream, PHP worker pipes, `blastit-sys`'s post-`fork` last words, the probe bin, and each `build.rs` (the `cargo:` protocol).
   - The remaining routes to fd 1/fd 2 (`libc::write`, `borrow_raw`, `from_raw_fd`) all need `unsafe`, which is justified in review. Opening `/dev/stdout` is the one accepted residual route.
   - Every `blastit-term` constructor escapes C0/C1/DEL and the bidi and direction marks, trims its text, and collapses runs of whitespace, except inside a whole-snippet `Code` block. Hand escapes and padding therefore show up visibly instead of taking effect.
   - `make rs-lint` asserts with `cargo tree -i blastit-term` that `blastit` and `blastit-lsp` are its only dependents.
7. **Writes are lock-free.** `Sink` writes with `rustix::io::write` on fd 1 or fd 2 (today's `logs/lines.rs` loop) and never takes `std::io::Stdout`'s mutex, which a `fork` can inherit locked. For the same reason, the renderer never starts a thread. The waiting indicator is #617 choice 5. Under 5A (recommended) it is a static line, rewritten once when the wait ends. Under 5B it is a spinner on a rewrite-capable TTY whose frames are redrawn by the wait's existing poll loop, one per poll timeout of at most 100 ms, never by a thread or timer. Non-TTY output keeps the plain line under both options.
8. **Exceptions are one event.** An app exception is a structured `Trace` reported by the view's runtime, not re-parsed from stderr. It is rendered as one `exception` row with frame continuation lines, library frames dimmed and folded on a TTY, and identical repeats collapsed to one line with their ordinal. In JSON it is one event with every frame, capped at `MAX_EVENT_BYTES`. Production never sends it to the client. #614 owns the capture.
9. **Golden lab.** Every block type is rendered at 40, 80 and 120 columns, with colour on and off, in Unicode and in ASCII, then parsed by the `vt100` emulator (a dev-dependency). The tests assert screen text and cell attributes, and include hostile text (CSI, OSC 52, OSC 8, `\r`, U+202E, U+200F, wide and combining characters) and a fixed codepoint-width table.
10. **Migration order** (`cli-ux.md` §8):
    - **S1** parsing and refusals. It ships under every #617 answer, and adds no flag that depends on #617;
    - **S2** help pages, plus whichever of `--color`, `-q`/`-v` and completions #617 keeps;
    - **S3** logs, boot, banner, signals and the exception display;
    - **S4** check/learn/fmt reports and the workspace-wide ban.

    Each slice deletes what it replaces and turns the lints on for the code it finished.

## Pending owner choices (#617)

This ADR decides the parser, the crate, the boundary and the migration order. It
does **not** decide what the six #617 choices put on screen. Where a form is
written above, it is the recommended option (A).

| #617 choice | Depends on it here | Under B | Under C |
|---|---|---|---|
| 1. Error and warning layout | `Refusal`'s render function and goldens (S1, S3); design R2, R3, §5.5 | One line, `<cmd>: <what> — fix: <fix>`. The `Refusal { what, why, fix }` type is unchanged | The command name in the head: one more span |
| 2. Colour switch | Point 5's `never`/`always` rows; the `--color` value list in point 1; design R4, R11; S2 | `--colour`, with a `--color` alias | No flag: no `ColorChoice`, no precedence rows for it, nothing in S2 |
| 3. `-q`/`-v` | The design's §4.5 `LogLevel` override; R12; S2 | No flags: `BLASTIT_LOG_LEVEL` only, and R12 and the S2 item are dropped | — |
| 4. Completions | `clap_complete` (point 1, Consequences); R11; S2 | No `completions` command and no `clap_complete`. The `Cli`/`Reexec` split stays, because it also keeps internal flags out of suggestions | — |
| 5. Waiting indicator | Point 7; `Phase`; design §5.6, R16; S3 | A spinner on a rewrite-capable TTY, redrawn by the wait's poll loop, with no thread | — |
| 6. Colours | `sgr.rs`'s role table and goldens (S1); design §5.4 | Only `Error` and `Warning` roles are coloured | — |

## Why clap and not a smaller parser

We need:
- suggestions for commands, flags and preset values;
- `PossibleValue` lists for `--preset` and `--color`;
- `requires`/`conflicts_with` for the re-exec rules;
- global flags in any position;
- generated completions.

Only clap provides all of these without hand code (research note table), and hand code is what produced #609. clap is also already compiled in our build through `pregresql`.

Its size and compile cost are upstream figures, not measured here: about 377 KiB with `std` only and 574 KiB with the defaults, in a release binary.

**Measured delta (S1):** on 2026-12-08, on the same host, `cargo build --release -p blastit --locked` (profile `lto = "thin"`, `scripts/cargo-job.sh`), once per tree, gave 17,644,304 bytes for `develop` (`4cc23bbb`) and 18,431,096 bytes for this branch (clap derive, strsim, blastit-term). The delta is +786,792 bytes (768 KiB, +4.5%). To reproduce, run `ls -l target/release/blastit` after each build. clap 4.6 needs MSRV 1.85, which is below our 1.88.

Stage 0's constraints hold:
- The root moves to `args_os`, and clap returns errors on user input. Its `debug_assert`s on the command definition fire in a `Cli::command().debug_assert()` test. Its internal `expect`s guard invariants the research found unreachable from argv, and a seeded random-argv test checks that.
- No `env` attribute is used.

**Accepted risk: `clap_lex` contains `unsafe`.**
- `clap_builder` is `#![forbid(unsafe_code)]`. Its lexer, `clap_lex`, has four documented `unsafe` sites, which rebuild `OsStr` slices split at ASCII boundaries of bytes taken from an `OsStr`. That is the same reasoning as `OsStr::from_encoded_bytes_unchecked`'s contract.
- #609 asked whether the parser could be `unsafe`-free. It is not fully, and we accept this narrow, documented use on argv that the operator supplies.
- **Re-check trigger:** any `clap_lex` version bump in `Cargo.lock` gets its `unsafe` diff read in that PR. If the sites grow beyond `OsStr` splitting, the fallback is lexopt (forbid-unsafe) behind the same `Cli` shape, with the suggestions and completions written by hand.
- `blastit-term` itself is `#![deny(unsafe_code)]`, apart from one `#[expect]` on the fd borrow in `out.rs`.

## Consequences

- One new workspace crate.
- New dependencies:
  - `clap_complete` 4.6 (only under #617 choice 4A) and `unicode-width` 0.2 (both MIT/Apache, MSRV ≤ 1.66–1.85);
  - `strsim` and clap as direct dependencies (both already in the lock);
  - `vt100` 0.18 as a dev-dependency;
  - the `rustix` `termios` feature in `blastit`, for `tcgetwinsize`.
- Pinned texts change: help pages, refusals, the banner and its stream (stderr). The `check` report keeps its wording. Tests that pin old text change in the slice that changes the text. No `critical_*` file pins this text today.
- `app.output` from stderr becomes `info` in the JSON logs as well, so a pipeline that alerted on `level=warn` for app stderr stops alerting. S3 records this in the CHANGELOG.
- `blastit dev`'s usage errors exit `2` instead of `1`, and `docs/reference/cli.md` changes in S1. `dev`'s hidden `--random-source` test hook leaves the public grammar.
- A future command gets its help, refusals, colour and completions by declaring an `Args` struct and a `CommandDoc`. It writes no layout code.

**`clap_complete` 4.6.12 (S2, #617 choice 4A).** It is pinned once in the workspace with `default-features = false`, and enabled by `blastit` alone. It generates the bash, zsh and fish scripts from `Cli::command()`, the public grammar, and from nothing else. Its licence is MIT OR Apache-2.0 and its `rust-version` is 1.85, below the workspace's 1.88. Its only dependency is `clap`, already locked, so the lock gains one package: `Cargo.lock` changes by 10 lines (`clap_complete` and its entry under `blastit`) and no other crate. The release-binary size delta of this change is not measured.

## Rejected alternatives

- **Keep hand parsing.** It has no suggestions and no completions, its exit codes are already inconsistent, and it panics on non-UTF-8.
- **clap's own help, error and colour output.** That would be a second palette and width model, with no structured examples or exit codes, and no escaping.
- **lexopt / pico-args / argh / bpaf with our renderer.** All are smaller, but suggestions, value lists, constraints and completions would be rebuilt by hand. bpaf and argh expose no structured offending token (research note table).
- **`console`, `owo-colors`, `termcolor`, `comfy-table`, `indicatif`.** Each has its own TTY detection, and `console` keeps a process-global toggle. None escapes untrusted text, and `indicatif` spawns threads in a forking process.
- **Exceptions re-parsed from stderr.** This is fragile per framework, and any app line could forge a trace.
- **A source-grep guard.** Forbidden by AGENTS.md rule 3. Clippy resolves paths and aliases, and the type boundary makes bypasses inert.

## Review Resolution

See `cli-ux.md` §11. There was one parallel `review-ux` + `review-arch` round, and every blocker and major was resolved in one pass.
