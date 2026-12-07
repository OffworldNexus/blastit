# CLI parsing library for stage 0 (clap 4 for parsing only)
- Node: #610 (CLI strategy)   - Author: researcher   - Date: 2026-12-07

## TL;DR
- clap 4.6.10 (2026-11-24, MIT OR Apache-2.0, MSRV 1.85) works with `default-features = false` and `std, derive, error-context, suggestions`. Our renderer can read `Command`/`Arg` metadata and `clap::Error` kind/context without clap printing anything.
- `--help`/`help` are NOT auto-added without the `help` feature. Disable them explicitly anyway: feature unification can re-enable `help` from another crate.
- Hidden args and hidden subcommands are NOT hidden from clap's "did you mean" suggestions, nor from clap_complete bash/zsh/fish output (only hidden possible values are filtered). Internal flags must stay out of the clap `Command`.
- No user-reachable panic found in clap_builder's parser code. `clap_builder` is `#![forbid(unsafe_code)]`; `clap_lex` is not (documented SAFETY blocks).
- Size/compile: not measured here (no shell/cargo). Upstream benchmark brackets our config between 377 KiB (`std` only) and 574 KiB (default features).
- Dev-dependency for golden terminal tests: `vt100 0.18.1` (MIT, MSRV 1.85).

## Developer Experience Implications
- Out of the box clap ships `-h/--help`, `help` subcommand, `-V/--version`, colour, usage and wrapping. Our feature set turns off help/colour/wrap, so our code must define what the user sees: three explicit lines (`disable_help_flag`, `disable_help_subcommand`, `disable_version_flag`) plus one renderer module.
- The 12-factor minimum stays small: `#[derive(Parser)]` doc comments become help text (`get_about`/`get_help` are ungated), so the text lives once in Rust source.
- `env` is off, so clap reads no environment variable (`#[cfg(feature = "env")]` gates in `arg.rs`/`parser.rs`). `color` is off, so `anstream` (clap's colour layer) is not linked; we did not read its env handling. Env reading stays at the single composition root.
- Internal flags (`--stage`, `--role`, `--config-fd`) must not be registered on the public `Command`: registering them means users see them in typo suggestions and shell completions. Parse them in a separate pre-parse.

## Technical Findings

### 1. Versions, features, dependency tree
- `clap` 4.6.10 (docs.rs), workspace `rust-version = "1.85"`, CI matrix `rust: "1.85" # MSRV` [S1][S12]. Blastit's 1.88 is fine.
- Features (clap `Cargo.toml`): `help` (empty), `error-context`, `suggestions = [strsim, error-context]`, `color = [anstream]`, `wrap_help = [help, terminal_size]`, `unicode = [unicode-width, unicase]`, `env`, `usage` [S2].
- Derived dependency set for `default-features = false, features = ["std","derive","error-context","suggestions"]` (from `Cargo.toml`s, **not** `cargo tree`): `clap` → `clap_builder` (`std`→`anstyle/std`) → {`anstyle` (non-optional), `clap_lex`, `strsim` 0.11.1 (MIT, `forbid(unsafe_code)` [S14])}; `clap_derive` 4.6.9 → {`syn` 3.0.10 `full`, `quote` 1.0.47, `proc-macro2` 1.0.107, `heck` 0.5.0} [S1][S2][S3].
- Not pulled: `anstream`, `terminal_size`, `unicase`, `unicode-width`, `backtrace`, `pulldown-cmark`.
- `help` off: `_build_self` sets `DisableHelpFlag` and `DisableHelpSubcommand` automatically (`command.rs` ~L4408–4410), so `--help` and `-h` become `UnknownArgument`, not `DisplayHelp`. Calling `disable_help_flag(true)` and `disable_help_subcommand(true)` (`command.rs` ~L1612, ~L1647) makes that independent of feature unification.
- Accessors `Command::get_about`/`get_long_about` (~L3813/L3821), `Arg::get_help`/`get_long_help` (~L4185/L4201), `Arg::get_value_names` (~L4333), `is_hide_set` on `Arg` (~L4502) and `Command` (~L4235) have no `cfg(feature)` gate in master. Only `get_help_template`, `get_term_width`, `get_max_term_width` are gated [S8][S9].
- Derive without `help`: upstream "minimal" CI is `--no-default-features --features std`; "wasm" adds `help` [S12]. Derive-without-help is not in the upstream matrix. **Unverified**: must `cargo check` it in the spike.

### 2. Panics, unsafe, hostile argv
- `clap_builder/src/lib.rs`: `#![forbid(unsafe_code)]` [S4]. `clap_lex/src/ext.rs` has `unsafe` in `split_at`, `strip_prefix`, `split_once`, `ShortFlags::next_value_os`, each with a SAFETY comment that the split index is a UTF-8 boundary [S5].
- Panic sites in `parser.rs` (master): `expect(INTERNAL_ERROR_MSG)` on `find` of matcher ids and subcommand names; `unreachable!` for `ParseResult::NoArg`/`AttachedValueNotConsumed` on the long-flag path. These are internal invariants. I found no argv path that reaches them, but did not fuzz.
- `debug_assert!` in clap_lex `to_long` (`--` remainder), `to_short` (`-` remainder) and `parse_long_arg` (empty long name with value) hold by construction, including `--=` (yields `Long("")` with value `""`, then `NoMatchingArg`).
- Non-UTF-8 flags become lossy strings in `NoMatchingArg`/`UnknownArgument`; `InvalidUtf8` only for `String` value parsers.
- User-facing panics are programmer errors only: `Command::mut_arg`/`mut_group`/`mut_subcommand` on undefined ids, `assert_app` under `cfg(debug_assertions)`, `ArgMatches::get_one` type mismatch.
- Suggestion cost: `strsim::jaro` runs per candidate, inner loop bounded by candidate length (`take(max_bound)`, `max_bound <= b_len`). Cost is O(|arg|·|candidate|), not quadratic in arg length. No DoS concern identified.
- Error construction eagerly renders the usage line (`create_usage_with_title`) on error paths, even if we never print it. Bounded cost.

### 3. Hidden args and subcommands
- Suggestions leak. `did_you_mean_error` builds `longs` from `get_keymap()` with no hidden filter (`parser.rs` ~L1561–1569). `match_arg_error` uses `all_subcommand_names()`, which iterates `get_subcommands()` (`command.rs` ~L3932, ~L5028) with no hidden filter. By reading the code (not run): typo `--sta` would suggest hidden `--stage` (jaro ≈ 0.87 > 0.7).
- `is_hide_set` is applied only to the used-set in the error context (`parser.rs` ~L1595) and to possible values (`parser.rs` ~L1349).
- clap_complete leaks too. `utils::subcommands`, `longs_and_visible_aliases`, `shorts_and_visible_aliases`, `flags` do not filter hidden items [S11]. `bash.rs` (`all_subcommands`, `subcommand_details`, `all_options_for_path`), `zsh.rs` (`subcommands_of`, `write_opts_of`, `write_flags_of`) and `fish.rs` (`gen_fish_inner`) emit hidden options, flags and subcommands. Only hidden possible values are filtered (`vals_for`, `value_completion`).

### 4. `clap::Error` structure
- `Error::kind()` (always) returns `ErrorKind`, non-exhaustive: `InvalidValue`, `UnknownArgument`, `InvalidSubcommand`, `NoEquals`, `ValueValidation`, `TooManyValues`, `TooFewValues`, `WrongNumberOfValues`, `ArgumentConflict`, `MissingRequiredArgument`, `MissingSubcommand`, `InvalidUtf8`, `DisplayHelp`, `DisplayHelpOnMissingArgumentOrSubcommand`, `DisplayVersion`, `Io`, `Format` [S10].
- `Error::get(ContextKind)` and `context()` need `error-context`. `ContextKind` (non-exhaustive, 17 variants) includes `InvalidArg`, `InvalidValue`, `ValidValue`, `SuggestedValue`, `InvalidSubcommand`, `SuggestedSubcommand`, `SuggestedArg`, `Suggested`, `Usage` [S10]. `ContextValue` is `None | Bool | String | Strings | StyledStr | StyledStrs | Number`.
- Unknown long flag: `InvalidArg` = `"--<token>"` (`parser.rs` ~L1612). `SuggestedArg` = `"--name"` (dashes included, ~L1587) when a top-level flag is suggested.
- Subcommand-scoped suggestion (`sub --flag`) exists only as styled prose in `Suggested`. Compute it ourselves.
- Invalid subcommand: `InvalidSubcommand` = token, `SuggestedSubcommand` = `Strings` (jaro > 0.7, most similar last).
- Invalid value: `InvalidArg`, `InvalidValue`, `ValidValue` (`Strings`), `SuggestedValue` (best match).
- `exit_code()` is 2 for stderr kinds, 0 for `DisplayHelp`/`DisplayVersion` [S10]. We will not call `exit()`/`print()`/`render()`, so this is moot.

### 5. Size and compile cost
- Upstream benchmark (argparse-rosetta-rs README, rustc 1.94, Linux, clap 4.5.60, **not measured by us**). Release overhead over a no-op, KiB: `clap` default 574; `clap-minimal` (`std` only, builder) 377; `clap_derive` app 596; `bpaf` 256 (`bpaf_derive` 253); `argh` 38; `lexopt` 37; `clap_lex` 28; `gumdrop` 28; `pico-args` 24; `xflags` 23. Debug build: `clap` 3 s full / 170 ms incremental; `bpaf` 831 ms; `argh` 4 s; `lexopt` 329 ms; `pico-args` 300 ms [S15].
- Our config (no colour/help/usage/wrap, plus derive, suggestions, error-context) should sit between 377 and 574 KiB. Estimate only.

### 6. clap_complete
- `clap_complete` 4.6.12 (2026-11-16), `Apache-2.0 OR MIT`, deps `clap ^4.6.6` with `default-features = false, features = ["std"]`; `clap_lex`, `shlex`, `is_executable` only under `unstable-dynamic` [S13].
- It does not need `help`: `help` appears only in its dev-dependency on clap [S13].
- Generators present: `aot/shells/{bash,zsh,fish}.rs` (elvish/powershell not checked). Nushell is in `clap_complete_nushell` [S11][S13].

### 7. Terminal golden tests: vt100
- `vt100` 0.18.1 (2026-10-19), MIT, `rust-version = "1.85"`, deps `vte 0.15.0`, `unicode-width ^0.2.2`, `itoa`; `embedded-io` optional [S16].
- Cell API: `contents()`, `fgcolor()`, `bgcolor()`, `bold()`, `dim()`, `italic()`, `underline()`, `inverse()`, `is_wide()`. Docs example: `parser.screen().cell(0, 13).unwrap().fgcolor() == vt100::Color::Idx(1)` [S16].
- Width (40/80/120) comes from parser size. The docs show `Parser::default()` only; `Parser::new(rows, cols, scrollback)` is **unverified**.
- Alternatives, rejected for a dev-dep: `alacritty_terminal` 0.26.1-dev (Apache-2.0) pulls `libc`, `polling`, `signal-hook`, `rustix-openpty`, `regex-automata`, `parking_lot`, `serde` [S21]. `termwiz` 0.24.0 (MIT) has `image` and `tmux_cc` in default features and a large tree [S21]. `vte` is only the parser (you write the `Perform` grid).

- unicode-width 0.2.3 (2026-10-28), `MIT OR Apache-2.0`, `rust-version = "1.66"`, `no_std`, no default runtime deps [S17]. clap uses it only under `unicode` (not ours); `vt100` pulls `^0.2.2` unconditionally.

### 9. Colour, TTY, window size
- `NO_COLOR`: disable colour when "present and not an empty string (regardless of its value)"; user/CLI config should override it [S19].
- `CLICOLOR_FORCE` set and `NO_COLOR` unset: colour on. `CLICOLOR` only when stdout is a terminal. Empty variables count as unset. The bixense page calls the standard deprecated and says `FORCE_COLOR` aliases `CLICOLOR_FORCE` [S19].
- `TERM=dumb`: no formal spec. Emacs shell mode sets it for a terminal that "can basically do nothing other than display output line by line" [S19].
- `rustix::termios::tcgetwinsize(fd)` is available only with feature `termios` (docs.rs). Linux default backend is `linux_raw` (Cargo.toml comment). `std` is default. `rust-version = "1.65"`. Licence `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` [S18].

## Comparison Table

| Crate (version, source) | Licence | unsafe | "did you mean" | Completions | Derive | Help text | Overhead KiB (release, upstream) |
|---|---|---|---|---|---|---|---|
| clap 4.6.10 | MIT OR Apache-2.0 | builder forbids; `clap_lex` has documented `unsafe` | yes (strsim; includes hidden) | `clap_complete` (bash/zsh/fish; includes hidden) | yes | yes (feature `help`) | 574 default; 377 `std`-only |
| lexopt 0.3.2 | MIT | `#![forbid(unsafe_code)]` | no | no | no | no | 37 |
| pico-args 0.5.0 | MIT | `#![forbid(unsafe_code)]` | no | no | no | no | 24 |
| bpaf 0.9.29 (master Cargo.toml) | MIT OR Apache-2.0 | not forbidden at root; not audited | likely (`meta_youmean` module; behaviour not read) | `autocomplete` feature | `derive` feature | yes (colour features optional) | 256 (+253 `bpaf_derive`) |
| argh 0.1.19 (master workspace) | BSD-3-Clause | not checked | optional (`fuzzy_search`, off by default) | `argh_complete` crate in repo | yes | yes (default `help`) | 38 |

Maintenance observed: clap 4.6.10 (2026-11-24) and clap_complete 4.6.12 (2026-11-16) are current. Other versions come from upstream master `Cargo.toml`; crates.io dates not checked [S1][S13][S15][S20].

## Concrete Recommendations for Blastit
1. Use clap for parsing only, with `default-features = false, features = ["std","derive","error-context","suggestions"]`. Call `disable_help_flag(true)`, `disable_help_subcommand(true)`, `disable_version_flag(true)` explicitly.
2. Keep internal flags out of the clap `Command`. Pre-parse them in stage 0. Add a test that `--sta` does not suggest `--stage`.
3. Match on `Error::kind()` with a wildcard arm (non-exhaustive). Read `ContextKind::InvalidArg`/`InvalidValue`/`SuggestedArg`/`SuggestedSubcommand` for structured data; compute "sub --flag" suggestions ourselves. Never call `exit`/`print`/`render`.
4. Render help from `get_about`, `get_long_about`, `Arg::get_help`, `get_value_names`, `is_hide_set` (all ungated).
5. TTY and width: `rustix` with feature `termios` for `tcgetwinsize` on each stream; `std::io::IsTerminal` per stream; NO_COLOR non-empty disables colour; CLICOLOR_FORCE enables it; `TERM=dumb` means no colour and no cursor movement.
6. Golden tests: `vt100` dev-dependency at 40/80/120 columns, plus plain-text snapshots (ANSI stripped) for the rest.
7. Before merging, measure the stage-0 binary (release, our feature set) against a hand-rolled baseline, and `cargo check` the derive-without-help build.
8. Alternatives: `lexopt` is the smallest credible option (forbid-unsafe, MIT) but gives no metadata, so help and completions must be written twice. `bpaf`/`argh` own their rendering and return strings, so the offending token and suggestion can't be extracted structurally. clap is the best fit for "our renderer reads metadata".

## Unverified / Open Questions
- Could not run `cargo`, `uv`, or any shell command in this session (shell permission denied). Nothing was compiled or fuzzed here.
- Line numbers are from clap `master` as fetched (2026-12-07), not the `v4.6.10` tag. Re-check the tag before citing.
- Derive without `help` compiles? Not in upstream CI. Needs a spike.
- `Parser::new(rows, cols, scrollback)` signature in vt100: unverified.
- Binary size and compile time on our target: not measured.
- Licences not checked: `anstyle`, `vte`, `syn`, `quote`, `proc-macro2`, `heck`. `force-color.org` not checked.
- argh unsafe status and bpaf full unsafe audit: not done. clap_complete elvish/powershell generators and the function name `clap_complete::generate`: not checked. `rustix` `Winsize` field names: not checked.

## Sources
- [S1] clap `Cargo.toml` (master) https://raw.githubusercontent.com/clap-rs/clap/master/Cargo.toml ; docs.rs https://docs.rs/crate/clap/latest
- [S2] clap_builder `Cargo.toml` https://raw.githubusercontent.com/clap-rs/clap/master/clap_builder/Cargo.toml ; [S3] clap_derive / clap_lex `Cargo.toml` (same repo, `clap_derive/`, `clap_lex/`)
- [S4] clap_builder `src/lib.rs` ; [S5] clap_lex `src/ext.rs`, `src/lib.rs` (same repo, `clap_builder/src/`, `clap_lex/src/`)
- [S6] clap_builder `parser/features/suggestions.rs` ; [S7] `parser/parser.rs` ; [S8] `builder/command.rs` ; [S9] `builder/arg.rs` ; [S10] `error/{mod,kind,context}.rs` (all under `clap_builder/src/`)
- [S11] clap_complete `src/aot/generator/utils.rs`, `src/aot/shells/{bash,zsh,fish}.rs` (raw.githubusercontent.com/clap-rs/clap/main/clap_complete/src/aot/)
- [S12] clap `Makefile`, `.github/workflows/ci.yml` (master) ; [S13] clap_complete 4.6.12 https://docs.rs/crate/clap_complete/latest and its `Cargo.toml`
- [S14] strsim-rs `src/lib.rs`, `Cargo.toml` https://raw.githubusercontent.com/rapidfuzz/strsim-rs/main/
- [S15] argparse-rosetta-rs README https://raw.githubusercontent.com/rosetta-rs/argparse-rosetta-rs/main/README.md ; examples listing https://api.github.com/repos/rosetta-rs/argparse-rosetta-rs/contents/examples
- [S16] vt100 0.18.1 https://docs.rs/vt100/latest/vt100/ (`struct.Cell.html`), `Cargo.toml` https://raw.githubusercontent.com/doy/vt100-rust/main/Cargo.toml ; [S17] unicode-width https://docs.rs/crate/unicode-width/latest , `Cargo.toml` https://raw.githubusercontent.com/unicode-rs/unicode-width/master/Cargo.toml
- [S18] rustix 1.1.6 https://docs.rs/rustix/latest/rustix/termios/fn.tcgetwinsize.html and `Cargo.toml` https://raw.githubusercontent.com/bytecodealliance/rustix/main/Cargo.toml
- [S19] NO_COLOR https://no-color.org/ ; CLICOLOR https://bixense.com/clicolors/ ; TERM=dumb https://emacs.stackexchange.com/questions/26708/term-terminfo-termcap-what-are-they-how-does-emacs-use-it/26774
- [S20] lexopt, pico-args, bpaf, argh `src/lib.rs` and `Cargo.toml` (raw.githubusercontent.com: `blyxxyz/lexopt`, `RazrFalcon/pico-args`, `pacak/bpaf`, `google/argh/argh/`, master)
- [S21] alacritty_terminal `Cargo.toml` https://raw.githubusercontent.com/alacritty/alacritty/master/alacritty_terminal/Cargo.toml ; termwiz `Cargo.toml` https://raw.githubusercontent.com/wez/wezterm/main/termwiz/Cargo.toml
