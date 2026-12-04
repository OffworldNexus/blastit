//! The ephemeral runtime root of one `blastit dev` run (`R20`) and the
//! `Dev` state stage 1 adopts from stage 0.

use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::exposure::euid;

/// The ephemeral `0700` runtime root of one `blastit dev` run (`R20`).
///
/// It is `$XDG_RUNTIME_DIR/blastit-dev-<pid>-<nonce>` when that directory is a
/// real directory owned by the caller, and `/tmp/blastit-dev-<uid>-<pid>-<nonce>`
/// otherwise. The leaf is created with [`rustix::fs::mkdir`] and then reopened
/// with `O_NOFOLLOW | O_DIRECTORY`: a symlink planted at the name, or a
/// directory another uid owns, is a failed boot rather than a root something
/// else can write.
#[derive(Debug)]
pub struct DevRoot {
    path: PathBuf,
}

impl DevRoot {
    /// Creates this run's root.
    ///
    /// # Errors
    ///
    /// [`std::io::Error`] when the base cannot be used, the nonce cannot be
    /// read, or the leaf is not a `0700` directory owned by the caller.
    pub fn create() -> io::Result<Self> {
        let uid = euid();
        let nonce = nonce()?;
        let name = format!("blastit-dev-{uid}-{}-{nonce}", std::process::id());
        let base = runtime_base(uid);
        let path = base.join(&name);
        // `mkdir` is masked by the umask; the mode is set again on the open
        // descriptor below, which is the only check that matters.
        rustix::fs::mkdir(&path, rustix::fs::Mode::from_bits_truncate(0o700))?;
        verify_private_dir(&path, uid)?;
        Ok(Self { path })
    }

    /// The root itself.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The private directory of the route at `index` (`R20`).
    ///
    /// `<root>/views/<index>` — the route's number, never its uid: in `dev` every
    /// view has the same uid, so the index is the only name that separates them.
    pub fn view_dir(&self, index: usize) -> PathBuf {
        self.path.join("views").join(index.to_string())
    }

    /// Creates every route's private directory, `0700` (`R20`).
    ///
    /// # Errors
    ///
    /// [`std::io::Error`] when a directory cannot be created or verified.
    pub fn create_view_dirs(&self, routes: usize) -> io::Result<()> {
        let views = self.path.join("views");
        rustix::fs::mkdir(&views, rustix::fs::Mode::from_bits_truncate(0o700))?;
        verify_private_dir(&views, euid())?;
        for index in 0..routes {
            let dir = self.view_dir(index);
            rustix::fs::mkdir(&dir, rustix::fs::Mode::from_bits_truncate(0o700))?;
            verify_private_dir(&dir, euid())?;
        }
        Ok(())
    }

    /// Removes the root, best effort.
    ///
    /// It is only removed when it is still the private directory this run
    /// created: a path that became a symlink, or a directory another uid owns, is
    /// left alone rather than followed.
    pub fn cleanup(&self) {
        let Ok(metadata) = std::fs::symlink_metadata(&self.path) else {
            return;
        };
        if !metadata.file_type().is_dir() || metadata.uid() != euid() {
            return;
        }
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// The `blastit dev` runtime stage 1 inherited from stage 0 (`R20`, `R22`).
#[derive(Debug)]
pub struct Dev {
    root: PathBuf,
    host: std::net::IpAddr,
}

impl Dev {
    /// Adopts the root stage 0 created and the address http binds.
    ///
    /// # Errors
    ///
    /// [`std::io::Error`] when the path is not a `0700` directory owned by the
    /// caller: the flag is internal, and a root somebody else owns is never
    /// used.
    pub fn adopt(root: PathBuf, host: std::net::IpAddr) -> io::Result<Self> {
        verify_private_dir(&root, euid())?;
        Ok(Self { root, host })
    }

    /// The route's private directory, `<root>/views/<index>`.
    ///
    /// Read by the view fork (`Supervisor::spawn_now`), which only a build with
    /// an interpreter has.
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    pub fn view_dir(&self, index: usize) -> PathBuf {
        self.root.join("views").join(index.to_string())
    }

    /// The address the http role binds.
    pub fn host(&self) -> std::net::IpAddr {
        self.host
    }

    /// Removes the ephemeral root (`R20`).
    pub fn cleanup(&self) {
        let Ok(metadata) = std::fs::symlink_metadata(&self.root) else {
            return;
        };
        if !metadata.file_type().is_dir() || metadata.uid() != euid() {
            return;
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The directory the root is created in.
///
/// `$XDG_RUNTIME_DIR` is used only when it is absolute, a directory (not a
/// symlink) and owned by the caller — the same test [`DevRoot::create`] applies
/// to the leaf, so the root is never created inside somebody else's directory.
fn runtime_base(uid: u32) -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
        && dir.is_absolute()
        && let Ok(metadata) = std::fs::symlink_metadata(&dir)
        && metadata.file_type().is_dir()
        && metadata.uid() == uid
        && metadata.permissions().mode() & 0o077 == 0
    {
        return dir;
    }
    std::env::temp_dir()
}

/// Opens `path` with `O_NOFOLLOW | O_DIRECTORY` and checks it is a `0700`
/// directory owned by `uid`.
fn verify_private_dir(path: &Path, uid: u32) -> io::Result<()> {
    let dir = blastit_sys::open_dir_nofollow(path)?;
    let stat = rustix::fs::fstat(&dir)?;
    if stat.st_uid != uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is owned by uid {}", path.display(), stat.st_uid),
        ));
    }
    if stat.st_mode & 0o777 != 0o700 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} is mode {:04o}, not 0700",
                path.display(),
                stat.st_mode & 0o777
            ),
        ));
    }
    Ok(())
}

/// A random nonce for the root's name.
///
/// `getrandom(2)` through `/dev/urandom`; a host without it falls back to the
/// clock and the pid, because the nonce only has to make two concurrent `dev`
/// runs of the same uid distinguishable.
fn nonce() -> io::Result<String> {
    if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
        let mut bytes = [0u8; 8];
        use std::io::Read;
        if file.read_exact(&mut bytes).is_ok() {
            return Ok(hex(&bytes));
        }
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    Ok(format!("{nanos:x}"))
}

/// `bytes` as lowercase hex.
fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}
