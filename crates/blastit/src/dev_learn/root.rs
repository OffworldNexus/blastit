//! The ephemeral runtime root of one `blastit dev` run (`R20`) and the
//! `Dev` state stage 1 adopts from stage 0.

use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::sockpath;

use super::exposure::euid;

/// The random source the runtime root's name is drawn from in production
/// (`R20`).
pub const RANDOM_SOURCE: &str = "/dev/urandom";

/// Bytes of the root's nonce, read from the random source (`R20`).
///
/// There is no fallback: a source that cannot supply them refuses the boot. The
/// nonce is read before the root is created, so a refusal leaves nothing behind.
const NONCE_BYTES: usize = 8;

/// The ephemeral `0700` runtime root of one `blastit dev` run (`R20`).
///
/// It is `$XDG_RUNTIME_DIR/blastit-dev-<uid>-<pid>-<nonce>` when that directory is
/// a real directory owned by the caller, and `<temp_dir>/blastit-dev-<uid>-<pid>-<nonce>`
/// otherwise. Either base is replaced by `/tmp` with the same leaf name
/// (`sockpath::SHORT_BASE`) when a postgres socket below it would exceed the
/// `AF_UNIX` path limit. A `/tmp` leaf is as safe as any other: its name carries
/// the nonce, and `mkdir` fails `EEXIST` on anything already at the name, a
/// symlink included. The leaf is created with [`rustix::fs::mkdir`] and then
/// reopened with `O_NOFOLLOW | O_DIRECTORY`: a symlink planted at the name, or a
/// directory another uid owns, is a failed boot rather than a root something
/// else can write.
#[derive(Debug)]
pub struct DevRoot {
    path: PathBuf,
}

impl DevRoot {
    /// Creates this run's root, its name drawn from `random_source`. The caller
    /// passes [`RANDOM_SOURCE`] unless `--random-source` names another node; the
    /// nonce is read from it before anything is created.
    ///
    /// `view_slots` is how many view directories the run will make; it decides
    /// whether the longest postgres socket below the root fits an `AF_UNIX` path.
    ///
    /// # Errors
    ///
    /// [`std::io::Error`] when the nonce cannot be read from `random_source`,
    /// the base cannot be used, or the leaf is not a `0700` directory owned by
    /// the caller.
    pub fn create(random_source: &Path, view_slots: usize) -> io::Result<Self> {
        let uid = euid();
        let nonce = nonce(random_source)?;
        let name = format!("blastit-dev-{uid}-{}-{nonce}", std::process::id());
        let path = runtime_base(uid).join(&name);
        // A view reaches its dbproxy socket through its working directory
        // (`<root>/views/<index>`), so the whole root moves when that socket
        // would not fit an `AF_UNIX` path: the same fallback `check` makes for
        // its socket directory, under the same `/tmp` base.
        let path = if sockpath::fits(&widest_socket_dir(&path, view_slots)) {
            path
        } else {
            Path::new(sockpath::SHORT_BASE).join(&name)
        };
        // `mkdir` applies the umask, which can only narrow the mode. Nothing
        // chmods the leaf: `verify_private_dir` requires exactly `0700` on the
        // open descriptor, and that check is the one that matters.
        rustix::fs::mkdir(&path, rustix::fs::Mode::from_bits_truncate(0o700))?;
        if let Err(err) = verify_private_dir(&path, uid) {
            // `remove_dir`, not `remove_dir_all`: a leaf that is not empty is
            // left alone. Best effort, so the refusal is the error reported.
            let _ = std::fs::remove_dir(&path);
            return Err(err);
        }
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
    #[expect(
        clippy::disallowed_methods,
        reason = "removes this run's own private root once its type and owner are verified: a production cleanup, not a test scratch"
    )]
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
    /// Read by the view fork (`Supervisor::spawn_now`).
    pub fn view_dir(&self, index: usize) -> PathBuf {
        self.root.join("views").join(index.to_string())
    }

    /// Makes the private directory of the route at `index` when it is missing,
    /// and verifies it either way (`R20`).
    ///
    /// A directory that already exists is only verified, never recreated or
    /// chmodded: [`verify_private_dir`] opens it `O_NOFOLLOW` and checks the owner
    /// and mode of the open descriptor, so a symlink at the name, or a directory
    /// another uid owns, is an error rather than a directory this boot chmods
    /// through.
    ///
    /// # Errors
    ///
    /// [`std::io::Error`] when the directory cannot be made, or is not a `0700`
    /// directory owned by the caller.
    pub fn ensure_view_dir(&self, index: usize) -> io::Result<()> {
        let dir = self.view_dir(index);
        match rustix::fs::mkdir(&dir, rustix::fs::Mode::from_bits_truncate(0o700)) {
            Ok(()) => {}
            // `mkdir` never follows a symlink at the name, so an existing entry
            // of any kind is `EEXIST`, and the verification below decides it.
            Err(err) if err == rustix::io::Errno::EXIST => {}
            Err(err) => return Err(err.into()),
        }
        verify_private_dir(&dir, euid())
    }

    /// The address the http role binds.
    pub fn host(&self) -> std::net::IpAddr {
        self.host
    }

    /// Removes the ephemeral root (`R20`).
    #[expect(
        clippy::disallowed_methods,
        reason = "removes this run's ephemeral root once its type and owner are verified: a production cleanup, not a test scratch"
    )]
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

