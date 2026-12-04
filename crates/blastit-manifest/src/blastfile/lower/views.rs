//! Lowering of `view` blocks: endpoints become routes, with the ingress and traits each one declares.

use blastit_ingress::{BodyCodec, IngressPolicy};

use super::*;
use crate::blastfile::syntax::{NodeId, NodeKind};
use crate::blastfile::tokens::TokenKind;
use crate::error::{Location, ManifestError};
use crate::model::{BodyOwner, Route};

impl<'a> Lowering<'a> {
    /// Every `view` → one route per endpoint, all sharing the view's sandbox.
    pub(super) fn views(&mut self) -> Result<(), ManifestError> {
        let views: Vec<NodeId> = self.cst.views().collect();
        for (index, view) in views.iter().copied().enumerate() {
            let name = self
                .cst
                .words(view)
                .nth(1)
                .ok_or_else(|| self.broken(view, "a view name"))?
                .to_owned();
            let location = Location::View {
                index,
                name: name.clone(),
            };
            let parts = RouteParts {
                sandbox: u32::try_from(index).unwrap_or(u32::MAX),
                line: self.line(view),
                groups: self.used_traits(view, &name)?,
                egress: self.cst.first_of_kind(view, NodeKind::Egress).is_some(),
                prefork: self.cst.first_of_kind(view, NodeKind::Prefork).is_some(),
                grants: self.grants_of(view, &location)?,
                name,
            };
            // §10.3: `body` outside an endpoint applies to all of them.
            let view_body = match self.cst.first_of_kind(view, NodeKind::Body) {
                Some(node) => Some(self.ingress(node)?),
                None => None,
            };
            match self.cst.first_of_kind(view, NodeKind::ViewHeader) {
                Some(header) => {
                    let methods = self.methods(header)?;
                    let path = self.patterns(header)?;
                    self.push_route(&parts, path, methods, view_body, BodyOwner::View);
                }
                None => {
                    let endpoints: Vec<NodeId> = self.cst.endpoints(view).collect();
                    if endpoints.is_empty() {
                        return Err(self.broken(view, "an endpoint"));
                    }
                    for endpoint in endpoints {
                        let methods = self.methods(endpoint)?;
                        let path = self.patterns(endpoint)?;
                        // §10.3: an endpoint's own `body` is that method's; a
                        // view-level one applies to all of them and stays the
                        // view's node, which is what `fix.to` names (§13.3).
                        let (ingress, owner) = match self.endpoint_body(endpoint) {
                            Some(node) => (Some(self.ingress(node)?), BodyOwner::Endpoint),
                            None => (view_body, BodyOwner::View),
                        };
                        self.push_route(&parts, path, methods, ingress, owner);
                    }
                }
            }
        }
        Ok(())
    }

    /// The `body` of one endpoint: inside its `endpoint_block` (§6.1).
    fn endpoint_body(&self, endpoint: NodeId) -> Option<NodeId> {
        self.cst
            .first_of_kind(endpoint, NodeKind::EndpointBlock)
            .and_then(|block| self.cst.first_of_kind(block, NodeKind::Body))
    }

    /// The traits a view `use`s, in written order, deduplicated (§11.1).
    ///
    /// §11.2: a trait may be written after the view that uses it, so this is
    /// resolved once step 3 has built the trait map — an unknown name is
    /// [`ManifestError::UnknownTrait`] at the name's own position.
    fn used_traits(&self, view: NodeId, view_name: &str) -> Result<Vec<String>, ManifestError> {
        let mut used: Vec<String> = Vec::new();
        let uses: Vec<NodeId> = self.cst.of_kind(view, NodeKind::Use).collect();
        for node in uses {
            for token in self.cst.child_tokens(node) {
                if !matches!(self.cst.token_kind(token), Some(TokenKind::Word)) {
                    continue;
                }
                let name = self.cst.token_text(token);
                if name == "use" {
                    continue;
                }
                if !self.groups.contains_key(name) {
                    return Err(ManifestError::UnknownTrait {
                        at: self.token_position(token),
                        view: view_name.to_owned(),
                        name: name.to_owned(),
                    });
                }
                if !used.iter().any(|listed| listed == name) {
                    used.push(name.to_owned());
                }
            }
        }
        Ok(used)
    }

    /// Appends one route and its header line (§7.3 step 6).
    fn push_route(
        &mut self,
        parts: &RouteParts,
        path: Vec<String>,
        methods: Option<Vec<String>>,
        ingress: Option<IngressPolicy>,
        owner: BodyOwner,
    ) {
        self.routes.push(
            Route::new(
                parts.name.clone(),
                path,
                methods,
                parts.groups.clone(),
                parts.egress,
                parts.prefork,
                parts.grants.clone(),
            )
            .with_ingress(ingress)
            .with_body_owner(owner)
            .with_sandbox(parts.sandbox),
        );
        // Two routes of one view carry the same line: the `view` header's.
        self.route_lines.push(parts.line);
    }

    /// `body <codec> [unvalidated]` → `IngressPolicy` (§10.1).
    pub(super) fn ingress(&self, node: NodeId) -> Result<IngressPolicy, ManifestError> {
        let mut words = self.cst.words(node);
        let _keyword = words.next();
        let codec = words
            .next()
            .ok_or_else(|| self.broken(node, "a codec"))?
            .to_owned();
        let body = match codec.as_str() {
            "json" => BodyCodec::Json,
            "form" => BodyCodec::Form,
            "none" => BodyCodec::None,
            "raw" => BodyCodec::Raw,
            other => {
                return Err(ManifestError::UnknownCodec {
                    at: self.position(node),
                    codec: other.to_owned(),
                });
            }
        };
        // §10.1: `unvalidated` is a sub-token of `body`, and the parser admits
        // it after `raw` only.
        let allow_raw = words.any(|word| word == "unvalidated");
        Ok(IngressPolicy { body, allow_raw })
    }

    // ---- 5. mounts (§9.1) -----------------------------------------------
}
