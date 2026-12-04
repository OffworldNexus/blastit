//! Lowering of the top-level sections: `app`, `entrypoint`, the `postgres` stores and `trait`s.

use std::collections::BTreeMap;

use super::*;
use crate::blastfile::MAX_APP_NAME_CHARS;
use crate::blastfile::syntax::{NodeId, NodeKind};
use crate::blastfile::tokens::{TokenKind, str_value};
use crate::error::{Location, ManifestError};
use crate::model::{Group, PhpPolicy, Protocol, Proxy, ProxyName};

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

    /// `entrypoint` → the callable, the preload list and the front controller.
    ///
    /// `entrypoint python "…"` fills `app` and `preload` in written order with
    /// duplicates dropped (§12.1); `entrypoint php "…"` fills the one
    /// `PhpPolicy`, with `workers` always `None` (§12.2, §12.3).
    #[allow(clippy::type_complexity)]
    pub(super) fn entrypoint(
        &self,
    ) -> Result<(Option<String>, Vec<String>, Option<PhpPolicy>), ManifestError> {
        let Some(node) = self.cst.entrypoint() else {
            return Ok((None, Vec::new(), None));
        };
        match self.cst.words(node).nth(1) {
            Some("php") => {
                let entry = self.string(node)?;
                self.check_php_entry(&entry, node)?;
                Ok((
                    None,
                    Vec::new(),
                    Some(PhpPolicy {
                        entry,
                        // §12.3: the per-view cap is gone, so the field is
                        // always `None` and the scheduler owns parallelism.
                        workers: None,
                    }),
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
                Ok((Some(app), preload, None))
            }
            _ => Err(self.broken(node, "`python` or `php`")),
        }
    }

    /// `check_php_entry`'s rules, applied to the one front controller (§12.2).
    ///
    /// The four rules the design keeps are checked here because the entry is no
    /// longer declared per view: `validate`'s `check_php` walks routes, and a
    /// `Blastfile` `entrypoint` is not a route. The path is never echoed — a
    /// pasted token can end up in that slot (§18).
    pub(super) fn check_php_entry(&self, entry: &str, node: NodeId) -> Result<(), ManifestError> {
        let rule = if entry.is_empty() || entry.starts_with('/') {
            Some(RELATIVE_PATH)
        } else if entry.contains('\\') {
            Some(NO_BACKSLASH)
        } else if entry.split('/').any(|segment| segment == "..") {
            Some(NO_PARENT_SEGMENT)
        } else if entry.bytes().any(|byte| byte < 0x20) {
            Some(NO_CONTROL_BYTE)
        } else if !entry.to_ascii_lowercase().ends_with(".php") {
            Some(MUST_END_IN_PHP)
        } else {
            None
        };
        match rule {
            Some(rule) => Err(ManifestError::PhpEntrypointInvalid {
                at: self.position(node),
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
