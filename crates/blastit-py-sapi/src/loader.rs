#![allow(unsafe_code)]

//! The one module that `dlopen`s `libpython` and a per-minor shim (design §2.4).
//!
//! The crate root says `deny(unsafe_code)`; this module and [`crate::abi`] are
//! the whole hand-off to C.
//!
//! # The gate, then the load
//!
//! [`gate_libpython`] runs **before** anything is loaded: it reads the pinned
//! descriptor through `/proc/self/fd/<fd>` with [`blastit_sys::elf`], refuses a
//! `libpython` whose `DT_SONAME` looks like a free-threaded object (`*t.so*`),
//! and refuses one that does not **define** `Py_InitializeEx`,
//! `PyGILState_Ensure` and `PyOS_BeforeFork` (an import of the name is not an
//! export). Stage 0 can therefore answer "can this host serve a Python view?"
//! without mapping an interpreter.
//!
//! [`LoadedPy::load`] then loads `libpython` with `RTLD_NOW | RTLD_GLOBAL` (the
//! shim's undefined `Py_*` symbols resolve against it) and the shim with
//! `RTLD_NOW | RTLD_LOCAL`, resolves `blastit_py_abi_v1()`, and checks that the
//! vtable's [`ABI_VERSION`] and `py_minor` are the ones this boot resolved.
//! Every failure is a value: `dlerror()` is read once, and nothing here unwraps.
//!
//! Refusals name the **source** path (what stage 0 opened), never the
//! `/proc/self/fd/<n>` spelling the load itself uses.

use core::ffi::{c_char, c_int, c_void};
use std::ffi::{CStr, CString};
use std::fmt;
use std::fs::File;
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};

use blastit_sys::elf::{Elf, ElfError, MAX_TABLE_BYTES};
use blastit_sys::pin::SharedObject;

use crate::abi::{
    ABI_VERSION, BlastitPyVtableV1, PyBufV1, PyForkHooks, PyRuntime, PyZygote, dotted_py_minor,
};
use crate::discovery::install_minor;

/// `RTLD_NOW` (`dlfcn.h`): every undefined symbol must resolve now.
const RTLD_NOW: c_int = 2;
/// `RTLD_GLOBAL` (`dlfcn.h`): the shim resolves its `Py_*` symbols here.
const RTLD_GLOBAL: c_int = 0x100;
/// `RTLD_LOCAL` (`dlfcn.h`): the shim's symbols stay private.
const RTLD_LOCAL: c_int = 0;

/// `DT_SONAME` (`elf.h`): the dynamic entry naming this object.
const DT_SONAME: u64 = 14;

/// The entry points a `libpython` this build can serve a view from must export.
pub const REQUIRED_SYMBOLS: [&str; 3] = ["Py_InitializeEx", "PyGILState_Ensure", "PyOS_BeforeFork"];

// glibc >= 2.34 folds `libdl` into libc; on the oldest target (glibc 2.28) it is
// already a `DT_NEEDED` of every glibc image, so plain `extern` declarations
// resolve without a `#[link]`.
unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
    fn dlerror() -> *mut c_char;
}

