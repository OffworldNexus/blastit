//! Proxy inputs, the template engine and the app environment (ARCHITECTURE.md §5).
//!
//! blastit takes its configuration from environment variables, and init
//! rewrites that environment once, in stage 0, before the `execve` barrier
//! (§4). This crate is that rewrite, as a pure function:
//!
//! * [`postgresql`] turns one `postgres` store into an
//!   [`Upstream`] — host, port, role, password, database, TLS mode and CA —
//!   for dbproxy to connect with (§2.2, §5.2);
//! * [`Template`] renders the app-side variables that point at dbproxy's local
//!   socket: `{{ field }}` and `{{ field | urlencode }}`, nothing else (§5.1);
//! * [`build`] removes every secret from the platform environment, renders the
//!   proxies' outputs into it, injects process-safety defaults and hands back
//!   both halves in a [`Prepared`] (§5.1, §5.3). [`build_with_socket_dir`] is
//!   the same rewrite for `blastit check`, which binds the proxies' sockets
//!   somewhere other than the view's own directory.
//!
//! **Secrets cannot escape.** [`Prepared::upstreams`] carries the real
//! credentials wrapped in [`Secret`], which has no `Display`, zeroizes on drop
//! and prints `Secret(<redacted>)`; [`Prepared::app_env`] never holds one,
//! because every proxy input variable is removed and the fields a template may
//! read are only the local endpoint and two non-secret facts. Every error in
//! [`EnvError`] names the variable involved, never its value.
//!
//! **`app_env` is the whole environment.** [`Prepared::app_env`] is meant to
//! *replace* the child's environment — `execve`'s `envp`, or `clearenv` plus
//! `setenv` — not to be merged into the parent's; merging would put back
//! everything the rewrite removed, credentials included.
//!
//! **`HOME` and `TMPDIR` are not here.** §5.3 lists them among the injected
//! defaults, but each view gets a private scratch directory that only the
//! process launcher knows, so they are set per view later; [`build`] leaves
//! them out and documents it.
//!
//! **What this crate does not do.** It carries the allowlisted `postgresql`
//! query parameters through in [`postgresql::Upstream::options`], and refuses
//! the rest. Forcing `standard_conforming_strings = on` on every upstream
//! connection is dbproxy's job — the SQL policy depends on it (§2.2) — and not
//! this crate's.
//!
//! ```
//! use std::collections::BTreeMap;
//! use blastit_env::build;
//! use blastit_manifest::Manifest;
//!
//! let manifest = Manifest::from_blastfile_str(
//!     "postgres $DATABASE_URL\n\
//!      \n\
//!      postgres reports {\n\
//!          host $REPORTS_HOST\n\
//!          database $REPORTS_DATABASE\n\
//!          ca_cert $REPORTS_CA_CERT\n\
//!      }\n",
//! )
//! .unwrap();
//!
//! let platform = BTreeMap::from([
//!     (
//!         "DATABASE_URL".to_string(),
//!         "postgresql://doadmin:s3cr3t@db.example.com:25060/defaultdb?sslmode=require"
//!             .to_string(),
//!     ),
//!     ("REPORTS_HOST".to_string(), "reports.example.com".to_string()),
//!     ("REPORTS_DATABASE".to_string(), "reports".to_string()),
//!     ("REPORTS_CA_CERT".to_string(), "-----BEGIN CERTIFICATE-----".to_string()),
//!     ("PYTHONUNBUFFERED".to_string(), "1".to_string()),
//! ]);
//!
//! let prepared = build(&manifest, &platform, None).unwrap();
//!
//! // The app gets the local endpoint, under the same variable name.
//! assert_eq!(
//!     prepared.app_env().get("DATABASE_URL").map(String::as_str),
//!     Some("postgresql://blastit@/defaultdb?host=/proc/self/cwd&port=5432"),
//! );
//! // The CA material is gone from the app's environment…
//! assert_eq!(prepared.app_env().get("REPORTS_CA_CERT"), None);
//! // …and the process-safety defaults are in.
//! assert_eq!(prepared.app_env().get("LC_ALL").map(String::as_str), Some("C.UTF-8"));
//!
//! // dbproxy still holds the real credentials.
//! let (_, upstream) = prepared
//!     .upstreams()
//!     .iter()
//!     .find(|(name, _)| name.as_str() == "db")
//!     .unwrap();
//! assert_eq!(upstream.password().expose(), "s3cr3t");
//! ```

#![deny(missing_docs)]

mod env;
mod error;
pub mod postgresql;
mod secret;
mod template;

pub use env::{Prepared, build, build_from_process, build_with_socket_dir, platform_env_from_os};
pub use error::{EnvError, EnvErrors};
pub use postgresql::Upstream;
pub use secret::Secret;
pub use template::{Fields, Filter, Template, TemplateError, urlencode};
