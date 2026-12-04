//! Lowering of `static` mounts and their `immutable` patterns.

use std::collections::BTreeMap;

use super::*;
use crate::blastfile::MAX_PATTERNS;
use crate::blastfile::syntax::{NodeId, NodeKind};
use crate::blastfile::tokens::TokenKind;
use crate::error::{Location, ManifestError, regex_message};
use crate::model::{Spelling, StaticImmutable, StaticMount, StaticPattern, StaticPolicy};
use crate::routing::compile_pattern;

impl<'a> Lowering<'a> {
    /// A `static` block's `immutable` directive (§9.4).
    ///
    /// Bare `immutable` is [`StaticImmutable::All`]; a list is the same pattern
    /// grammar a `view` takes, compiled by the one compiler at each pattern's own
    /// position, so a misplaced `*` or a `regex` the crate refuses is refused
    /// here with the sentence and `line:col` a `view` pattern gets (§8.1, §8.3).
    ///
    /// The list cap is checked at the pattern that crosses it, not after the
    /// loop: the refusal names a place a developer can jump to (§4.5).
    pub(super) fn immutable(&self, directive: NodeId) -> Result<StaticImmutable, ManifestError> {
        let patterns: Vec<NodeId> = self.cst.patterns(directive).collect();
        if patterns.is_empty() {
            return Ok(StaticImmutable::All);
        }
        let mut compiled = Vec::with_capacity(patterns.len());
        for (index, node) in patterns.into_iter().enumerate() {
            if index >= MAX_PATTERNS {
                return Err(ManifestError::StaticImmutableTooManyPatterns {
                    at: self.position(node),
                });
            }
            let (text, fragment) = {
                let pattern = self
                    .cst
                    .pattern(node)
                    .ok_or_else(|| self.broken(node, "a compiled pattern"))?;
                (pattern.text().to_owned(), pattern.fragment().to_owned())
            };
            // `regex '…'` and `"…"` compile to the same anchored form but mean
            // different things to a reader that only knows the grammar, so the
            // spelling travels with the pattern (§8.1). A `pattern` node is
            // either one `Str` (quoted) or `regex` + one `RawStr`.
            let spelling = if self
                .cst
                .child_tokens(node)
                .any(|token| matches!(self.cst.token_kind(token), Some(TokenKind::Word)))
            {
                Spelling::Regex
            } else {
                Spelling::Quoted
            };
            // `pattern::compile` emits only escaped literals and its three fixed
            // fragments, so this anchor always compiles; the refusal exists so a
            // fragment that somehow did not would be a sentence rather than a
            // panic.
            let matcher =
                compile_pattern(&fragment).map_err(|error| ManifestError::PatternRegex {
                    at: self.position(node),
                    pattern: text.clone(),
                    message: regex_message(&error),
                })?;
            compiled.push(StaticPattern::new(text, spelling, matcher));
        }
        Ok(StaticImmutable::Patterns(compiled))
    }

    // ---- 1. app and entrypoint (§12) ------------------------------------

    /// Every `static` block → one `StaticMount` (§9.1, §9.3).
    pub(super) fn statics(&mut self) -> Result<(), ManifestError> {
        let statics: Vec<NodeId> = self.cst.statics().collect();
        for node in statics {
            let prefix = self.string(node)?;
            let at = self.position(node);
            let mut root: Option<String> = None;
            let mut index: Option<String> = None;
            let mut fallback: Option<String> = None;
            let mut immutable = StaticImmutable::None;
            let mut seen: BTreeMap<String, u32> = BTreeMap::new();

            let directives: Vec<NodeId> =
                self.cst.of_kind(node, NodeKind::StaticDirective).collect();
            for directive in directives {
                let keyword = self
                    .cst
                    .words(directive)
                    .next()
                    .ok_or_else(|| self.broken(directive, "a `static` directive"))?
                    .to_owned();
                let position = self.position(directive);
                if let Some(first) = seen.get(&keyword).copied() {
                    return Err(ManifestError::DuplicateStaticDirective {
                        at: position,
                        directive: keyword,
                        first,
                    });
                }
                seen.insert(keyword.clone(), position.line());
                match keyword.as_str() {
                    "root" => root = Some(self.string(directive)?),
                    "index" => index = Some(self.string(directive)?),
                    "fallback" => fallback = Some(self.string(directive)?),
                    "immutable" => immutable = self.immutable(directive)?,
                    _ => return Err(self.broken(directive, "a `static` directive")),
                }
            }

            // §9.1: `root` is required, and a mount with no directory answers
            // nothing — defaulting it would hide the omission.
            let root = root.ok_or(ManifestError::StaticRootMissing { at })?;
            let location = Location::Mount {
                index: self.mounts.len(),
                prefix: prefix.clone(),
            };
            if let Some(rule) = root_rule(&root) {
                return Err(ManifestError::StaticRootInvalid {
                    location,
                    root,
                    rule,
                });
            }
            let index = index.unwrap_or_else(|| DEFAULT_INDEX.to_owned());
            if let Some(rule) = index_rule(&index) {
                return Err(ManifestError::StaticIndexInvalid {
                    location,
                    index,
                    rule,
                });
            }
            self.mounts.push(StaticMount {
                prefix,
                policy: StaticPolicy {
                    root,
                    index,
                    fallback,
                    immutable,
                },
            });
        }
        Ok(())
    }
}