/// Why a library or shim was refused. Every variant is a boot sentence.
#[derive(Debug)]
#[non_exhaustive]
pub enum LoadError {
    /// The pinned descriptor could not be read.
    Unreadable {
        /// The path stage 0 opened.
        path: PathBuf,
        /// The kernel's own message.
        detail: String,
    },
    /// The object is not an ELF this build can read.
    NotAnElf {
        /// The path stage 0 opened.
        path: PathBuf,
        /// The bounds-checked reader's refusal.
        detail: String,
    },
    /// `dlopen` of `libpython` failed.
    NotALibrary {
        /// The path stage 0 opened.
        path: PathBuf,
        /// `dlerror()`'s message.
        detail: String,
        /// The CPython minor the boot discovered.
        py_minor: u32,
    },
    /// `libpython` loaded but the shim did not (wrong minor, wrong arch, or the
    /// shim's `Py_*` symbols did not resolve).
    ShimRefused {
        /// The shim stage 0 opened.
        path: PathBuf,
        /// `dlerror()`'s message.
        detail: String,
    },
    /// A symbol this crate resolves is absent from the image.
    MissingSymbol {
        /// The symbol's name.
        name: String,
        /// `dlerror()`'s message.
        detail: String,
    },
    /// The symbol gate did not find every required entry point.
    MissingSymbols {
        /// The path stage 0 opened.
        path: PathBuf,
        /// The names the loader does not resolve to a definition in the object. A name
        /// that is listed but unreachable or unusable counts as missing.
        missing: Vec<String>,
        /// The CPython minor the boot discovered.
        py_minor: u32,
    },
    /// `DT_SONAME` names a free-threaded CPython (`*t.so*`).
    ///
    /// Headless: the caller is the one that knows the boot's verb and prefixes
    /// `blastit <cmd>: ` once (a wheel's stage 0 and stage 1 both do).
    FreeThreaded {
        /// The command the boot asked as (`dev`, `check`, `serve`), for a caller
        /// that wants to name it in its own sentence.
        command: String,
        /// The interpreter the boot resolved — never the library path.
        interpreter: PathBuf,
        /// The SONAME that was read.
        soname: String,
    },
    /// `blastit_py_abi_v1()` returned NULL.
    NullVtable,
    /// The shim speaks another [`ABI_VERSION`].
    AbiVersion {
        /// What `abi_version()` reported.
        found: u32,
        /// The shim that spoke it.
        path: PathBuf,
    },
    /// The shim was built for another CPython minor than the boot discovered.
    MinorMismatch {
        /// The shim that was built for it.
        path: PathBuf,
        /// What `py_minor()` reported.
        shim: u32,
        /// What the boot's discovery resolved.
        expected: u32,
    },
    /// A path or name holds a NUL, so it cannot be a C string.
    Nul {
        /// What held the byte.
        what: &'static str,
    },
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable { path, detail } => {
                write!(f, "{}: cannot be read ({detail})", path.display())
            }
            Self::NotAnElf { path, detail } => write!(
                f,
                "{} is not an ELF object this build can inspect ({detail})",
                path.display()
            ),
            Self::NotALibrary {
                path,
                detail,
                py_minor,
            } => {
                let minor = dotted_py_minor(*py_minor);
                write!(
                    f,
                    "{} is not a usable CPython library: {detail} (install the shared libpython \
                     for CPython {minor}: apt install libpython{minor})",
                    path.display()
                )
            }
            Self::ShimRefused { path, detail } => write!(
                f,
                "the shim {} did not load: {detail} (it must be the build for this CPython minor \
                 and must be opened after libpython)",
                path.display()
            ),
            Self::MissingSymbol { name, detail } => {
                write!(f, "the loaded images have no `{name}`: {detail}")
            }
            Self::MissingSymbols {
                path,
                missing,
                py_minor,
            } => {
                let minor = dotted_py_minor(*py_minor);
                let quoted = missing
                    .iter()
                    .map(|name| format!("`{name}`"))
                    .collect::<Vec<_>>()
                    .join(", ");
                write!(
                    f,
                    "{} has no definition the loader can bind for {quoted} (a name the file \
                     lists but the loader cannot bind counts as missing); it is not a shared \
                     CPython this build can embed (install the shared libpython for CPython \
                     {minor}: apt install libpython{minor})",
                    path.display()
                )
            }
            Self::FreeThreaded {
                command: _,
                interpreter,
                soname,
            } => write!(
                f,
                "CPython at {} is free-threaded ({soname}) and cannot serve WSGI views; \
                 reinstall it without --free-threaded (uv python install cpython-{minor})",
                interpreter.display(),
                minor = install_minor()
            ),
            Self::NullVtable => {
                f.write_str("blastit_py_abi_v1() returned NULL; this is not a blastit Python shim")
            }
            Self::AbiVersion { found, path } => write!(
                f,
                "the shim {} was built for blastit_py_abi version {found}, but this blastit \
                 speaks version {ABI_VERSION}; install the blastit build that ships this shim",
                path.display()
            ),
            Self::MinorMismatch {
                path,
                shim,
                expected,
            } => {
                let shim = dotted_py_minor(*shim);
                let expected = dotted_py_minor(*expected);
                write!(
                    f,
                    "the shim {} was built for CPython {shim}, but this boot discovered CPython \
                     {expected}; install the shim built for CPython {expected}",
                    path.display()
                )
            }
            Self::Nul { what } => write!(f, "{what} holds a NUL byte"),
        }
    }
}

impl std::error::Error for LoadError {}

/// One pinned descriptor and the path it was opened from (design §1.1).
///
/// Stage 1 holds the descriptor stage 0 verified; it never re-opens the object
/// by path. The load reads `/proc/self/fd/<fd>` and every refusal names
/// `source`, the file an operator can find.
#[derive(Clone, Copy)]
pub struct PinnedRef<'a> {
    /// The descriptor this process inherited (still open, `FD_CLOEXEC` set).
    pub fd: RawFd,
    /// The path stage 0 opened it from — what a refusal names.
    pub source: &'a Path,
}

impl PinnedRef<'_> {
    /// `/proc/self/fd/<fd>`, the only name a load uses.
    fn proc_path(self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.fd))
    }
}

/// The symbol and `DT_SONAME` gate of §2.4, over the pinned descriptor: what the loader
/// resolves, read from `PT_DYNAMIC`, never from the section headers.
///
/// `py_minor` is the minor the boot discovered; it only names the package in the
/// refusal (`libpython3.14`). `command` is the boot's verb (`dev`, `check`,
/// `serve`) and `interpreter` the interpreter it resolved, so a refusal reads as
/// one sentence an operator can act on and never repeats the library path as if
/// it were the cause.
///
/// A chain walk that cannot be read for **any** required name fails the whole gate as
/// [`LoadError::NotAnElf`], not as a missing name: the gate cannot say whether the loader
/// would resolve that name, so it refuses the object rather than count the name missing
/// (fail closed).
///
/// # Errors
///
/// [`LoadError::Unreadable`], [`LoadError::NotAnElf`],
/// [`LoadError::FreeThreaded`] and [`LoadError::MissingSymbols`].
pub fn gate_libpython(
    object: &SharedObject,
    py_minor: u32,
    command: &str,
    interpreter: &Path,
) -> Result<(), LoadError> {
    gate_pinned(
        PinnedRef {
            fd: object.as_raw_fd(),
            source: object.source(),
        },
        py_minor,
        command,
        interpreter,
    )
}

