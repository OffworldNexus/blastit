//! Dev-only test support shared by the workspace's suites (ADR-0019).
//!
//! This crate is a `[dev-dependencies]` entry and nothing else: `make rs-lint`
//! fails if a production or build dependent appears, or if it depends on a
//! workspace crate. It starts no thread, takes no lock, reads no environment
//! variable and holds no `static` with interior mutability, so a suite with
//! `harness = false` that forks may use every module.

pub mod fs;
pub mod scratch;
