//! Where each `ManifestError` points: its position, and the whole-file refusals that have none.

use super::*;

impl ManifestError {
    /// Where in the file this refusal points ([`Position::NONE`] for a
    /// whole-file one), so a caller that prefixes the manifest path reads the
    /// position instead of parsing the rendered line (§18).
    ///
    /// Every variant that renders a position carries it as `at`; the rest are
    /// whole-file refusals, whose sentence has no position to prefix.
    pub fn position(&self) -> Position {
        match self {
            Self::AppNameInvalid { at, .. }
            | Self::BareHyphen { at, .. }
            | Self::BlockTooDeep { at, .. }
            | Self::BodyNeedsCodec { at, .. }
            | Self::CarriageReturn { at, .. }
            | Self::DotOutsideFunction { at, .. }
            | Self::DuplicateApp { at, .. }
            | Self::DuplicateBody { at, .. }
            | Self::DuplicateEndpointBody { at, .. }
            | Self::DuplicateEntrypoint { at, .. }
            | Self::DuplicateGrant { at, .. }
            | Self::DuplicateName { at, .. }
            | Self::DuplicateProxyName { at, .. }
            | Self::DuplicateSlot { at, .. }
            | Self::DuplicateStaticDirective { at, .. }
            | Self::EmptyStoreBlock { at, .. }
            | Self::EndpointInHeaderView { at, .. }
            | Self::EntrypointBlockHoldsPreload { at, .. }
            | Self::EnvMarker { at, .. }
            | Self::EnvName { at, .. }
            | Self::Equals { at, .. }
            | Self::GrantIsPerView { at, .. }
            | Self::InvalidEscape { at, .. }
            | Self::InvalidName { at, .. }
            | Self::ListStartsWithComma { at, .. }
            | Self::MethodAsName { at, .. }
            | Self::MethodCannotReachView { at, .. }
            | Self::MethodsWithoutPattern { at, .. }
            | Self::NonAsciiByte { at, .. }
            | Self::NotADirectiveHere { at, .. }
            | Self::NotAMethod { at, .. }
            | Self::PatternNotAnchored { at, .. }
            | Self::PatternParameterDuplicate { at, .. }
            | Self::PatternParameterName { at, .. }
            | Self::PatternParameterType { at, .. }
            | Self::PatternParameterUnclosed { at, .. }
            | Self::PatternParameterUnnamed { at, .. }
            | Self::PatternRegex { at, .. }
            | Self::PatternStarPosition { at, .. }
            | Self::PatternTooLong { at, .. }
            | Self::PhpEntrypointInvalid { at, .. }
            | Self::QueryTemplate { at, .. }
            | Self::QuotedStore { at, .. }
            | Self::RedactedQueryPlaceholder { at, .. }
            | Self::LiteralQuery { at, .. }
            | Self::RegexNeedsRawString { at, .. }
            | Self::RegexWithoutRawString { at, .. }
            | Self::StaticRootMissing { at, .. }
            | Self::StaticImmutableTooManyPatterns { at, .. }
            | Self::StoreNameReserved { at, .. }
            | Self::StoreTwoForms { at, .. }
            | Self::StrayCloseBrace { at, .. }
            | Self::TooManyListItems { at, .. }
            | Self::TrailingComma { at, .. }
            | Self::TraitHoldsGrantsOnly { at, .. }
            | Self::UnclosedBlock { at, .. }
            | Self::Unexpected { at, .. }
            | Self::UnknownByte { at, .. }
            | Self::UnknownCodec { at, .. }
            | Self::UnknownKeyword { at, .. }
            | Self::UnknownTrait { at, .. }
            | Self::UnterminatedRawString { at, .. }
            | Self::UnterminatedString { at, .. }
            | Self::UnvalidatedNeedsRaw { at, .. }
            | Self::UrlSlot { at, .. }
            | Self::ViewWithoutEndpoint { at, .. }
            | Self::WorkersRemoved { at, .. } => *at,
            // Every arm below is explicit, and there is deliberately no `_`:
            // a variant added to this enum does not compile until someone
            // decides whether it has a site. Both families are listed here with
            // their reason (`docs/design/blastfile-lsp-zed.md` §4.2, R3a).
            //
            // (1) Whole-file refusals: the sentence is about the file, not about
            // a byte, and the cap is reached before lexing.
            Self::TooLarge { .. }
            | Self::TooManyTokens { .. }
            | Self::TooManyTrivia { .. }
            | Self::TooManyRoutes { .. }
            | Self::UidBaseTooHigh { .. }
            | Self::NotRegularFile
            | Self::Unreadable { .. }
            | Self::InvalidApp { .. }
            // (1) The older route/mount refusals carry indices, not a place in
            // the file: `route 2` is numbered, and no token names it.
            | Self::DuplicateRouteName { .. }
            | Self::DuplicateMount { .. }
            | Self::InvalidRouteName { .. }
            | Self::EmptyPath { .. }
            | Self::EmptyPattern { .. }
            | Self::InvalidRegex { .. }
            | Self::InvalidMethod { .. }
            | Self::EmptyMethods { .. }
            // (2) The validation variants whose locator is a semantic
            // `Location` (`view "cart"`, `trait "x"`) rather than a line and a
            // column: the model keeps no span for those. Giving one a real span
            // is the `sites.rs` follow-up, not a v1 promise.
            | Self::UnknownGroup { .. }
            | Self::GrantOnUnknownProxy { .. }
            | Self::UnrestrictedGroup { .. }
            | Self::UnrestrictedWithQueries { .. }
            | Self::UnrestrictedWithContent { .. }
            | Self::UnusableTable { .. }
            | Self::StaticMountPrefixInvalid { .. }
            | Self::StaticFallbackInvalid { .. }
            | Self::StaticRootInvalid { .. }
            | Self::StaticRootUnusable { .. }
            | Self::StaticIndexInvalid { .. }
            | Self::StaticDeadDeclaration { .. }
            | Self::PhpEntryInvalid { .. }
            | Self::PhpWorkersInvalid { .. }
            | Self::PhpDeadDeclaration { .. } => Position::NONE,
        }
    }

    /// The [`Display`](std::fmt::Display) sentence **without** the
    /// `"<line>:<col>: "` prefix ([`Position::NONE`] has none), so an editor
    /// shows one sentence and the range carries the position (§5.2).
    ///
    /// The prefix is not recovered by parsing the rendered line: it is
    /// `prefix(self.position())`, the same value the
    /// [`Display`](std::fmt::Display) impl wrote, so the two can never disagree
    /// about where the message begins. A message that does not start with it is
    /// returned whole rather than cut.
    pub fn message(&self) -> String {
        let rendered = self.to_string();
        let prefix = prefix(self.position());
        match rendered.strip_prefix(prefix.as_str()) {
            Some(body) => body.to_owned(),
            None => rendered,
        }
    }
}
