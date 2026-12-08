//! `#656`: a Vite outside the supported majors, or one whose version the gate cannot read, is
//! refused at `blastit dev`'s startup, before `ready`, and not on the first request. The majors
//! live here, once. The Node view names the same set in its own sentence (`view.mjs`), which only
//! a Vite that changed after the boot reads.
//!
//! The Vite judged is the one the Node view will run, so [`dev_vite_root`] mirrors the choice
//! `node_view::bind` makes: a file that runs no Vite is never refused for one.

use std::path::{Path, PathBuf};

use blastit_manifest::Manifest;

use super::vite::{read_package_json, vite_install, vite_project, vite_root};
use crate::config::Config;

/// The Vite majors `blastit dev` serves (`#613`). A prerelease counts as its major.
pub(crate) const SUPPORTED_VITE_MAJORS: [u64; 3] = [6, 7, 8];

/// The supported majors as the sentence names them: `6, 7 and 8`. Derived from
/// [`SUPPORTED_VITE_MAJORS`], so the sentence cannot name a list the gate does not hold.
pub(crate) fn supported_majors_text() -> String {
    match SUPPORTED_VITE_MAJORS.split_last() {
        Some((last, [])) => last.to_string(),
        Some((last, rest)) => {
            let head: Vec<String> = rest.iter().map(ToString::to_string).collect();
            format!("{} and {last}", head.join(", "))
        }
        None => String::new(),
    }
}

/// The major a Vite `version` names: its leading number, so `8.5.0-beta.1` is `8`. `None` when
/// the text does not start with one (`v8.0.0`, `latest`, an empty string).
pub(crate) fn vite_major(version: &str) -> Option<u64> {
    let digits: String = version.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// The Vite folder `blastit dev` runs Vite from for this file, decided as `node_view::bind`
/// decides it (`ADR-0018` point 6): a declared `entrypoint vite`'s root, or the Blastfile's folder
/// when a Node view, or an entryless boot, has a Vite project beside it. `None` when no Vite runs
/// here, and in a build without the `node` feature. A config the Blastfile names that does not
/// resolve is [`super::vite::declared_vite_refusal`]'s to name, so it is `None` here too.
pub(crate) fn dev_vite_root(config: &Config, manifest: &Manifest) -> Option<PathBuf> {
    if !cfg!(feature = "node") {
        return None;
    }
    if let Some(vite) = manifest.vite() {
        return vite_root(&config.manifest_dir, vite.config.as_deref())
            .ok()
            .map(|root| root.folder);
    }
    let node_view = manifest.node().is_some() || config.node_entryless;
    (node_view && vite_project(&config.manifest_dir)).then(|| config.manifest_dir.clone())
}

/// What an install's `package.json` says its Vite version is, as far as the gate reads it.
enum Named {
    /// The file cannot be read or does not parse: this gate does not judge the install (the view
    /// still answers for it).
    Unread,
    /// The file is readable, but its `version` is missing, empty, not text, or not well-formed: a
    /// version the gate shows is `[0-9A-Za-z.+-]` with a leading major number.
    Unreadable,
    /// A well-formed version, and the major it names.
    Version { text: String, major: u64 },
}

/// The Vite version an install names in its `package.json`, as [`Named`] says it.
fn installed_version(install: &Path) -> Named {
    let Some(json) = read_package_json(&install.join("node_modules/vite/package.json")) else {
        return Named::Unread;
    };
    let text = json
        .get("version")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    match vite_major(text) {
        Some(major) if well_formed(text) => Named::Version {
            text: text.to_owned(),
            major,
        },
        _ => Named::Unreadable,
    }
}

/// Whether `version` is safe to show: non-empty, and made of `[0-9A-Za-z.+-]` only, so no raw
/// `package.json` text (an escape sequence, a space) reaches the terminal.
fn well_formed(version: &str) -> bool {
    !version.is_empty()
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-'))
}

/// The fix both refusal sentences end with (`#656`): the folder the install is in, where the
/// package manager runs, and the newest supported major as the example.
fn fix(install: &Path) -> String {
    let newest = SUPPORTED_VITE_MAJORS
        .iter()
        .max()
        .map(ToString::to_string)
        .unwrap_or_default();
    format!(
        "install one of them in {} with your package manager (for example npm install vite@{newest} \
         there), then start blastit dev again",
        install.display()
    )
}

/// `#656`: the sentence `blastit dev` refuses a Vite with at startup, before `ready`. `None` when
/// the Vite the view will run is a supported major, when no Vite runs for this file, or when its
/// `package.json` cannot be read at all. A version the gate cannot read is refused by its own
/// sentence, which never echoes the file's text. The head `blastit dev: ` is the caller's.
pub(crate) fn vite_version_refusal(config: &Config, manifest: &Manifest) -> Option<String> {
    let root = dev_vite_root(config, manifest)?;
    let install = vite_install(&root)?;
    let majors = supported_majors_text();
    match installed_version(&install) {
        Named::Unread => None,
        Named::Unreadable => Some(format!(
            "vite in {}/node_modules has no readable version; blastit dev supports vite {majors}: {}",
            install.display(),
            fix(&install)
        )),
        Named::Version { major, .. } if SUPPORTED_VITE_MAJORS.contains(&major) => None,
        Named::Version { text, .. } => Some(format!(
            "vite {text} is installed in {}/node_modules; blastit dev supports vite {majors}: {}",
            install.display(),
            fix(&install)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::vite_major;

    #[test]
    fn a_version_names_its_major_whatever_its_prerelease() {
        assert_eq!(vite_major("8.5.0-beta.1"), Some(8));
        assert_eq!(vite_major("8.4.0-beta.2"), Some(8));
        assert_eq!(vite_major("6.0.0"), Some(6));
        assert_eq!(vite_major("7"), Some(7));
    }

    #[test]
    fn a_version_without_a_leading_major_names_none() {
        assert_eq!(vite_major("v8.0.0"), None);
        assert_eq!(vite_major("latest"), None);
        assert_eq!(vite_major(""), None);
        assert_eq!(vite_major("-8.0.0"), None);
        assert_eq!(vite_major("99999999999999999999999.0.0"), None);
    }
}
