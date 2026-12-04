//! The proxies a manifest declares: their names, their protocols and what each one is.

use std::borrow::Borrow;
use std::collections::BTreeMap;
use std::fmt;

/// Name of a proxy declared as `[proxy.<name>]`.
///
/// A grant only refers to a proxy by name; the name is the link between a route
/// and the `[proxy.<name>]` section that says what the proxy does (§5.1).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProxyName(String);

impl ProxyName {
    /// Wraps a proxy name.
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    /// The name as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProxyName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Borrow<str> for ProxyName {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for ProxyName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<&str> for ProxyName {
    fn from(name: &str) -> Self {
        Self(name.to_string())
    }
}

impl From<String> for ProxyName {
    fn from(name: String) -> Self {
        Self(name)
    }
}

/// The wire protocol a proxy brokers (§5.1).
///
/// A proxy declaration and the grants that refer to it are both interpreted
/// through its protocol: `postgresql` today, more later.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Protocol {
    /// `postgresql`, served by dbproxy (§5.2).
    Postgresql,
}

impl Protocol {
    /// Every protocol this build knows.
    pub const ALL: &'static [Protocol] = &[Protocol::Postgresql];

    /// The manifest spelling of the protocol.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Postgresql => "postgresql",
        }
    }

    /// Parses the manifest spelling; `None` for a protocol this build lacks.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|p| p.as_str() == name)
    }
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A `[proxy.<name>]` declaration: a named broker for one external service
/// (§5.1).
///
/// `input` and `output` are kept exactly as written. Interpreting a slot name,
/// checking that the input variable exists in the environment and rendering a
/// template are the job of the environment builder (§5.3), not of the manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proxy {
    name: ProxyName,
    protocol: Protocol,
    input: BTreeMap<String, String>,
    output: BTreeMap<String, String>,
}

impl Proxy {
    /// Builds a proxy declaration.
    ///
    /// `#[doc(hidden)]`: `lower` is the only production builder, and the
    /// crate's integration tests need it to build the expected model of the
    /// §20 R8 parity oracle field by field.
    #[doc(hidden)]
    pub fn new(
        name: ProxyName,
        protocol: Protocol,
        input: BTreeMap<String, String>,
        output: BTreeMap<String, String>,
    ) -> Self {
        Self {
            name,
            protocol,
            input,
            output,
        }
    }

    /// The proxy's name, as used by grants.
    pub fn name(&self) -> &ProxyName {
        &self.name
    }

    /// The protocol the proxy speaks.
    pub fn protocol(&self) -> Protocol {
        self.protocol
    }

    /// Input slots mapped to the environment variables that hold them, raw
    /// (§5.1).
    pub fn input(&self) -> &BTreeMap<String, String> {
        &self.input
    }

    /// Environment variable names mapped to output templates, raw (§5.1).
    ///
    /// Empty when the protocol's default outputs apply.
    pub fn output(&self) -> &BTreeMap<String, String> {
        &self.output
    }
}
