//! What an entrypoint resolved to (§8.1 `runtime`): the `php` library, the
//! `python` interpreter, the `node` binary, or nothing at all for static mounts.

/// Which entrypoint a boot resolved, and therefore which fields its `runtime`
/// line carries (§8.1 `runtime`).
///
/// A closed set: the four words `docs/reference/log-events.md` freezes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RuntimeEntrypoint {
    /// `entrypoint php`: one embedded `libphp` front controller.
    Php,
    /// `entrypoint python`: the WSGI callable a view forwards to.
    Python,
    /// `entrypoint node`: the `node` binary that runs the view's handler.
    Node,
    /// Static mounts and nothing else: no language runtime is loaded.
    Static,
}

impl RuntimeEntrypoint {
    /// The name used in the JSON stream, and the first word of the pretty line.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Php => "php",
            Self::Python => "python",
            Self::Node => "node",
            Self::Static => "static",
        }
    }
}

/// What an `entrypoint php` resolved to (§8.1 `runtime`).
///
/// `libphp` is the host library the workers `dlopen`, which is public
/// knowledge; the internal shim that carries the SAPI is never part of it.
/// `php_ini` is the file PHP actually opened — `None` when it opened none, so
/// a host running on PHP's built-in defaults says so instead of naming a path
/// nobody read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhpRuntime {
    pub(crate) version: String,
    pub(crate) libphp: String,
    pub(crate) php_ini: Option<String>,
}

impl PhpRuntime {
    /// The PHP version the library reports, e.g. `"8.5.4"`.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The resolved `libphp` the workers load.
    pub fn libphp(&self) -> &str {
        &self.libphp
    }

    /// The `php.ini` PHP opened, or `None` when it opened none.
    pub fn php_ini(&self) -> Option<&str> {
        self.php_ini.as_deref()
    }
}

/// What an `entrypoint python` resolved to (§8.1 `runtime`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PythonRuntime {
    pub(crate) version: String,
    pub(crate) environment: String,
}

impl PythonRuntime {
    /// The interpreter's version, e.g. `"3.14.0"`.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The environment it serves from: `VIRTUAL_ENV` when set, else
    /// `sys.prefix`.
    pub fn environment(&self) -> &str {
        &self.environment
    }
}

/// What an `entrypoint node` resolved to (§8.1 `runtime`, `ADR-0018` §4).
///
/// `binary` is the `node` executable the gate probed, with every link followed,
/// and `version` is what `node --version` printed without its `v`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeRuntime {
    pub(crate) version: String,
    pub(crate) binary: String,
}

impl NodeRuntime {
    /// The Node version, e.g. `"22.11.0"`.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The `node` executable the view runs.
    pub fn binary(&self) -> &str {
        &self.binary
    }
}

/// What the entrypoint resolved to, at boot and after a change that alters it
/// (§8.1 `runtime`).
///
/// The variant *is* the field set: a row that does not list a field cannot
/// carry it, so a `python` line can never grow a `libphp` and a `static` line
/// can never carry a version. That is the frozen table expressed as a type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Runtime {
    /// `entrypoint php` resolved a library.
    Php(PhpRuntime),
    /// `entrypoint python` resolved an interpreter.
    Python(PythonRuntime),
    /// `entrypoint node` resolved a `node` binary.
    Node(NodeRuntime),
    /// Static mounts only: no language runtime is loaded.
    Static,
}

impl Runtime {
    /// A resolved `entrypoint php`.
    pub fn php(
        version: impl Into<String>,
        libphp: impl Into<String>,
        php_ini: Option<String>,
    ) -> Self {
        Self::Php(PhpRuntime {
            version: version.into(),
            libphp: libphp.into(),
            php_ini,
        })
    }

    /// A resolved `entrypoint python`.
    pub fn python(version: impl Into<String>, environment: impl Into<String>) -> Self {
        Self::Python(PythonRuntime {
            version: version.into(),
            environment: environment.into(),
        })
    }

    /// A resolved `entrypoint node`.
    pub fn node(version: impl Into<String>, binary: impl Into<String>) -> Self {
        Self::Node(NodeRuntime {
            version: version.into(),
            binary: binary.into(),
        })
    }

    /// Which entrypoint this line reports.
    pub fn entrypoint(&self) -> RuntimeEntrypoint {
        match self {
            Self::Php(_) => RuntimeEntrypoint::Php,
            Self::Python(_) => RuntimeEntrypoint::Python,
            Self::Node(_) => RuntimeEntrypoint::Node,
            Self::Static => RuntimeEntrypoint::Static,
        }
    }
}
