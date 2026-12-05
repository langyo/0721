//! The engine's build identity — `<branch>:<hash7..40>`, the shape the panel
//! footer bakes at vite time (`packages/webui/src/lib/buildIdentity.ts`), so
//! the status bar's two rows are distinguishable the same way.
//!
//! This module lives in `src/` rather than in `build.rs` on purpose: cargo
//! builds a build script ONLY as a build-script target and never adds a test
//! target for it, so a `#[cfg(test)]` inside `build.rs` compiles but never
//! runs. Keeping the parser here means the shape rules are pinned by tests
//! that actually execute.

/// Validate a build-identity token: `<branch>:<hash7..40>`, split on the
/// LAST colon (a branch may itself contain colons), lowercase hex only.
/// Returns the canonical form, or `None` for every malformed shape — a
/// malformed hand-off must fall THROUGH to the git ladder, never bake.
#[must_use]
pub fn parse_identity_token(raw: &str) -> Option<String> {
    let token = raw.trim();
    let split_at = token.rfind(':')?;
    let branch = token[..split_at].trim_end_matches(':');
    let hash = &token[split_at + 1..];
    if branch.is_empty() {
        return None;
    }
    if !(7..=40).contains(&hash.len()) || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    if hash != hash.to_lowercase() {
        return None;
    }
    Some(format!("{branch}:{}", hash.to_lowercase()))
}

/// The identity the running binary was stamped with, or `None` when the
/// build had neither a hand-off nor git (`build.rs` bakes an empty string).
#[must_use]
pub fn stamped_identity() -> Option<&'static str> {
    match env!("I0721_BUILD_IDENTITY") {
        "" => None,
        identity => Some(identity),
    }
}

#[cfg(test)]
mod tests {
    use super::parse_identity_token;

    // MUT:identity-shape-accept — the panel's shape, with the split on the
    // LAST colon so a branch containing a colon still parses.
    #[test]
    fn accepts_the_panel_shape_and_splits_on_the_last_colon() {
        assert_eq!(
            parse_identity_token("master:c0736c3").as_deref(),
            Some("master:c0736c3")
        );
        // A 40-hex commit under a branch that itself contains a slash — a
        // hand-written test vector, not a real commit.
        let full = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d".to_ascii_lowercase();
        assert_eq!(
            parse_identity_token(&format!("feat/x:{full}")).as_deref(),
            Some(format!("feat/x:{full}").as_str()),
            "the branch (slash and all) survives; only the LAST colon splits"
        );
        assert_eq!(
            parse_identity_token("  master:c0736c3  ").as_deref(),
            Some("master:c0736c3"),
            "surrounding whitespace is trimmed, not baked"
        );
        // The case the LAST-colon rule exists for: the branch itself carries a
        // colon, so a first-colon split would hand the hash the rest of the
        // branch and refuse it.
        assert_eq!(
            parse_identity_token("release:stable:c0736c3").as_deref(),
            Some("release:stable:c0736c3")
        );
    }

    // MUT:identity-shape-refuse — every malformed shape falls through to
    // `None` (and so to the git ladder) instead of being baked as-is.
    #[test]
    fn refuses_every_malformed_shape_instead_of_baking_it() {
        for bad in [
            "",
            "master",
            ":c0736c3",
            "master:",
            "master:c0736",                                     // too short
            "master:C0736C3",                                   // uppercase hash
            "master:zzzzzzz",                                   // non-hex
            "master:12345678901234567890123456789012345678901", // 41 hex
        ] {
            assert!(
                parse_identity_token(bad).is_none(),
                "{bad:?} must not become an identity"
            );
        }
    }
}
