//! Lowering of the top-level sections: `app`, `entrypoint`, the `postgres` stores and `trait`s.

use std::collections::BTreeMap;

use super::*;
use crate::blastfile::MAX_APP_NAME_CHARS;
use crate::blastfile::syntax::{NodeId, NodeKind};
use crate::blastfile::tokens::{TokenKind, str_value};
use crate::error::{Location, ManifestError};
use crate::model::{Group, NodePolicy, PhpPolicy, Protocol, Proxy, ProxyName, VitePolicy};

/// What `entrypoint` lowers to: the callable and its preloads, the PHP front
/// controller, the Node handler (`ADR-0018` §5) and the Vite entry (§12).
pub(super) type Entry = (
    Option<String>,
    Vec<String>,
    Option<PhpPolicy>,
    Option<NodePolicy>,
    Option<VitePolicy>,
);

/// The file spelling an `entrypoint` path is checked for: its name in the
/// sentence, the endings it may take, and the rule that says so. An empty
/// `endings` list takes any ending.
pub(super) struct EntryRules {
    kind: &'static str,
    endings: &'static [&'static str],
    must_end: &'static str,
    /// Whether no segment may start with a dot (`.env`, `web/.secret/x`). Only the `entrypoint
    /// vite` spellings set it (`#543`): a dotfile is never a Vite root or target.
    no_dotfiles: bool,
}

/// `entrypoint php "…"`: one `.php` front controller (§12.2).
const PHP_ENTRY: EntryRules = EntryRules {
    kind: "php",
    endings: &[".php"],
    must_end: MUST_END_IN_PHP,
    no_dotfiles: false,
};

/// `entrypoint node "…"`: one built module (`ADR-0018` §5).
const NODE_ENTRY: EntryRules = EntryRules {
    kind: "node",
    endings: &[".mjs", ".js", ".cjs"],
    must_end: MUST_END_IN_MODULE,
    no_dotfiles: false,
};

/// `entrypoint vite "…"` config: a Vite config file, in any extension Vite loads.
const VITE_CONFIG: EntryRules = EntryRules {
    kind: "vite",
    endings: &[".js", ".mjs", ".cjs", ".ts", ".mts", ".cts"],
    must_end: MUST_END_IN_VITE_CONFIG,
    no_dotfiles: true,
};

/// `entrypoint vite "…" "…"` target: a built server file or a folder of built
/// static files, so the endings are not checked (`endings` is empty).
const VITE_TARGET: EntryRules = EntryRules {
    kind: "vite",
    endings: &[],
    must_end: "",
    no_dotfiles: true,
};

impl<'a> Lowering<'a> {
    /// `app "shop"` → `Manifest.name` (§4.3, §7.1).
    ///
    /// The name is a label the guide writes first, so the cap is generous and
    /// the rule is small: not empty, at most [`MAX_APP_NAME_CHARS`] `char`s, and
    /// no control byte. The refusal points at the string, not at `app`, so the
    /// caller's `<path>:<line>:<col>:` prefix lands on the value that broke the
    /// rule (§18).
    ///
    /// [`MAX_APP_NAME_CHARS`]: super::MAX_APP_NAME_CHARS
    pub(super) fn app(&self) -> Result<Option<String>, ManifestError> {
        let Some(node) = self.cst.app() else {
            return Ok(None);
        };
        let at = self
            .cst
            .child_tokens(node)
            .find(|token| matches!(self.cst.token_kind(*token), Some(TokenKind::Str)))
            .map_or_else(|| self.position(node), |token| self.token_position(token));
        let name = self.string(node)?;
        if name.is_empty()
            || name.chars().count() > MAX_APP_NAME_CHARS
            || name.chars().any(char::is_control)
        {
            return Err(ManifestError::AppNameInvalid { at });
        }
        Ok(Some(name))
    }

    /// `entrypoint` → the callable, the preload list, the front controller, the
    /// Node handler and the Vite entry.
    ///
    /// `entrypoint python "…"` fills `app` and `preload` in written order with
    /// duplicates dropped (§12.1); `entrypoint php "…"` fills the one
    /// `PhpPolicy`, with `workers` always `None` (§12.2, §12.3); `entrypoint
    /// node "…"` fills the one `NodePolicy` (`ADR-0018` §5); `entrypoint vite`
    /// fills the one `VitePolicy`, its paths checked here (§12).
    pub(super) fn entrypoint(&self) -> Result<Entry, ManifestError> {
        let Some(node) = self.cst.entrypoint() else {
            return Ok((None, Vec::new(), None, None, None));
        };
        match self.cst.words(node).nth(1) {
            Some("php") => {
                let entry = self.string(node)?;
                self.check_entry(&entry, node, &PHP_ENTRY)?;
                Ok((
                    None,
                    Vec::new(),
                    Some(PhpPolicy {
                        entry,
                        // §12.3: the per-view cap is gone, so the field is
                        // always `None` and the scheduler owns parallelism.
                        workers: None,
                    }),
                    None,
                    None,
                ))
            }
            Some("node") => {
                let entry = self.string(node)?;
                self.check_entry(&entry, node, &NODE_ENTRY)?;
                Ok((None, Vec::new(), None, Some(NodePolicy { entry }), None))
            }
            Some("vite") => {
                let mut paths = self.cst.strings(node).map(str_value);
                let config = paths.next();
                let target = paths.next();
                if let Some(config) = &config {
                    self.check_entry(config, node, &VITE_CONFIG)?;
                }
                if let Some(target) = &target {
                    self.check_entry(target, node, &VITE_TARGET)?;
                }
                Ok((
                    None,
                    Vec::new(),
                    None,
                    None,
                    Some(VitePolicy { config, target }),
                ))
            }
            Some("python") => {
                let app = self.string(node)?;
                let mut preload: Vec<String> = Vec::new();
                for block in self.cst.of_kind(node, NodeKind::Preload) {
                    for text in self.cst.strings(block) {
                        let module = str_value(text);
                        if !preload.contains(&module) {
                            preload.push(module);
                        }
                    }
                }
                Ok((Some(app), preload, None, None, None))
            }
            _ => Err(self.broken(node, "`python`, `php`, `node` or `vite`")),
        }
    }