/// [`gate_libpython`] over a descriptor stage 1 already holds.
///
/// # Errors
///
/// As [`gate_libpython`].
pub fn gate_pinned(
    object: PinnedRef<'_>,
    py_minor: u32,
    command: &str,
    interpreter: &Path,
) -> Result<(), LoadError> {
    let source = object.source.to_path_buf();
    let file = File::open(object.proc_path()).map_err(|err| LoadError::Unreadable {
        path: source.clone(),
        detail: err.to_string(),
    })?;
    let mut elf = Elf::parse(file).map_err(|err| not_an_elf(&source, &err))?;
    // A libpython with no `PT_DYNAMIC` resolves no symbol at all, so there is nothing
    // to gate and the object is refused, never read as an empty export list.
    let sonames = elf
        .dynamic_strings(DT_SONAME, MAX_TABLE_BYTES)
        .map_err(|err| not_an_elf(&source, &err))?;
    if let Some(soname) = sonames.into_iter().find(|soname| soname.contains("t.so")) {
        return Err(LoadError::FreeThreaded {
            command: command.to_owned(),
            interpreter: interpreter.to_path_buf(),
            soname,
        });
    }
    // What the loader resolves, not what the table lists: a name the hash chains never
    // reach, or one defined at an address the loader does not map, is missing here too.
    let mut missing = Vec::new();
    for name in REQUIRED_SYMBOLS {
        let resolved = elf
            .resolve(name, MAX_TABLE_BYTES)
            .map_err(|err| not_an_elf(&source, &err))?;
        if resolved.is_none() {
            missing.push(name.to_owned());
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(LoadError::MissingSymbols {
            path: source,
            missing,
            py_minor,
        })
    }
}

/// One `dlopen`ed shared object, closed when dropped.
pub struct Opened {
    handle: *mut c_void,
    path: PathBuf,
}

impl Opened {
    /// `dlopen`s the object's `/proc/self/fd/<fd>` name.
    ///
    /// `global` is `true` for `libpython` (the shim resolves `Py_*` against it)
    /// and `false` for the shim. The stored `path` is the **source** path, so a
    /// refusal names a file an operator can find.
    ///
    /// # Errors
    ///
    /// [`LoadError::NotALibrary`] when `dlopen` fails, [`LoadError::Nul`] when
    /// the path cannot be a C string.
    pub fn open(object: &SharedObject, global: bool, py_minor: u32) -> Result<Self, LoadError> {
        let load_path = object.path();
        let path = object.source().to_path_buf();
        let name =
            CString::new(load_path.to_string_lossy().as_bytes()).map_err(|_| LoadError::Nul {
                what: "the shared-object path",
            })?;
        let flags = RTLD_NOW | if global { RTLD_GLOBAL } else { RTLD_LOCAL };
        // SAFETY: `name` is NUL-terminated and outlives the call.
        let handle = unsafe { dlopen(name.as_ptr(), flags) };
        if handle.is_null() {
            return Err(LoadError::NotALibrary {
                path,
                detail: dl_error(),
                py_minor,
            });
        }
        Ok(Self { handle, path })
    }

    /// `dlopen`s `/proc/self/fd/<fd>` for an object stage 1 already holds.
    ///
    /// # Errors
    ///
    /// [`LoadError::NotALibrary`] when `dlopen` fails, [`LoadError::Nul`] when
    /// the name cannot be a C string.
    pub fn open_pinned(
        object: PinnedRef<'_>,
        global: bool,
        py_minor: u32,
    ) -> Result<Self, LoadError> {
        let path = object.source.to_path_buf();
        let proc_name = object.proc_path();
        let proc_spelling = proc_name.to_string_lossy().into_owned();
        let name = CString::new(proc_spelling.as_bytes()).map_err(|_| LoadError::Nul {
            what: "the shared-object path",
        })?;
        let flags = RTLD_NOW | if global { RTLD_GLOBAL } else { RTLD_LOCAL };
        // SAFETY: `name` is NUL-terminated and outlives the call.
        let handle = unsafe { dlopen(name.as_ptr(), flags) };
        if handle.is_null() {
            // glibc echoes the name it was given, and that name is this
            // process's own descriptor spelling: report the file the operator
            // can find instead (`from_shim` copies this `detail` verbatim, so
            // one substitution covers both refusals).
            let detail = dl_error().replace(&proc_spelling, &path.display().to_string());
            return Err(LoadError::NotALibrary {
                path,
                detail,
                py_minor,
            });
        }
        Ok(Self { handle, path })
    }

    /// The source path this object was loaded from.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The raw `dlopen` handle, for a caller resolving its own symbols.
    #[must_use]
    pub fn handle(&self) -> *mut c_void {
        self.handle
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        // SAFETY: `handle` came from a successful `dlopen` and is closed once.
        unsafe { dlclose(self.handle) };
    }
}

/// A loaded `libpython` + shim pair with the frozen vtable resolved.
///
/// `Embed` (the universal binary) owns both objects; `Hosted` (a wheel whose
/// CPython is already live) owns the shim alone — there is nothing to load and
/// nothing to gate, and `init_paths` is never called (design §1.2.1 item 1).
pub struct LoadedPy {
    // Declared before `_libpython` so the shim is closed first: its PLT bound
    // every `Py_*` call against the library's image.
    shim: Opened,
    _libpython: Option<Opened>,
    vtable: *const BlastitPyVtableV1,
}

impl LoadedPy {
    /// Loads `libpython` and then `shim`, and checks the ABI and the minor.
    ///
    /// # Errors
    ///
    /// Everything [`Opened::open`] refuses, plus [`LoadError::NullVtable`],
    /// [`LoadError::AbiVersion`] and [`LoadError::MinorMismatch`].
    pub fn load(
        libpython: &SharedObject,
        shim: &SharedObject,
        py_minor: u32,
    ) -> Result<Self, LoadError> {
        Self::load_pinned(
            PinnedRef {
                fd: libpython.as_raw_fd(),
                source: libpython.source(),
            },
            PinnedRef {
                fd: shim.as_raw_fd(),
                source: shim.source(),
            },
            py_minor,
        )
    }

    /// [`LoadedPy::load`] over the two descriptors stage 1 already holds.
    ///
    /// `libpython` is `RTLD_NOW | RTLD_GLOBAL`, then `shim` is
    /// `RTLD_NOW | RTLD_LOCAL` — the documented order (design §1.2.1).
    ///
    /// # Errors
    ///
    /// As [`LoadedPy::load`].
    pub fn load_pinned(
        libpython: PinnedRef<'_>,
        shim: PinnedRef<'_>,
        py_minor: u32,
    ) -> Result<Self, LoadError> {
        let library = Opened::open_pinned(libpython, true, py_minor)?;
        Self::from_shim(shim, Some(library), py_minor)
    }

    /// Resolves `blastit_py_abi_v1` out of a freshly opened shim and checks it.
    fn from_shim(
        shim: PinnedRef<'_>,
        library: Option<Opened>,
        py_minor: u32,
    ) -> Result<Self, LoadError> {
        let shim = Opened::open_pinned(shim, false, py_minor).map_err(|err| match err {
            LoadError::NotALibrary { path, detail, .. } => LoadError::ShimRefused { path, detail },
            other => other,
        })?;
        // SAFETY: `shim` is a live handle and the name is a `c"…"` literal.
        let pointer = unsafe { dlsym(shim.handle(), c"blastit_py_abi_v1".as_ptr()) };
        if pointer.is_null() {
            return Err(LoadError::MissingSymbol {
                name: "blastit_py_abi_v1".to_owned(),
                detail: dl_error(),
            });
        }
        // SAFETY: the shim's own export, whose signature `abi` freezes.
        let entry: extern "C" fn() -> *const BlastitPyVtableV1 = unsafe {
            core::mem::transmute::<*mut c_void, extern "C" fn() -> *const BlastitPyVtableV1>(
                pointer,
            )
        };
        let vtable = entry();
        if vtable.is_null() {
            return Err(LoadError::NullVtable);
        }
        // SAFETY: non-null, and the vtable is static for the process's lifetime.
        let table = unsafe { &*vtable };
        let abi = (table.abi_version)();
        if abi != ABI_VERSION {
            return Err(LoadError::AbiVersion {
                found: abi,
                path: shim.path().to_path_buf(),
            });
        }
        let reported = (table.py_minor)();
        if reported != py_minor {
            return Err(LoadError::MinorMismatch {
                path: shim.path().to_path_buf(),
                shim: reported,
                expected: py_minor,
            });
        }
        Ok(Self {
            shim,
            _libpython: library,
            vtable,
        })
    }

    /// The composition root's one handle on this shim (design §1.2.1 item 2).
    ///
    /// Carries the loader's lifetime, so a `PyRuntime` cannot outlive the
    /// `dlopen` it points into.
    #[must_use]
    pub fn runtime<'a>(&'a self, zygote: PyZygote) -> PyRuntime<'a> {
        PyRuntime {
            zygote,
            hooks: self.hooks(),
            vtable: self.vtable(),
        }
    }

    /// The frozen vtable this shim exported.
    #[must_use]
    pub fn vtable(&self) -> &BlastitPyVtableV1 {
        // SAFETY: `load` proved the pointer non-null and static.
        unsafe { &*self.vtable }
    }

    /// The three fork hooks, borrowed from this loader (§1.2).
    ///
    /// The returned `Copy` value carries `self`'s lifetime, so it cannot outlive
    /// the `dlopen` handle it points into.
    #[must_use]
    pub fn hooks(&self) -> PyForkHooks<'_> {
        let table = self.vtable();
        PyForkHooks::of(
            self,
            table.before_fork,
            table.after_fork_parent,
            table.after_fork_child,
        )
    }

    /// The shim's CPython minor, already checked against the discovery.
    #[must_use]
    pub fn py_minor(&self) -> u32 {
        (self.vtable().py_minor)()
    }

    /// The shim's source path, for a caller's refusal sentences.
    #[must_use]
    pub fn shim_path(&self) -> &Path {
        self.shim.path()
    }
}

