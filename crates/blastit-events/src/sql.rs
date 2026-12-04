//! The `sql.denied` record: a statement the database proxy refused, carried in
//! its normalised form with every parameter value left out.

/// What kind of statement the database proxy refused.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum SqlKind {
    /// A query (`SELECT`, `INSERT`, …).
    Query,
    /// A statement that could not be parsed at all.
    Parse,
    /// A function call.
    FunctionCall,
    /// A `COPY` statement.
    Copy,
    /// Anything else, by its protocol-reported name. New kinds arrive here
    /// without changing the crate's version.
    Other(String),
}

impl SqlKind {
    /// The name used in the JSON stream.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Query => "query",
            Self::Parse => "parse",
            Self::FunctionCall => "function_call",
            Self::Copy => "copy",
            Self::Other(name) => name,
        }
    }
}

/// A statement the database proxy refused (§8.1 `sql.denied`).
///
/// `sql` is the normalised statement text, with every parameter left as the
/// placeholder `$?` and the statement's shape normalised with it
/// (ARCHITECTURE.md §6): a list of parameters is `IN ($?, ...)` and a run of
/// identical `VALUES` rows is `(row), ...`. Parameter values are never logged
/// (§8.1), and the type has no field for them.
#[derive(Debug, Clone, PartialEq)]
pub struct SqlDenied {
    pub(crate) pid: u32,
    pub(crate) proxy: String,
    pub(crate) kind: SqlKind,
    /// Why the policy refused the statement (D7): `select on
    /// auth_user.password not granted`, `the statement is not granted`. The
    /// empty string when the refusal has no reason of its own.
    pub(crate) reason: String,
    pub(crate) sql: String,
    pub(crate) sqlstate: String,
    pub(crate) in_transaction: bool,
}

impl SqlDenied {
    /// A denial record.
    ///
    /// **`sql` is the caller's contract**: the normalised statement text, the
    /// same one the proxy matched against its allowlist, with every parameter
    /// left as the placeholder `$?` — a parameter list is `IN ($?, ...)`, a run
    /// of identical rows is `(row), ...`. Parameter *values* are never logged
    /// (§8.1), so a caller that has only the interpolated statement must send
    /// the parameterised form instead — this crate cannot undo an
    /// interpolation that has already happened.
    pub fn new(
        pid: u32,
        proxy: impl Into<String>,
        kind: SqlKind,
        sql: impl Into<String>,
        sqlstate: impl Into<String>,
        in_transaction: bool,
    ) -> Self {
        Self {
            pid,
            proxy: proxy.into(),
            kind,
            reason: String::new(),
            sql: sql.into(),
            sqlstate: sqlstate.into(),
            in_transaction,
        }
    }

    /// The same record with the policy's reason for the refusal (D7).
    ///
    /// The reason names what is missing — `select on auth_user.password not
    /// granted`, `the function pg_read_file is not granted` — so the person
    /// reading the log knows what to add. It never carries a parameter value:
    /// values are not part of a policy check at all (§8.1).
    #[must_use]
    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = reason.into();
        self
    }

    /// Why the policy refused the statement, empty when it said nothing.
    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// The view process that ran the statement.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// The proxy name from the manifest.
    pub fn proxy(&self) -> &str {
        &self.proxy
    }

    /// What kind of statement it was.
    pub fn kind(&self) -> &SqlKind {
        &self.kind
    }

    /// The normalised statement, with every parameter left as `$?`.
    pub fn sql(&self) -> &str {
        &self.sql
    }

    /// The SQLSTATE the view received, for example `42501`.
    pub fn sqlstate(&self) -> &str {
        &self.sqlstate
    }

    /// Whether a transaction was open when the statement arrived.
    pub fn in_transaction(&self) -> bool {
        self.in_transaction
    }
}