    /// The four rules for an `entrypoint` file (§12.2, `ADR-0018` §5): relative,
    /// no backslash, no `..`, no control byte, and one of the spelling's endings.
    ///
    /// They are checked here and nowhere else: the entry is the file's single
    /// `entrypoint`, not a view's key, so no validator walks to it. The path is
    /// never echoed — a pasted token can end up in that slot (§18).
    pub(super) fn check_entry(
        &self,
        entry: &str,
        node: NodeId,
        rules: &EntryRules,
    ) -> Result<(), ManifestError> {
        let lower = entry.to_ascii_lowercase();
        let rule = if entry.is_empty() || entry.starts_with('/') {
            Some(RELATIVE_PATH)
        } else if entry.contains('\\') {
            Some(NO_BACKSLASH)
        } else if entry.split('/').any(|segment| segment == "..") {
            Some(NO_PARENT_SEGMENT)
        } else if rules.no_dotfiles && entry.split('/').any(is_dotfile_segment) {
            Some(NO_DOTFILE_SEGMENT)
        } else if entry.bytes().any(|byte| byte < 0x20) {
            Some(NO_CONTROL_BYTE)
        } else if !rules.endings.is_empty()
            && !rules.endings.iter().any(|ending| lower.ends_with(ending))
        {
            Some(rules.must_end)
        } else {
            None
        };
        match rule {
            Some(rule) => Err(ManifestError::EntrypointInvalid {
                at: self.position(node),
                kind: rules.kind,
                rule,
            }),
            None => Ok(()),
        }
    }

    // ---- 2. stores (§7.4) -----------------------------------------------

    /// Every `postgres` section → one `Proxy` with `output` empty (§7.5).
    pub(super) fn stores(&mut self) -> Result<(), ManifestError> {
        let stores: Vec<NodeId> = self.cst.stores().collect();
        for store in stores {
            let name = match self.cst.words(store).nth(1) {
                Some(name) => ProxyName::from(name),
                None => ProxyName::from(DEFAULT_STORE),
            };
            let mut input: BTreeMap<String, String> = BTreeMap::new();
            let slots: Vec<NodeId> = self.cst.store_slots(store).collect();
            if slots.is_empty() {
                // `postgres $DATABASE_URL`: the one-line form is the `url` slot.
                input.insert("url".to_owned(), self.variable(store)?);
            } else {
                for slot in slots {
                    let keyword = self
                        .cst
                        .words(slot)
                        .next()
                        .ok_or_else(|| self.broken(slot, "a store slot"))?
                        .to_owned();
                    input.insert(keyword, self.variable(slot)?);
                }
            }
            if self.proxies.contains_key(&name) {
                return Err(ManifestError::DuplicateProxyName {
                    at: self.position(store),
                    name: name.to_string(),
                });
            }
            self.proxies.insert(
                name.clone(),
                Proxy::new(
                    name,
                    Protocol::Postgresql,
                    input,
                    // §7.5: the retired `output` rename map is dropped, so the
                    // protocol's default templates apply.
                    BTreeMap::new(),
                ),
            );
        }
        Ok(())
    }

    // ---- 3. traits (§11) ------------------------------------------------

    /// Every `trait` → one `Group` (§11.1).
    ///
    /// A trait's grants are resolved against the stores step 2 declared, so a
    /// trait may be written before its store; a store nothing declares is
    /// recorded for `validate` to report as `GrantOnUnknownProxy` (§7.3,
    /// §11.3).
    pub(super) fn traits(&mut self) -> Result<(), ManifestError> {
        let traits: Vec<NodeId> = self.cst.traits().collect();
        for node in traits {
            let name = self
                .cst
                .words(node)
                .nth(1)
                .ok_or_else(|| self.broken(node, "a trait name"))?
                .to_owned();
            let location = Location::Trait(name.clone());
            let grants = self.grants_of(node, &location)?;
            self.groups.insert(name.clone(), Group::new(name, grants));
        }
        Ok(())
    }
}