/// The last `dlerror()` message, or a placeholder when there is none.
fn dl_error() -> String {
    // SAFETY: `dlerror()` returns a NUL-terminated string owned by libdl, valid
    // until the next dl* call on this thread; it is copied immediately.
    let raw = unsafe { dlerror() };
    if raw.is_null() {
        return "no dlerror() message".to_owned();
    }
    // SAFETY: a non-null `dlerror()` result is NUL-terminated.
    unsafe { CStr::from_ptr(raw) }
        .to_string_lossy()
        .into_owned()
}

/// The ELF reader's refusal, in this module's sentence, naming the source path.
fn not_an_elf(path: &Path, err: &ElfError) -> LoadError {
    LoadError::NotAnElf {
        path: path.to_path_buf(),
        detail: err.to_string(),
    }
}

/// Copies one [`PyBufV1`] slot out and reclaims it through the shim's `free_buf`.
///
/// A slot the shim never wrote is null and is only handed back to `free_buf`
/// (which ignores it). A slot whose length exceeds its capacity is refused
/// without being read: this crate would rather drop an answer than read outside
/// an allocation.
///
/// It lives here because it is the crate's **one** `from_raw_parts`: design §1.1
/// allows `unsafe` in `abi.rs` and `loader.rs` only, so the byte boundary
/// (`boundary.rs`) stays a safe translation layer.
pub(crate) fn take_slot(vtable: &BlastitPyVtableV1, slot: PyBufV1) -> Vec<u8> {
    let bytes = if slot.ptr.is_null() || slot.cap == 0 || slot.len > slot.cap {
        Vec::new()
    } else {
        // SAFETY: the shim wrote `len` initialised bytes at `ptr`, `len <= cap`,
        // and both are this call's own allocation.
        unsafe { core::slice::from_raw_parts(slot.ptr, slot.len) }.to_vec()
    };
    (vtable.free_buf)(slot);
    bytes
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::fs::File;
    use std::os::fd::AsRawFd;
    use std::path::PathBuf;

    use super::*;
    use crate::abi::encode_py_minor;
    use crate::discovery::{
        libpython_directories, libpython_file_names, system_libpython_directories,
    };

    const FILE: usize = 0x1000;

    /// The CPython minors the host-object tests try, newest first.
    const HOST_MINORS: [u32; 4] = [15, 14, 13, 12];
    const REQUIRED: [&str; 3] = ["Py_InitializeEx", "PyGILState_Ensure", "PyOS_BeforeFork"];

    /// A scratch object that is removed when the test ends.
    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// A little-endian ELF64 image written the way a linker lays one out: a
    /// `PT_DYNAMIC` whose `DT_SYMTAB`/`DT_STRTAB`/`DT_HASH` name `dynamic` (every name
    /// defined) when `Some`, and a section table whose `.dynsym` names `sections`
    /// when `Some`.
    fn elf64(dynamic: Option<&[&str]>, sections: Option<&[&str]>) -> Vec<u8> {
        let mut file = vec![0_u8; FILE];
        let mut phdrs = Vec::new();
        if let Some(names) = dynamic {
            let (table, strtab) = dynsym(names);
            let strtab_at = 0x300 + table.len();
            let mut array = Vec::new();
            for (tag, value) in [
                (6_u64, 0x300_u64),
                (5, strtab_at as u64),
                (10, strtab.len() as u64),
                (4, 0x280),
                (0, 0),
            ] {
                array.extend(tag.to_le_bytes());
                array.extend(value.to_le_bytes());
            }
            let hash = sysv(names.len() + 1);
            file[0x200..0x200 + array.len()].copy_from_slice(&array);
            file[0x280..0x280 + hash.len()].copy_from_slice(&hash);
            file[0x300..0x300 + table.len()].copy_from_slice(&table);
            file[strtab_at..strtab_at + strtab.len()].copy_from_slice(&strtab);
            phdrs.push(phdr(1, 0, FILE as u64));
            phdrs.push(phdr(2, 0x200, array.len() as u64));
        }
        let mut shdrs = Vec::new();
        if let Some(names) = sections {
            let (table, strtab) = dynsym(names);
            file[0x800..0x800 + strtab.len()].copy_from_slice(&strtab);
            file[0x900..0x900 + table.len()].copy_from_slice(&table);
            shdrs.push(vec![0_u8; 64]);
            shdrs.push(shdr(3, 0x800, strtab.len() as u64, 0, 0));
            shdrs.push(shdr(11, 0x900, table.len() as u64, 1, 24));
        }
        let shoff = file.len();
        let mut head = vec![0_u8; 64];
        head[..4].copy_from_slice(b"\x7fELF");
        head[4] = 2;
        head[5] = 1;
        head[6] = 1;
        head[0x10..0x12].copy_from_slice(&3_u16.to_le_bytes());
        head[0x12..0x14].copy_from_slice(&62_u16.to_le_bytes());
        head[0x14..0x18].copy_from_slice(&1_u32.to_le_bytes());
        head[0x20..0x28].copy_from_slice(&64_u64.to_le_bytes());
        if !shdrs.is_empty() {
            head[0x28..0x30].copy_from_slice(&(shoff as u64).to_le_bytes());
        }
        head[0x34..0x36].copy_from_slice(&64_u16.to_le_bytes());
        head[0x36..0x38].copy_from_slice(&56_u16.to_le_bytes());
        head[0x38..0x3a].copy_from_slice(&(phdrs.len() as u16).to_le_bytes());
        head[0x3a..0x3c].copy_from_slice(&64_u16.to_le_bytes());
        head[0x3c..0x3e].copy_from_slice(&(shdrs.len() as u16).to_le_bytes());
        file[..64].copy_from_slice(&head);
        for (index, phdr) in phdrs.iter().enumerate() {
            let at = 64 + index * 56;
            file[at..at + 56].copy_from_slice(phdr);
        }
        if !shdrs.is_empty() {
            file.resize(shoff + shdrs.len() * 64, 0);
            for (index, shdr) in shdrs.iter().enumerate() {
                let at = shoff + index * 64;
                file[at..at + 64].copy_from_slice(shdr);
            }
        }
        file
    }

    /// The null symbol and `names` (defined) as an ELF64 `.dynsym` and its `.dynstr`.
    fn dynsym(names: &[&str]) -> (Vec<u8>, Vec<u8>) {
        let mut strtab = vec![0_u8];
        let mut table = vec![0_u8; 24];
        for (index, name) in names.iter().enumerate() {
            let at = strtab.len() as u32;
            strtab.extend_from_slice(name.as_bytes());
            strtab.push(0);
            let mut symbol = vec![0_u8; 24];
            symbol[0..4].copy_from_slice(&at.to_le_bytes());
            symbol[4] = 0x12;
            symbol[6..8].copy_from_slice(&1_u16.to_le_bytes());
            symbol[8..16].copy_from_slice(&(0x1000 + 0x10 * index as u64).to_le_bytes());
            symbol[16..24].copy_from_slice(&0x10_u64.to_le_bytes());
            table.extend(symbol);
        }
        (table, strtab)
    }

    /// A one-bucket SysV `.hash` over `count` symbols.
    fn sysv(count: usize) -> Vec<u8> {
        let mut words = vec![1_u32, count as u32, u32::from(count > 1)];
        for index in 0..count {
            let next = if index >= 1 && index + 1 < count {
                index + 1
            } else {
                0
            };
            words.push(next as u32);
        }
        words.iter().flat_map(|word| word.to_le_bytes()).collect()
    }

    /// `DT_GNU_HASH`, the tag the loader searches a GNU table under.
    const DT_GNU_HASH: u64 = 0x6fff_fef5;

    /// `DT_VERSYM`: the table of one version index per dynamic symbol.
    const DT_VERSYM: u64 = 0x6fff_fff0;

    /// One dynamic symbol a test lays out: its name, `st_shndx`, `st_value` and `st_info`.
    type Spec = (&'static str, u16, u64, u8);

    /// `names` as defined `FUNC` symbols at `0x1000 + 0x10 * index`, the layout [`elf64`] writes.
    fn defined_specs(names: &[&'static str]) -> Vec<Spec> {
        names
            .iter()
            .enumerate()
            .map(|(index, name)| (*name, 1, 0x1000 + 0x10 * index as u64, 0x12))
            .collect()
    }

    /// `specs` as an ELF64 `.dynsym` and its `.dynstr`, after the null symbol.
    fn symbol_tables(specs: &[Spec]) -> (Vec<u8>, Vec<u8>) {
        let mut strtab = vec![0_u8];
        let mut table = vec![0_u8; 24];
        for (name, shndx, value, info) in specs {
            let at = strtab.len() as u32;
            strtab.extend_from_slice(name.as_bytes());
            strtab.push(0);
            let mut symbol = vec![0_u8; 24];
            symbol[0..4].copy_from_slice(&at.to_le_bytes());
            symbol[4] = *info;
            symbol[6..8].copy_from_slice(&shndx.to_le_bytes());
            symbol[8..16].copy_from_slice(&value.to_le_bytes());
            symbol[16..24].copy_from_slice(&0x10_u64.to_le_bytes());
            table.extend(symbol);
        }
        (table, strtab)
    }

    /// An ELF64 image whose `PT_DYNAMIC` names `specs` through `hash` (stored at 0x280,
    /// its tag `tag`), with no section table: the symbols and hash the test states.
    fn hashed(specs: &[Spec], tag: u64, hash: &[u8]) -> Vec<u8> {
        hashed_with(specs, tag, hash, None)
    }

    /// [`hashed`] with an optional `DT_VERSYM`: one entry per spec, after the null
    /// symbol's zero entry, placed after the string table.
    fn hashed_with(specs: &[Spec], tag: u64, hash: &[u8], versym: Option<&[u16]>) -> Vec<u8> {
        let (table, strtab) = symbol_tables(specs);
        let strtab_at = 0x300 + table.len();
        let versym_at = (strtab_at + strtab.len()).next_multiple_of(8);
        let mut entries = vec![
            (6_u64, 0x300_u64),
            (5, strtab_at as u64),
            (10, strtab.len() as u64),
            (tag, 0x280),
        ];
        if versym.is_some() {
            entries.push((DT_VERSYM, versym_at as u64));
        }
        entries.push((0, 0));
        let mut array = Vec::new();
        for (entry, value) in entries {
            array.extend(entry.to_le_bytes());
            array.extend(value.to_le_bytes());
        }
        let mut file = vec![0_u8; FILE];
        file[0x200..0x200 + array.len()].copy_from_slice(&array);
        file[0x280..0x280 + hash.len()].copy_from_slice(hash);
        file[0x300..0x300 + table.len()].copy_from_slice(&table);
        file[strtab_at..strtab_at + strtab.len()].copy_from_slice(&strtab);
        if let Some(versym) = versym {
            for (index, entry) in [0_u16].iter().chain(versym).enumerate() {
                let at = versym_at + 2 * index;
                file[at..at + 2].copy_from_slice(&entry.to_le_bytes());
            }
        }
        let mut head = vec![0_u8; 64];
        head[..4].copy_from_slice(b"\x7fELF");
        head[4] = 2;
        head[5] = 1;
        head[6] = 1;
        head[0x10..0x12].copy_from_slice(&3_u16.to_le_bytes());
        head[0x12..0x14].copy_from_slice(&62_u16.to_le_bytes());
        head[0x14..0x18].copy_from_slice(&1_u32.to_le_bytes());
        head[0x20..0x28].copy_from_slice(&64_u64.to_le_bytes());
        head[0x34..0x36].copy_from_slice(&64_u16.to_le_bytes());
        head[0x36..0x38].copy_from_slice(&56_u16.to_le_bytes());
        head[0x38..0x3a].copy_from_slice(&2_u16.to_le_bytes());
        head[0x3a..0x3c].copy_from_slice(&64_u16.to_le_bytes());
        file[..64].copy_from_slice(&head);
        file[64..120].copy_from_slice(&phdr(1, 0, FILE as u64));
        file[120..176].copy_from_slice(&phdr(2, 0x200, array.len() as u64));
        file
    }

    /// A SysV `.hash` with the given `buckets` and `chains`.
    fn sysv_table(buckets: &[u32], chains: &[u32]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for word in [buckets.len() as u32, chains.len() as u32] {
            bytes.extend(word.to_le_bytes());
        }
        for word in buckets.iter().chain(chains) {
            bytes.extend(word.to_le_bytes());
        }
        bytes
    }

    /// A one-bucket `.gnu.hash` with `symoffset` 1, one bloom word `bloom` and the given
    /// bucket and chain words.
    fn gnu_table(bloom: u64, bucket: u32, chains: &[u32]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for word in [1_u32, 1, 1, 6] {
            bytes.extend(word.to_le_bytes());
        }
        bytes.extend(bloom.to_le_bytes());
        bytes.extend(bucket.to_le_bytes());
        for word in chains {
            bytes.extend(word.to_le_bytes());
        }
        bytes
    }

    /// The chain words a linker writes for `names` in one bucket: each name's DJB hash
    /// with the end bit on the last symbol.
    fn honest_chains(names: &[&str]) -> Vec<u32> {
        let count = names.len() + 1;
        names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let hash = name.bytes().fold(5381_u32, |h, b| {
                    h.wrapping_mul(33).wrapping_add(u32::from(b))
                });
                (hash & !1) | u32::from(index + 2 == count)
            })
            .collect()
    }

    /// A `PT_*` program header covering `filesz` bytes of the file at `offset`.
    fn phdr(kind: u32, offset: u64, filesz: u64) -> Vec<u8> {
        let mut bytes = vec![0_u8; 56];
        bytes[0..4].copy_from_slice(&kind.to_le_bytes());
        bytes[4..8].copy_from_slice(&4_u32.to_le_bytes());
        bytes[8..16].copy_from_slice(&offset.to_le_bytes());
        bytes[16..24].copy_from_slice(&offset.to_le_bytes());
        bytes[24..32].copy_from_slice(&offset.to_le_bytes());
        bytes[32..40].copy_from_slice(&filesz.to_le_bytes());
        bytes[40..48].copy_from_slice(&filesz.to_le_bytes());
        bytes
    }

    /// A 64-byte section header of `kind` at `offset`, `size` bytes long.
    fn shdr(kind: u32, offset: u64, size: u64, link: u32, entsize: u64) -> Vec<u8> {
        let mut bytes = vec![0_u8; 64];
        bytes[4..8].copy_from_slice(&kind.to_le_bytes());
        bytes[0x18..0x20].copy_from_slice(&offset.to_le_bytes());
        bytes[0x20..0x28].copy_from_slice(&size.to_le_bytes());
        bytes[0x28..0x2c].copy_from_slice(&link.to_le_bytes());
        bytes[0x38..0x40].copy_from_slice(&entsize.to_le_bytes());
        bytes
    }

    /// Runs the gate over `bytes` written to a scratch file the descriptor names.
    fn gate(tag: &str, bytes: &[u8]) -> Result<(), LoadError> {
        let path =
            std::env::temp_dir().join(format!("blastit-py-gate-{}-{tag}", std::process::id()));
        std::fs::write(&path, bytes).expect("a scratch object can be written");
        let _scratch = Scratch(path.clone());
        let file = File::open(&path).expect("the scratch object opens");
        let object = PinnedRef {
            fd: file.as_raw_fd(),
            source: &path,
        };
        gate_pinned(object, 314, "dev", Path::new("/usr/bin/python3.14"))
    }

    #[test]
    fn a_libpython_that_loads_every_required_symbol_is_accepted() {
        gate("dynamic", &elf64(Some(&REQUIRED[..]), None)).expect("the loader resolves every name");
    }

    /// The `libpython` a CPython `interpreter` leads to for `minor`, by the boot's own
    /// search: the prefix it resolves into (`uv python install` puts CPython under its
    /// own prefix, and a runner links `/usr/local/bin/python3.<m>` to it), then the
    /// distro directories. The first existing file wins, in `libpython_file_names` order.
    fn libpython_through(interpreter: &Path, minor: u32) -> Option<PathBuf> {
        let directories = std::fs::canonicalize(interpreter)
            .ok()
            .and_then(|resolved| {
                resolved
                    .parent()
                    .and_then(Path::parent)
                    .map(libpython_directories)
            })
            .unwrap_or_else(system_libpython_directories);
        for name in libpython_file_names(minor) {
            for directory in &directories {
                let candidate = directory.join(&name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }

    /// The host's `libpython` for the newest minor in [`HOST_MINORS`] that the search
    /// finds, with its packed minor and the interpreter it was found through. A host with
    /// none fails, naming what was searched and the packages to install; it never skips.
    fn host_libpython() -> (PathBuf, u32, PathBuf) {
        for minor in HOST_MINORS {
            let interpreter = PathBuf::from(format!("/usr/local/bin/python3.{minor}"));
            if let Some(object) = libpython_through(&interpreter, minor) {
                return (object, encode_py_minor(3, minor), interpreter);
            }
        }
        panic!(
            "no libpython3.{{15,14,13,12}} is installed: searched the prefixes of \
             /usr/local/bin/python3.{{15,14,13,12}} and {:?}; install one with \
             `apt install libpython3.13`, or `uv python install 3.13` and link \
             /usr/local/bin/python3.13 to the interpreter `uv python find 3.13` prints",
            system_libpython_directories()
        );
    }

    #[test]
    fn the_host_libpython_exports_every_required_symbol_when_one_is_installed() {
        // A real `libpython` the host ships (distro or `uv`): the gate reads its
        // `PT_DYNAMIC` table, the same table the loader resolves the three names from.
        let (path, py_minor, interpreter) = host_libpython();
        let file = File::open(&path).expect("an installed libpython can be opened");
        let object = PinnedRef {
            fd: file.as_raw_fd(),
            source: &path,
        };
        gate_pinned(object, py_minor, "dev", &interpreter)
            .expect("a real libpython exports every required symbol");
    }

    #[test]
    fn a_libpython_with_no_dynamic_segment_is_refused_even_when_its_sections_define_every_symbol() {
        let err = gate("sections", &elf64(None, Some(&REQUIRED[..])))
            .expect_err("no PT_DYNAMIC: the loader resolves nothing");
        assert!(matches!(err, LoadError::NotAnElf { .. }), "{err}");
    }

    /// The gate's refusal of a crafted `libpython` that the loader cannot resolve every
    /// required name in: the refusal must list each of `expected` among the missing names.
    fn refused_as_missing(tag: &str, bytes: &[u8], expected: &[&str]) {
        let err = gate(tag, bytes).expect_err("the loader does not resolve every name");
        let LoadError::MissingSymbols { missing, .. } = &err else {
            panic!("{tag}: expected MissingSymbols, got {err}");
        };
        for name in expected {
            assert!(
                missing.iter().any(|found| found.as_str() == *name),
                "{tag}: `{name}` is not among the missing names {missing:?}"
            );
        }
    }

    #[test]
    fn a_sysv_table_whose_buckets_reach_no_required_symbol_is_refused() {
        // The table lists all three names; bucket 0 is empty, so the loader finds none.
        let bytes = hashed(
            &defined_specs(&REQUIRED),
            4,
            &sysv_table(&[0], &[0, 0, 0, 0]),
        );
        refused_as_missing("sysv-unreached", &bytes, &REQUIRED);
    }

    #[test]
    fn a_gnu_table_whose_chain_never_reaches_a_required_name_is_refused() {
        // The bucket reaches symbol 1, but no chain word carries a required name's hash.
        let specs = defined_specs(&REQUIRED);
        let bytes = hashed(&specs, DT_GNU_HASH, &gnu_table(u64::MAX, 1, &[0, 0, 1]));
        refused_as_missing("gnu-unreached", &bytes, &REQUIRED);
    }

    #[test]
    fn a_gnu_bloom_filter_that_excludes_a_required_name_is_refused() {
        // Every chain is honest; the bloom word is zero, so the loader's filter rejects
        // each name before it reads a chain.
        let specs = defined_specs(&REQUIRED);
        let chains = honest_chains(&REQUIRED);
        let bytes = hashed(&specs, DT_GNU_HASH, &gnu_table(0, 1, &chains));
        refused_as_missing("gnu-bloom", &bytes, &REQUIRED);
    }

    #[test]
    fn a_required_defined_symbol_at_value_zero_is_refused_unless_it_is_abs() {
        // `Py_InitializeEx` is defined in section 1 at address 0: the loader does not map it.
        let specs = [
            ("Py_InitializeEx", 1, 0, 0x12),
            ("PyGILState_Ensure", 1, 0x1010, 0x12),
            ("PyOS_BeforeFork", 1, 0x1020, 0x12),
        ];
        refused_as_missing(
            "value-zero",
            &hashed(&specs, 4, &sysv(4)),
            &["Py_InitializeEx"],
        );

        // The same name as an absolute symbol with value 0 is one the loader resolves.
        let absolute = [
            ("Py_InitializeEx", 0xfff1, 0, 0x12),
            ("PyGILState_Ensure", 1, 0x1010, 0x12),
            ("PyOS_BeforeFork", 1, 0x1020, 0x12),
        ];
        gate("absolute-zero", &hashed(&absolute, 4, &sysv(4)))
            .expect("an SHN_ABS symbol at value 0 resolves");
    }

    #[test]
    fn a_required_section_or_file_symbol_is_not_an_entry_point() {
        for (tag, info) in [("section-type", 0x13_u8), ("file-type", 0x14_u8)] {
            let specs = [
                ("Py_InitializeEx", 1, 0x1000, 0x12),
                ("PyGILState_Ensure", 1, 0x1010, 0x12),
                ("PyOS_BeforeFork", 1, 0x1020, info),
            ];
            refused_as_missing(tag, &hashed(&specs, 4, &sysv(4)), &["PyOS_BeforeFork"]);
        }
    }

    /// `specs` in the layout [`hashed`] writes, with the `st_other` of symbol `symbol`
    /// (zero is the null symbol) set to `other`.
    fn with_visibility(bytes: &mut [u8], symbol: usize, other: u8) {
        // The symbol table is at 0x300 and each `Elf64_Sym` is 24 bytes; `st_other` is byte 5.
        bytes[0x300 + 24 * symbol + 5] = other;
    }

    #[test]
    fn a_required_local_symbol_is_refused_because_the_loader_never_binds_it() {
        let specs = [
            ("Py_InitializeEx", 1, 0x1000, 0x02),
            ("PyGILState_Ensure", 1, 0x1010, 0x12),
            ("PyOS_BeforeFork", 1, 0x1020, 0x12),
        ];
        refused_as_missing(
            "local-binding",
            &hashed(&specs, 4, &sysv(4)),
            &["Py_InitializeEx"],
        );
    }

    #[test]
    fn a_required_global_or_weak_symbol_is_accepted() {
        for (tag, info) in [("global-binding", 0x12_u8), ("weak-binding", 0x22_u8)] {
            let specs = [
                ("Py_InitializeEx", 1, 0x1000, info),
                ("PyGILState_Ensure", 1, 0x1010, 0x12),
                ("PyOS_BeforeFork", 1, 0x1020, 0x12),
            ];
            gate(tag, &hashed(&specs, 4, &sysv(4)))
                .expect("the loader binds a global or a weak name");
        }
    }

    #[test]
    fn a_required_hidden_or_internal_symbol_is_refused() {
        let specs = defined_specs(&REQUIRED);
        for (tag, other) in [("hidden-symbol", 2_u8), ("internal-symbol", 1_u8)] {
            let mut bytes = hashed(&specs, 4, &sysv(4));
            // Spec 0 is `Py_InitializeEx`: symbol 1 of the table.
            with_visibility(&mut bytes, 1, other);
            refused_as_missing(tag, &bytes, &["Py_InitializeEx"]);
        }
    }

    #[test]
    fn a_required_symbol_whose_version_is_hidden_is_refused_and_a_visible_one_is_accepted() {
        let specs = defined_specs(&REQUIRED);
        let hidden = hashed_with(&specs, 4, &sysv(4), Some(&[0x8002, 0x0002, 0x0002]));
        refused_as_missing("versym-hidden", &hidden, &["Py_InitializeEx"]);
        let visible = hashed_with(&specs, 4, &sysv(4), Some(&[0x0002, 0x0002, 0x0002]));
        gate("versym-visible", &visible).expect("a visible version is one the loader binds");
    }
}