/// The directory of the last view below `root`, which holds the longest socket
/// path.
fn widest_socket_dir(root: &Path, view_slots: usize) -> PathBuf {
    root.join("views")
        .join(view_slots.saturating_sub(1).to_string())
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

/// The root's nonce: [`NONCE_BYTES`] from `source`, as hex.
///
/// There is no clock or pid fallback. A guessable name lets another local
/// process pre-create the root, so a source that cannot be opened or does not
/// yield the bytes is an error that names it.
///
/// # Errors
///
/// [`std::io::Error`] naming `source` when it cannot be opened or read.
fn nonce(source: &Path) -> io::Result<String> {
    let mut bytes = [0u8; NONCE_BYTES];
    let mut file = std::fs::File::open(source)
        .map_err(|err| random_source_error(source, err.kind(), &err.to_string()))?;
    file.read_exact(&mut bytes).map_err(|err| {
        let reason = if err.kind() == io::ErrorKind::UnexpectedEof {
            "the entropy source returned too few bytes".to_string()
        } else {
            err.to_string()
        };
        random_source_error(source, err.kind(), &reason)
    })?;
    Ok(hex(&bytes))
}

/// The refusal for a random source that cannot supply the nonce, naming it.
fn random_source_error(source: &Path, kind: io::ErrorKind, reason: &str) -> io::Error {
    io::Error::new(
        kind,
        format!(
            "cannot read the random source {}: {reason}",
            source.display()
        ),
    )
}

/// `bytes` as lowercase hex.
fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use blastit_testkit::scratch::Scratch;

    use super::*;

    /// The refusal of a random source that cannot supply the nonce, by constructor.
    /// `DevRoot::create` reads the nonce before it makes anything, so a refusal is
    /// an error and no root exists.
    fn refusal(source: &Path) -> String {
        match DevRoot::create(source, 1) {
            Ok(_) => panic!("a random source that cannot be read made a runtime root"),
            Err(error) => error.to_string(),
        }
    }

    /// A socket node answers `ENXIO` to `open`: the refusal names the source.
    #[test]
    fn an_unopenable_random_source_is_refused_by_name() {
        let scratch = Scratch::private(&std::env::temp_dir(), "unit", "urandom-open");
        let source = scratch.path().join("urandom");
        drop(std::os::unix::net::UnixListener::bind(&source).expect("a socket node"));
        let sentence = refusal(&source);
        assert!(
            sentence.starts_with(&format!(
                "cannot read the random source {}: ",
                source.display()
            )),
            "the refusal names the source: {sentence}"
        );
        assert!(!sentence.contains("failed to fill"), "{sentence}");
    }

    /// An empty source yields no bytes, so the refusal gives the entropy reason.
    #[test]
    fn a_random_source_that_yields_no_bytes_is_refused_with_its_reason() {
        let scratch = Scratch::private(&std::env::temp_dir(), "unit", "urandom-eof");
        let source = scratch.path().join("urandom");
        std::fs::write(&source, b"").expect("an empty random source");
        let sentence = refusal(&source);
        assert!(sentence.contains("too few bytes"), "{sentence}");
        assert!(
            !sentence.contains("failed to fill") && !sentence.contains("os error"),
            "no std internals in the sentence: {sentence}"
        );
    }
}
