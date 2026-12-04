//! The `entrypoint php` discovery gate (`ADR-0010` §3/§4.1, design §4.4 D5).
//!
//! Stage 0 resolves a host NTS `libphp` and the shim for its `(minor, arch,
//! libc)` tuple **before a listener binds**, and it never loads anything: the
//! library is opened, `fstat`ed and read as an ELF `.dynsym` table, and
//! `dlopen` happens inside a view worker. Nothing in this module names a SAPI
//! type, the worker module, the pin module or the loader crate — the only load
//! in the tree is the loader's, reached from the worker and the fork alone, and
//! a source-level grep over this file is the structural oracle that keeps it so
//! (design §7, `R5`). That is what lets `init` answer "can this host embed
//! PHP?" on a host
//! where the worker could never start, and why the refusal is a boot sentence
//! instead of a first-request fault.
//!
//! # The order is the order an operator can act on
//!
//! The library (missing, a directory, not an ELF, ZTS, no `php_version`, no
//! version this build can read) and then the shim for the tuple. Every one of
//! those refusals is fatal in **both** scopes: `ADR-0010` §1 gives PHP one
//! backend, so a host that cannot serve a declared `entrypoint php` file gets
//! §4.1's package sentence — in `blastit dev` and `blastit check` as much as in
//! a deployment. There is no development mode that serves a PHP route another
//! way.
//!
//! # What this module is told, and what it never sees
//!
//! [`PhpSearch`] (where to look), the manifest (what the file declares) and — for
//! a deployment — a [`Deployment`]: the uid that must own every path, the
//! directory the manifest came from, and **two** provenance callbacks the
//! composition root supplies over `blastit::host`. Two, not one: the object
//! decision is ownership + file capabilities + the zero-writable
//! `DT_RPATH`/`DT_RUNPATH` scan, the tree decision is ownership only, and a
//! single callback would silently drop the search-path refusal (design §4.4 D5).
//!
//! # Reachable from `init` without a `dlopen`
//!
//! Everything here is `std` and [`blastit_sys::elf`] (the shared,
//! bounds-checked ELF reader: header, section header table, section bytes) plus
//! the manifest data model. `cargo tree -p blastit-view-php` still carries
//! `blastit-php-sapi`, because the crate's worker half needs it — the
//! enforceable invariant is "no `dlopen` before the fork", held by this crate's
//! `#![forbid(unsafe_code)]` and by `discovery` naming no SAPI type.

mod boot;
mod object;
mod refusal;
mod resolve;
mod search;
mod version;

pub use self::boot::{Deployment, PhpBoot, PhpRuntime, deployment_refusal, php_boot_in};
pub use self::object::{
    EM_AARCH64, EM_X86_64, SHT_DYNSYM, SHT_STRTAB, decode_aarch64, decode_x86_64,
};
pub use self::refusal::{PhpRefusal, php_probe_refusal, php_refusal_message};
pub use self::resolve::discover_php;
pub use self::search::{LibphpProbe, PhpSearch, PhpShimScope, library_dirs};
pub use self::version::{PhpVersion, shim_name, target_tuple};

// The table this module walks is generated from `packaging/languages.tsv` at
// build time (`build.rs`): the file names, the probe order, the per-minor
// directories, the newest minor, the supported-set sentence and the
// `supported_php_minor` helper. Nothing in this file enumerates a PHP version.
include!(concat!(env!("OUT_DIR"), "/languages.rs"));
