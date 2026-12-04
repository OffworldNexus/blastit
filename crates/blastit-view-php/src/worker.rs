//! Embedded PHP: [`PhpEmbedRuntime`] over `view.chan` (design §4.1, §4.3,
//! `ADR-0010` §1, `ADR-0016` decision 2).
//!
//! The PHP worker is an ordinary view process. It runs [`PhpEmbedRuntime`] — and
//! it is the *only* place a `libphp` symbol is reachable: the crate stays
//! `#![forbid(unsafe_code)]`, and the `dlopen`/`dlsym` and the `extern "C"` sink
//! trampolines live in `blastit-php-sapi`'s `loader`.
//!
//! # One request at a time
//!
//! NTS `libphp` runs one request per OS process, so the worker serves one
//! request at a time: `serve` takes the process-wide handle behind a `Mutex`,
//! and two concurrent calls would corrupt PHP's globals. The scheduler forks
//! `1..=workers` such processes instead of threading one.
//!
//! # The entry pin is a required value, not an adapter
//!
//! `ADR-0016` decision 2: there is no runtime seam around the pin, so
//! [`PhpRuntimeConfig::new`] takes the [`EntryPin`](crate::pinning::EntryPin) the boot recorded as a
//! **required** argument. There is no `Option` and no `Default`: a runtime that
//! could be built without a pin would be a fail-open seam, and a
//! `SCRIPT_FILENAME` swapped in place must be a `500`
//! (with the sentence on the worker's stderr) rather than a silent re-resolution
//! to whatever is at the path now. The record is checked once at load and again
//! before every request, beside the call into the shim.
//!
//! # The transport is single-threaded, and that is why `Credit` has `try_take`
//!
//! [`serve_forever`] reads `REQ_HEAD`, runs exactly one request, and writes
//! `RESP_END_COST` + `DONE` from the [`RequestEnd`] — the shape of the WSGI
//! loop, without its worker pool. The request body is read in full before PHP
//! starts (the C ABI takes one `body` slice), so during the request the only
//! frames left to arrive are `WINDOW` and `CANCEL`. A response body larger than
//! the initial credit therefore has to *read* while it waits, which is what
//! `ChanIo::write_body` does here: it asks the credit window for what it has,
//! and reads the next frame when it has nothing. No second thread, no deadlock.
//!
//! # What a request costs
//!
//! The shim measures `CLOCK_PROCESS_CPUTIME_ID` around
//! `php_request_startup`..`php_request_shutdown` outside PHP userland, so the
//! number this runtime reports cannot be forged by a script (`ADR-0009`: the
//! `"php"` kind is `ProcessExact`). A zero reading is reported as `None` — no
//! claim at all — never as "free".

mod chan;
mod config;
mod report;
mod request;
mod runtime;
mod serve;

pub use config::{PhpError, PhpRuntimeConfig};
pub use runtime::PhpEmbedRuntime;
pub use serve::{RequestEnd, serve_forever};
