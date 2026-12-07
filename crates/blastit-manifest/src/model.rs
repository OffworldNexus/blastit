//! The parsed manifest: proxies, groups, routes, grants and the effective
//! grants a route ends up with (§5.1, §6).
//!
//! The types live in sibling modules; this file declares them and re-exports
//! the ones the crate's public surface names.

mod grants;
mod manifest;
mod proxy;
mod route;
mod static_site;

use grants::merge_grants;
use static_site::{NOT_A_DIRECTORY, root_reason};

pub(crate) use grants::UnresolvedGrant;
pub use grants::{Grant, PgGrant, QuerySite};
pub use manifest::Manifest;
pub use proxy::{Protocol, Proxy, ProxyName};
pub use route::{BodyOwner, Executor, Group, Route};
pub(crate) use static_site::Spelling;
pub use static_site::{
    NodePolicy, PhpPolicy, StaticImmutable, StaticMount, StaticPattern, StaticPolicy, VitePolicy,
};
