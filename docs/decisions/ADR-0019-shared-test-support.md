# ADR-0019: Shared Test Support Lives in One Dev-Only Crate, `blastit-testkit`, Guarded by Cargo's Graph and Clippy's Disallowed Methods

- **Status:** Accepted
- **Date:** 2026-12-06
- **Node:** #275. Decides the location question of #238, #443, #270, #237; leaves #206 (port lock files) where it is.
- **Owner:** architect
- **Inputs:** #275, #238, #443, #270, #237, #206; PRs #269 (`scratch.rs`), #345/#368 (`ports.rs`), #411/#440 (`await_log`), #414 (`wait_until_finished`), #427 (`node_boot.rs`), #437 (`dev_roots.rs`); `docs/knowledge/LESSONS.md` (umask `0775`, bounded child waits).

## Context

Test support can only be shared inside one crate today: `crates/blastit/tests/common/*.rs` is pulled into each test binary with `#[path]`, so another crate's suite cannot reach it and copies it instead. The copies drift, and each drift is a bug class that has already cost a flake hunt:

| Class | Copies on `develop` | Drift |
|---|---|---|
| Directory modes | `common/mkdir.rs`; 32 `create_dir_all` calls in 12 test files of 5 crates | umask `002` gives `0775`, and the handoff and pins refuse what sits below it (#385, #439, #443) |
| Scratch dirs | `Scratch` in `blastit-sys` (twice, one critical), `blastit-py-sapi`, `blastit-view-static`, `e2e_prod_refusals`, `e2e_cli` | roots differ (an agent-host `/tmp/opencode`, `CARGO_TARGET_TMPDIR`, `/dev/shm`); all but `Project` delete evidence on panic (#270); per-pid roots leak (1 791 empty dirs, #206/#237) |
| Bounded waits | `wait_or_kill` (`e2e_lsp`, `e2e_node_dev`), `exit_status`, `run_to_end`, `run_bounded_as`, `run_spawned`, `Boot::drop`'s `kill` shell-out, `await_log`/`await_log_while`, `critical_node_ws` line waits | deadlines from 5 s to 120 s; some drain, some do not, one does not reap |
| `/proc` state | `blastit-scheduler` `proc_state` + `wait_until_finished`, `blastit` `common/proc.rs` `stat_fields` | same `/proc/<pid>/stat` parse twice |
| `languages.tsv` | `include!` + `include_str!` + `parse` + `rows_of` in 4 crates | identical |

## Decision

1. **One crate, `crates/blastit-testkit`, used only as a `[dev-dependencies]` entry.** A plain library (`publish = false` from the workspace, `[lints] workspace = true`), with `std` and `rustix` (`fs`, `process`) as its only dependencies. It depends on **no workspace crate**, so any crate, `blastit-sys`, `blastit-scheduler` and `blastit-frame` included, can dev-depend on it without a cycle and without a second copy of itself in its test build.
2. **What moves there: binary-agnostic helpers that at least two crates need.** Anything else stays where its one user is, and moves the day a second crate needs it.

   | Module | API (failures panic, naming the path, pid or last state seen) |
   |---|---|
   | `fs` | `create_dirs(&Path)` (`0755`), `create_private_dirs(&Path)` (`0700`), both `io::Result<()>`, umask-independent (`mkdir.rs` verbatim) |
   | `scratch` | `Scratch::private(base, family, tag)` / `Scratch::shared(..)`, `path()`, `write(rel, bytes) -> PathBuf`; `Drop` calls `release(dir, family)`, which stays public for fixtures whose tree is not a `Scratch` (deployment roots) |
   | `wait` | `PATIENCE: Duration` (120 s, the one busy-host deadline of #414), `until<T>(within, what, probe: FnMut() -> Result<T, String>) -> T`: the `Err` text is the last state, printed when the deadline passes |
   | `proc` | `stat(pid) -> Option<String>` (fields after the last `)`), `state(pid) -> Option<char>`, `wait_until_finished(pid, within)` |
   | `child` | `wait_or_kill(&mut Child, within) -> Option<ExitStatus>` (always reaps), `terminate(&mut Child, grace) -> Option<ExitStatus>` (`SIGTERM`, bounded wait, `SIGKILL`, reap; no `kill` shell-out), `wait_exit(&mut Child, within) -> Option<ExitStatus>` (waits only, kills nothing), `collect(&mut Child, within) -> Collected` and `output(&mut Child, within) -> Output` (bounded replacements for `wait_with_output`; `Collected { status, stdout, stderr }`), `await_pipe_line(&mut pipe, needle, within) -> String` (thread-free, for the forking `harness = false` suites), `Lines::capture(ChildStdout or ChildStderr)` (the one thread) with `text()`, `bytes()`, `finish(within)` and `await_line(needle, within) -> String` |
   | `languages` | `rows(language) -> Vec<Row>` over the one `packaging/languages.rs.inc` include and `languages.tsv` |

3. **What stays in `crates/blastit/tests/common/`: everything that knows the `blastit` binary.** `project.rs` (its base choice serves the handoff's ancestor walk and the socket-path budget), `ports.rs` (its retry matches `blastit`'s `EADDRINUSE` refusal, and #206 is fixed there), `dev_roots.rs` (`blastit-dev-<uid>-*`), `views.rs`, `node_boot.rs`, `deployment.rs`, and #238's facade, `common/boot.rs`, built on `blastit_testkit::child`: a suite describes a boot with `BootCommand` and gets the started one as `Running`, and the suite passes the environment in, since the facade reads none. Same-crate `#[path]` includes stay the mechanism for these, because they need `env!("CARGO_BIN_EXE_blastit")` and the test binary's own features. **A `#[path]` that leaves its crate is refused**: it compiles once per test binary (hence today's `duplicate_mod`/`dead_code` allows), has no API of its own, and hides the dependency from Cargo.
4. **Constructor IoC holds in the testkit too.** It reads no environment variable and has no `static` with interior mutability: bases, binaries and deadlines are parameters (`env!("CARGO_TARGET_TMPDIR")` and any `/dev/shm` preference are passed by the calling suite, which is its own composition root). `fs`, `scratch`, `wait`, `proc` and `languages` start no thread and take no lock, so the `harness = false` suites that `fork(2)` (`blastit-sys`, `blastit-view-node`) can use them; only `child::Lines` starts reader threads, and its doc says so.
5. **Scratch layout: flat, exclusive, capped across runs.** A scratch dir is `<base>/<family>-<pid>-<tag>`, made by an exclusive `mkdir`. An existing name, such as a dead run's kept tree under a recycled pid, gets a numeric suffix; it is never deleted. There is no per-pid parent, so nothing is left empty. `release`: a green case removes its dir; a red case keeps it with the `kept-for-evidence` marker and trims sockets and files over 16 MiB. **`release` changes no mode.** A kept tree can hold symlinks a test planted on purpose, and a root job that chmods through one would widen a host file; a world-readable tree in `/dev/shm` would also expose fixture secrets to every local user. The root job's readability (#270) stays in its CI recipe, under the symlink and ownership guard `/tmp/ev` already has, on a single-tenant runner. A family matches the `{family}-` prefix, separator included, so `e2e` never counts `e2e-node-…`. At most `KEEP_CAP` (20) kept dirs per base and family survive, across runs. Past the cap, the oldest by `(marker mtime, name)` is removed, so the newest evidence wins and disk stays bounded without a sweep at start. Two jobs on one base can rotate out each other's evidence, which is accepted. Concurrent removals of the same dir are benign.
6. **The guards are Cargo's graph and the compiler, never a source scan.**
   - `make rs-lint` gains two Cargo graph queries. Cargo always prints the queried root, so each counts lines: `test "$(cargo tree --workspace --locked -e normal,build -i blastit-testkit --prefix none | wc -l)" -eq 1` (no production or build dependent), and `test "$(cargo tree --locked -p blastit-testkit -e normal,build --prefix none | grep -c '(/')" -eq 1` (the only path package in its graph is itself). A misspelt package exits `101`, so both fail closed.
   - A workspace `clippy.toml` lists `disallowed-methods` (Clippy finds it from every crate directory and resolves `use … as` aliases). Each entry lands with the slice that removes the last copy. **S1** bans the whole umask class: `std::fs::create_dir_all`, `std::fs::create_dir` and `std::fs::DirBuilder::create`. **S2** bans `std::fs::remove_dir_all`. **S3** bans the unbounded waits LESSONS warns about: `std::process::Child::wait` and `Child::wait_with_output`. `Command::output` and `Command::status` stay allowed: they run short local tools (`exec.rs`'s ETXTBSY retry, `cargo`, `kill`), and a boot of `blastit` goes through the facade instead. `rs-lint` already denies warnings on `--all-targets`, so a new private copy fails to lint. The testkit's own implementation sites (`fs.rs`, `scratch.rs`, `child.rs`) and the production sites that keep a call (3, 4 and 4 today) carry `#[expect(clippy::disallowed_methods, reason = "…")]` (stable since 1.81, below MSRV 1.88), which fails `-D warnings` the day the call goes.
   - Under resolver 3, dev-dependency features reach only builds that compile dev targets. `make rs-doc` (`cargo doc --no-deps`) builds every library and binary without dev-dependencies, so a `rustix` feature that only the testkit enables cannot mask a missing feature in production code. Test code is not covered by this check, and does not need to be.
7. **No `TESTING_PLAN.md` change and no tests of the testkit itself.** Nothing user-facing changes. The testkit is exercised by the suites that use it; `e2e_scratch_evidence.rs` keeps proving keep-on-panic, trim and the cap, now through `blastit_testkit::scratch`.

## Requirements

- **R1** `blastit-testkit` appears only under `[dev-dependencies]`; both graph queries of point 6 run in `make rs-lint`.
- **R2** The testkit depends on no workspace crate, reads no environment variable, and holds no `static` with interior mutability.
- **R3** Only `child::Lines` starts a thread.
- **R4** Each helper in the Context table exists once; each slice deletes the copies it replaces, never wraps them.
- **R5** After each slice, its point-6 entries are lint errors everywhere except the `#[expect]`ed sites.
- **R6** A red case keeps its scratch tree with its modes unchanged and prints its path; a green case leaves nothing under its base, a per-pid root included. `e2e_scratch_evidence` pins the marker times it compares (`File::set_modified`), and its cap assertions invert: the newest `KEEP_CAP` kept dirs survive, not the first.
- **R6b** `Project` asserts the socket budget (`MAX_ROOT_LEN`) on its leaf `<base>/e2e-<pid>-<tag>`, which replaces the `e2e-<pid>` level it was measured on. The budget is `blastit`'s concern, so the testkit does not know it.
- **R7** No assertion, message or deadline is weakened by a move; waits on real conditions use `wait::PATIENCE` unless a test states why it needs less.
- **R8** Every protected `critical_*` file a slice edits is in that slice's Paths, and its Goal says why (a mechanical move to the shared helper).

## Slices

- **S1 Testkit, dir modes and the `Scratch` type** (closes #443): the crate, `fs`, `scratch` with today's `release` semantics, both graph queries, the `create_dir_all` ban. It deletes `common/mkdir.rs` and every `#[path = "mkdir.rs"]`, and replaces the four `Scratch` copies outside `blastit`.
- **S2 Scratch roots that neither leak nor lose evidence** (closes #270, #237), in three commits the planner may split at: (a) point 5's layout and rotation, with `Project` and `e2e_scratch_evidence` on it and `common/scratch.rs` deleted; (b) `e2e_cli`, `e2e_prod_refusals`, `e2e_cancel_secret`, `e2e_check_fmt` and `deployment.rs` go through it, and #270's root-job readability goes into the CI recipe; (c) the `remove_dir_all` ban.
- **S3 Bounded waits, `/proc` and `languages.tsv` once** (closes #275): `wait`, `proc`, `child`, `languages`; the copies in the Context table go; the `Child::wait` ban.
- **S4 The `blastit` boot facade** (closes #238): `common/boot.rs` on `blastit_testkit::child`; `Dev`, `Boot`, `Deployment`, `check_cli` and `e2e_fair_queue` become thin wrappers.

S2 and S3 each need S1; S4 needs S3 and the merge of PRs #437 and #440. Their Paths are in the PR that proposes this ADR.

## Consequences

- One more workspace member: `cargo` builds it once per test profile, a few hundred lines of `std`.
- A helper's second user is the moment it moves; until then it stays a `blastit` module, which keeps the testkit from becoming a junk drawer.
- Three `clippy.toml` entries make a production call site visible: each needs a written reason, which is where a umask-dependent `create_dir_all` in `dev_boot.rs` gets questioned (a follow-up, not this ADR's change).

## Rejected alternatives

- **Keep the copies.** The table is the evidence: each copy is where a fix did not land.
- **Cross-crate `#[path]` includes.** See point 3.
- **A `testing` feature or `pub mod` inside `blastit` or `blastit-sys`.** It puts test code in a production crate's graph, and crates below `blastit` could not use it without a cycle.
- **A `scripts/check_*.py` scan for copies.** Forbidden (`AGENTS.md`, rule 3), and LESSONS records how such scans miss the next spelling; the linter resolves paths, so an alias does not escape it.

## Review Resolution

review-arch (one pass) checked its claims in throwaway workspaces: the `cargo tree` exit codes, Clippy finding `clippy.toml` from each crate directory, alias resolution, and `#[expect]` failing when it goes unfulfilled.

- **[BLOCKER] `a+rX` follows planted symlinks as root:** resolved by dropping all mode changes from `release` (point 5); #270's readability stays in the CI recipe's guarded step.
- **[MAJOR] the graph query "lists nothing":** resolved. Point 6 gives the exact line-count recipes.
- **[MAJOR] the ban list leaves the class open:** resolved. `create_dir` and `DirBuilder::create` join S1, and `wait_with_output` joins S3. `Command::output`/`status` are a named exception.
- **[MAJOR] rotation order and the loose family match:** resolved. The order is `(mtime, name)`, the match is `{family}-`, and R6 states the test's inverted assertions.
- **[MAJOR] world-readable secrets:** resolved with the blocker; modes stay unchanged.
- **[MAJOR] socket budget:** resolved (R6b).
- **[MAJOR] slices not implementable:** S1's Paths in the proposing PR list `Cargo.lock`, `clippy.toml`, `Makefile`, each consumer's `Cargo.toml` and every protected file. S2 is cut into three commits the planner may split at.
- **[MINOR] feature unification, concurrent rotation:** stated in points 6 and 5.
