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

/// The container hand-off, read from a variable map: `PANEL_BUILD_IDENTITY`
/// first — the ONE name the whole pipeline speaks (vite reads it,
/// `publish.yml` passes it, the compose files thread it), so engine and
/// panel can never disagree about which variable carries the identity —
/// then `I0721_BUILD_IDENTITY` as a server-local alias. A value that is set
/// but malformed is SKIPPED (the next name is tried), never baked and never
/// allowed to stop the ladder; `None` when nothing parses, which is the
/// caller's signal to fall through to git.
///
/// Both the build script and the health test call THIS function, so the two
/// cannot drift on what counts as a hand-off (a test that re-derived the
/// ladder once disagreed with the build on "set-but-malformed").
pub fn hand_off(get: impl Fn(&str) -> Option<String>) -> Option<String> {
    for key in ["PANEL_BUILD_IDENTITY", "I0721_BUILD_IDENTITY"] {
        if let Some(parsed) = get(key).and_then(|raw| parse_identity_token(&raw)) {
            return Some(parsed);
        }
    }
    None
}

/// Run `git` in `cwd` and return its trimmed stdout, or `None` when git is
/// missing, the directory is not a repository, or the command fails.
fn git_in(cwd: &std::path::Path, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .ok()?;
    out.status.success().then_some(())?;
    String::from_utf8(out.stdout)
        .ok()
        .map(|s| s.trim().to_owned())
}

/// The git ladder, identical to the panel's (`buildIdentity.ts`): the short
/// hash, then the branch — or, when HEAD is detached, the default branch's
/// name when HEAD is exactly its tip, else `name-rev` with `~N` / `^N`
/// depth stripped. `None` when `root` is not a repository.
///
/// `build.rs` carries a copy (it cannot link the crate) pinned to this one
/// by `tests/build_identity_parity.rs`; `cargo run -p i0721-server --bin
/// i0721-build-identity` prints THIS function's answer, so a hand-driven
/// container build can pass the exact value the build script would have
/// stamped instead of hand-rolling `rev-parse --abbrev-ref HEAD` — which
/// yields the literal `HEAD` on a detached checkout, a VALID token that
/// would silently mislabel the footer.
#[must_use]
pub fn git_identity(root: &std::path::Path) -> Option<String> {
    let short = git_in(root, &["rev-parse", "--short=7", "HEAD"])?;
    if !(7..=40).contains(&short.len()) || !short.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let commit = short.to_lowercase();
    let mut branch = git_in(root, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    if branch.is_empty() || branch == "HEAD" {
        if let Some(sym) = git_in(
            root,
            &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
        ) {
            let name = sym.split('/').skip(1).collect::<Vec<_>>().join("/");
            if !name.is_empty() && name != "HEAD" {
                if let Some(head) = git_in(root, &["rev-parse", "HEAD"]) {
                    for reference in [
                        format!("refs/heads/{name}"),
                        format!("refs/remotes/origin/{name}"),
                    ] {
                        if git_in(root, &["rev-parse", "--verify", &reference]).as_deref()
                            == Some(head.as_str())
                        {
                            return Some(format!("{name}:{commit}"));
                        }
                    }
                }
            }
        }
        branch = git_in(
            root,
            &["name-rev", "--name-only", "--exclude=refs/tags/*", "HEAD"],
        )
        .unwrap_or_default();
        branch = branch
            .split('~')
            .next()
            .unwrap_or(&branch)
            .split('^')
            .next()
            .unwrap_or(&branch)
            .trim_start_matches("remotes/origin/")
            .to_owned();
    } else {
        branch = branch.trim_start_matches("remotes/origin/").to_owned();
    }
    if branch.is_empty() || branch == "undefined" {
        branch = "detached".to_owned();
    }
    Some(format!("{branch}:{commit}"))
}

/// The RAW hand-off value the environment offered when this binary was
/// built (verbatim, before parsing), or `None` when no hand-off variable
/// was set. Together with [`baked_hand_off`] this makes a build that
/// IGNORED a set variable observable: when the offered value PARSES, it must
/// have been taken; a malformed offer is legitimately refused.
#[must_use]
pub fn hand_off_offered() -> Option<&'static str> {
    match env!("I0721_BUILD_HAND_OFF_OFFERED") {
        "" => None,
        offered => Some(offered),
    }
}

/// The hand-off THIS build took (`<branch>:<hash>`), or `None` when the
/// identity came from git. Baked by `build.rs` next to
/// [`stamped_identity`], so "a valid hand-off wins over git" is an assertion
/// about two BUILD-TIME facts rather than about the test process's env.
#[must_use]
pub fn baked_hand_off() -> Option<&'static str> {
    match env!("I0721_BUILD_HAND_OFF") {
        "" => None,
        hand_off => Some(hand_off),
    }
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

    // MUT:hand-off-ladder — PANEL wins when valid; a set-but-malformed PANEL
    // is skipped and the alias is still tried; nothing valid → None (git).
    #[test]
    fn the_hand_off_ladder_skips_a_malformed_value_and_tries_the_next_name() {
        // Owned map, so the closure owns its data (no borrowed lifetime).
        let vars = |m: &[(&str, &str)]| {
            let m: std::collections::HashMap<String, String> = m
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect();
            move |k: &str| m.get(k).cloned()
        };
        assert_eq!(
            super::hand_off(vars(&[("PANEL_BUILD_IDENTITY", "master:c0736c3")])).as_deref(),
            Some("master:c0736c3")
        );
        assert_eq!(
            super::hand_off(vars(&[
                ("PANEL_BUILD_IDENTITY", "garbage"),
                ("I0721_BUILD_IDENTITY", "feat:x:0a1b2c3"),
            ]))
            .as_deref(),
            Some("feat:x:0a1b2c3"),
            "a malformed PANEL is skipped, not fatal"
        );
        assert_eq!(
            super::hand_off(vars(&[("PANEL_BUILD_IDENTITY", "garbage")])),
            None,
            "nothing valid parses → fall through to git"
        );
        assert_eq!(
            super::hand_off(vars(&[("PANEL_BUILD_IDENTITY", "")])),
            None,
            "the Dockerfile's empty default is not an identity"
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
