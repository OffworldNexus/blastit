//! The adoption document a reload's replacement image is started with (§4.6
//! step 6): read from its pipe, size-bounded and shape-checked, before any
//! descriptor it names is trusted.

use std::io::Read;
use std::os::fd::{FromRawFd, RawFd};

use super::{AdoptedComponent, Adoption, open};

/// The adoption document's size bound (§4.6 step 6).
pub(super) const MAX_ADOPTION_DOCUMENT: usize = 4096;

/// One integer member of a component object.
pub(super) fn member(value: &serde_json::Value, key: &str, name: &str) -> Result<RawFd, String> {
    value
        .get(name)
        .ok_or_else(|| format!("adoption document: `{key}` has no `{name}`"))
        .and_then(|value| number(value, name))
}

/// One descriptor number from a JSON value.
pub(super) fn number(value: &serde_json::Value, name: &str) -> Result<RawFd, String> {
    let raw = value
        .as_u64()
        .filter(|raw| i32::try_from(*raw).is_ok())
        .ok_or_else(|| format!("adoption document: `{name}` is not a descriptor number"))?;
    i32::try_from(raw).map_err(|_| format!("adoption document: `{name}` is not a descriptor"))
}

/// Refuses a document that names a Python descriptor, in a build with no
/// interpreter to verify one with.
///
/// The pair is verified and held only by a build that links the interpreter
/// (`adopt_py_fds`). Here it would be read and then dropped, so the document is
/// refused rather than half-adopted.
#[cfg(not(feature = "python"))]
fn refuse_python_keys(object: &serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    for key in ["py_lib", "py_shim"] {
        if object.contains_key(key) {
            return Err(format!(
                "adoption document: `{key}` names a Python descriptor, and this build has no \
                 python support"
            ));
        }
    }
    Ok(())
}

impl Adoption {
    /// Reads and validates the document on `fd`.
    ///
    /// # Errors
    ///
    /// One sentence for the boot: a size, a JSON, a shape or an open-descriptor
    /// refusal.
    pub(crate) fn read(fd: RawFd) -> Result<Self, String> {
        // SAFETY: `exec_cycle` cleared `FD_CLOEXEC` on exactly this descriptor
        // and handed it over; this image is its only owner.
        let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|err| format!("adoption document: {err}"))?;
        drop(file);
        if bytes.len() > MAX_ADOPTION_DOCUMENT {
            return Err(format!(
                "the adoption document is {} bytes, more than the {MAX_ADOPTION_DOCUMENT}-byte limit",
                bytes.len()
            ));
        }
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|err| format!("adoption document: {err}"))?;
        let object = value
            .as_object()
            .ok_or_else(|| "adoption document: the document is not an object".to_string())?;
        for key in object.keys() {
            if !matches!(
                key.as_str(),
                "version" | "http" | "dbproxy" | "chan" | "learn" | "policy" | "py_lib" | "py_shim"
            ) {
                return Err(format!("adoption document: unknown key `{key}`"));
            }
        }
        #[cfg(not(feature = "python"))]
        refuse_python_keys(object)?;
        if object.get("version").and_then(serde_json::Value::as_u64) != Some(1) {
            return Err("adoption document: `version` must be 1".to_string());
        }
        let component = |key: &str| -> Result<AdoptedComponent, String> {
            let value = object
                .get(key)
                .ok_or_else(|| format!("adoption document: missing `{key}`"))?;
            let component = AdoptedComponent {
                pid: member(value, key, "pid")?,
                stdout: member(value, key, "stdout")?,
                stderr: member(value, key, "stderr")?,
                events: member(value, key, "events")?,
            };
            for fd in [component.stdout, component.stderr, component.events] {
                open(fd).map_err(|err| format!("adoption document: `{key}`: {err}"))?;
            }
            Ok(component)
        };
        let http = component("http")?;
        let dbproxy = match object.contains_key("dbproxy") {
            true => Some(component("dbproxy")?),
            false => None,
        };
        let chan: RawFd = object
            .get("chan")
            .ok_or_else(|| "adoption document: missing `chan`".to_string())
            .and_then(|value| number(value, "chan"))?;
        open(chan).map_err(|err| format!("adoption document: `chan`: {err}"))?;
        let learn = match object.get("learn") {
            Some(value) => {
                let obs = member(value, "learn", "obs")?;
                open(obs).map_err(|err| format!("adoption document: `learn.obs`: {err}"))?;
                let ctl = match value.get("ctl") {
                    Some(ctl) => {
                        let ctl = number(ctl, "learn.ctl")?;
                        open(ctl)
                            .map_err(|err| format!("adoption document: `learn.ctl`: {err}"))?;
                        Some(ctl)
                    }
                    None => None,
                };
                Some((obs, ctl))
            }
            None => None,
        };
        let policy = match object.get("policy") {
            Some(value) => {
                let fd = number(value, "policy")?;
                open(fd).map_err(|err| format!("adoption document: `policy`: {err}"))?;
                Some(fd)
            }
            None => None,
        };
        let py_fds = match (object.get("py_lib"), object.get("py_shim")) {
            (None, None) => None,
            (Some(lib), Some(shim)) => {
                let lib = number(lib, "py_lib")?;
                let shim = number(shim, "py_shim")?;
                open(lib).map_err(|err| format!("adoption document: `py_lib`: {err}"))?;
                open(shim).map_err(|err| format!("adoption document: `py_shim`: {err}"))?;
                Some((lib, shim))
            }
            _ => {
                return Err("adoption document: `py_lib` and `py_shim` come together".to_string());
            }
        };
        Ok(Self {
            http,
            dbproxy,
            chan,
            learn,
            policy,
            py_fds,
        })
    }
}

#[cfg(all(test, not(feature = "python")))]
mod tests {
    use std::io::Write;
    use std::os::fd::IntoRawFd;

    use super::super::Adoption;

    /// A build with no interpreter refuses a document that names a Python
    /// descriptor, and the refusal names the key.
    #[test]
    fn a_python_descriptor_is_refused_without_python_support() {
        for key in ["py_lib", "py_shim"] {
            let Ok((read, write)) = blastit_sys::pipe() else {
                panic!("a pipe for the adoption document");
            };
            let document = format!("{{\"version\":1,\"{key}\":3}}");
            let mut file = std::fs::File::from(write);
            file.write_all(document.as_bytes())
                .unwrap_or_else(|err| panic!("writing the adoption document: {err}"));
            drop(file);
            let Err(err) = Adoption::read(read.into_raw_fd()) else {
                panic!("a `{key}` document was adopted by a build with no python support");
            };
            assert!(
                err.contains(key) && err.contains("no python support"),
                "the refusal names the key and the build: {err}"
            );
        }
    }
}
