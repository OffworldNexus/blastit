//! Dev-only test support shared by the workspace's suites (ADR-0019).
//!
//! This crate is a `[dev-dependencies]` entry and nothing else: `make rs-lint`
//! fails if a production or build dependent appears, or if it depends on a
//! workspace crate. It reads no environment variable and holds no `static` with
//! interior mutability, so every base, binary and deadline is a parameter.
//!
//! Threads and locks: only [`child::Lines`] starts a thread (one reader per
//! captured pipe), and it alone takes a lock (the buffer that reader fills).
//! Every other module starts no thread and takes no lock, so a suite with
//! `harness = false` that forks may use [`fs`], [`scratch`], [`wait`], [`proc`]
//! and [`languages`].
//!
//! - [`fs`]: directories made with an explicit mode, whatever the umask says.
//! - [`scratch`]: per-case scratch trees, kept as evidence when a case fails.
//! - [`wait`]: a bounded poll, and the one busy-host deadline [`wait::PATIENCE`].
//! - [`proc`]: `/proc/<pid>/stat`, and the wait for a process to finish.
//! - [`child`]: bounded waits on a child process and the output it wrote.
//! - [`languages`]: the rows of `packaging/languages.tsv`.

pub mod child;
pub mod fs;
pub mod languages;
pub mod proc;
pub mod scratch;
pub mod wait;
