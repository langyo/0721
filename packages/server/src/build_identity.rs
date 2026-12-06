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

/// The hand-off the environment offered when this binary was built, in the
/// SAME canonical form [`baked_hand_off`] uses (parsed, not the caller's raw
/// text), or `None` when nothing usable was set. Together with
/// [`baked_hand_off`] it makes a build that IGNORED a valid variable
/// observable: an offer that exists must have been taken, and a malformed
/// variable is legitimately refused. The raw input is deliberately NOT kept —
/// a raw-vs-parsed distinction was unobservable from the tests.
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
        // MUT:separator-canonicalized — doubled separators collapse to one
        // (a hand-off with `::` must bake canonically, never verbatim).
        assert_eq!(
            parse_identity_token("release:stable::c0736c3").as_deref(),
            Some("release:stable:c0736c3")
        );
        assert_eq!(
            parse_identity_token("master:::c0736c3").as_deref(),
            Some("master:c0736c3")
        );
        // MUT:agrees-with-the-panel-parser — the PANEL row reads the same
        // hand-off through `packages/webui/src/lib/buildIdentity.ts`, which
        // carries these SAME rows. Only trailing colons are stripped; edge
        // whitespace is left verbatim on both sides (a `.trim()` on either
        // side alone would print two different branch names for one build).
        for (raw, expected) in [
            ("foo :0123456", "foo :0123456"),
            ("a b :c0736c3", "a b :c0736c3"),
            (":: :0123456", ":: :0123456"),
        ] {
            assert_eq!(
                parse_identity_token(raw).as_deref(),
                Some(expected),
                "the panel parser answers {expected:?} for {raw:?}"
            );
        }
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
        // MUT:panel-wins-over-the-alias — when BOTH are valid, PANEL wins.
        // Panels and engines must never disagree about which variable carries
        // the identity, and this is the case that says so; without it the key
        // ORDER was unpinned (swapping the two names passed every gate).
        assert_eq!(
            super::hand_off(vars(&[
                ("PANEL_BUILD_IDENTITY", "master:c0736c3"),
                ("I0721_BUILD_IDENTITY", "feat:x:0a1b2c3"),
            ]))
            .as_deref(),
            Some("master:c0736c3"),
            "PANEL wins over the server-local alias when both parse"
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

    // ── The git ladder, driven through REAL repositories ──────────────────
    // Parity pins the two copies equal; these pin the BEHAVIOUR. Text parity
    // alone let three mutations through (reviewer-proven): a detached tip
    // ahead of its branch labelled with that branch's name, `remotes/origin/`
    // leaking into the row, and a doubled separator baking verbatim.

    /// Build a throwaway repository and return its path. `setup` receives
    /// the path and drives git itself.
    ///
    /// A closed world: every git call runs with the host's global/system
    /// config disabled. A global `core.hooksPath` (this workspace injects
    /// one with a repository-attribution guard) would otherwise run foreign
    /// hooks on each `commit` and refuse — a false red on the host lane that
    /// has nothing to do with the ladder.
    fn repo(setup: impl FnOnce(&std::path::Path)) -> std::path::PathBuf {
        use std::process::Command;
        let dir = std::env::temp_dir().join(format!(
            "i0721-id-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["init", "-q", "-b", "master"]);
        run(&[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "one",
        ]);
        run(&[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "two",
        ]);
        // Detach at once: a checked-out branch refuses `branch -f` / `-D`,
        // and every ladder case below wants a detached HEAD anyway.
        run(&["checkout", "-q", "--detach"]);
        setup(&dir);
        dir
    }

    fn git_at(dir: &std::path::Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    // MUT:detached-tip-must-match — a detached HEAD is labelled with the
    // default branch's name ONLY when it IS that branch's tip; a tip that is
    // merely CONTAINED in the branch (an unpushed commit) is `detached`.
    #[test]
    fn a_detached_tip_ahead_of_the_branch_is_detached_not_mislabelled() {
        // `origin/HEAD -> origin/master` is what OPENS the tip-match loop;
        // without it the loop is skipped entirely and a `detached` answer
        // comes from the `name-rev → undefined` fallback instead — the test
        // would pass without the equality check ever running.
        let dir = repo(|dir| {
            let head = git_at(dir, &["rev-parse", "HEAD"]);
            git_at(dir, &["update-ref", "refs/remotes/origin/master", "HEAD~1"]);
            git_at(
                dir,
                &[
                    "symbolic-ref",
                    "refs/remotes/origin/HEAD",
                    "refs/remotes/origin/master",
                ],
            );
            // Local master one commit BEHIND the detached HEAD; the remote too.
            git_at(dir, &["branch", "-f", "master", "HEAD~1"]);
            let _ = head;
        });
        let two = git_at(&dir, &["rev-parse", "HEAD"]);
        let short = two[..7].to_owned();
        assert_eq!(
            super::git_identity(&dir).as_deref(),
            Some(format!("detached:{short}").as_str()),
            "HEAD is not master's tip, so master's name must NOT be claimed"
        );
        // The honest positive, through the SAME loop: move HEAD onto the tip
        // that both refs name. With a local branch present the loop resolves
        // on `refs/heads/master`.
        git_at(&dir, &["checkout", "-q", "--detach", "master"]);
        let one = git_at(&dir, &["rev-parse", "HEAD"]);
        let short = one[..7].to_owned();
        assert_eq!(
            super::git_identity(&dir).as_deref(),
            Some(format!("master:{short}").as_str())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // MUT:remote-tip-names-the-branch — a checkout with NO local branch whose
    // detached HEAD IS the remote-tracking tip (every `actions/checkout` /
    // deploy-checkout shape) is labelled with the branch's name via the
    // `refs/remotes/origin/{name}` arm. Dropping that arm — from both copies
    // at once, so parity cannot see it — used to ship green and degraded
    // these checkouts to `detached:` (reviewer-proven).
    #[test]
    fn a_detached_head_at_the_remote_tip_with_no_local_branch_takes_the_branch_name() {
        let dir = repo(|dir| {
            let head = git_at(dir, &["rev-parse", "HEAD"]);
            git_at(dir, &["update-ref", "refs/remotes/origin/master", &head]);
            git_at(
                dir,
                &[
                    "symbolic-ref",
                    "refs/remotes/origin/HEAD",
                    "refs/remotes/origin/master",
                ],
            );
            git_at(dir, &["branch", "-q", "-D", "master"]);
        });
        let head = git_at(&dir, &["rev-parse", "HEAD"]);
        let short = head[..7].to_owned();
        assert!(
            git_at(&dir, &["for-each-ref", "refs/heads"]).is_empty(),
            "fixture: no local branch exists"
        );
        assert_eq!(
            super::git_identity(&dir).as_deref(),
            Some(format!("master:{short}").as_str()),
            "the remote-tracking tip names the branch"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // MUT:depth-suffix-stripped — `name-rev` names an ANCESTOR of a ref as
    // `master~2`; an old deploy or stale CI checkout sits exactly there and
    // must still read `master:<hash>`, never `master~2:<hash>`. The fixture
    // asserts `name-rev` really answers with the suffix before checking the
    // strip, so the test cannot pass by never reaching it.
    #[test]
    fn a_name_rev_depth_suffix_is_stripped() {
        // Detached at HEAD~1 while master still names the tip: name-rev says
        // `master~1` (the local branch exists, so no `remotes/` prefix here).
        let dir = repo(|dir| {
            git_at(dir, &["checkout", "-q", "--detach", "HEAD~1"]);
        });
        let raw = git_at(
            &dir,
            &["name-rev", "--name-only", "--exclude=refs/tags/*", "HEAD"],
        );
        assert_eq!(
            raw, "master~1",
            "fixture must reach name-rev with a depth suffix"
        );
        let short = git_at(&dir, &["rev-parse", "--short=7", "HEAD"]);
        assert_eq!(
            super::git_identity(&dir).as_deref(),
            Some(format!("master:{short}").as_str()),
            "the `~N` suffix is stripped"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // MUT:attached-prefix-stripped — the OTHER arm: an ATTACHED checkout whose
    // branch is literally named `remotes/origin/x` (a legal ref shape) gets
    // its prefix stripped too, so the row matches the panel's vite ladder.
    // `a_name_rev_answer…` covers the detached arm only; dropping this strip
    // used to leave every behaviour test green.
    #[test]
    fn an_attached_branch_named_like_a_remote_ref_loses_the_prefix() {
        let dir = repo(|dir| {
            git_at(dir, &["checkout", "-q", "-b", "remotes/origin/weird"]);
        });
        let short = git_at(&dir, &["rev-parse", "--short=7", "HEAD"]);
        assert_eq!(
            git_at(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]),
            "remotes/origin/weird",
            "fixture: the ATTACHED arm is the one under test"
        );
        assert_eq!(
            super::git_identity(&dir).as_deref(),
            Some(format!("weird:{short}").as_str()),
            "the attached arm strips the prefix too"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // MUT:origin-prefix-stripped — `name-rev` may answer `remotes/origin/x`;
    // the row must carry the bare branch, like the panel's vite ladder.
    // Reachable only when the tip-match loop does NOT resolve: `origin/HEAD`
    // names a branch whose tip is NOT HEAD, the local branch is gone, and
    // `name-rev` finds HEAD under a DIFFERENT remote-tracking ref.
    #[test]
    fn a_name_rev_answer_loses_its_remotes_origin_prefix() {
        let dir = repo(|dir| {
            let head = git_at(dir, &["rev-parse", "HEAD"]);
            git_at(dir, &["update-ref", "refs/remotes/origin/master", &head]);
            // A second remote branch, one commit back, is what origin/HEAD names —
            // so the tip-match loop looks for `dev`, misses, and falls through.
            git_at(dir, &["update-ref", "refs/remotes/origin/dev", "HEAD~1"]);
            git_at(
                dir,
                &[
                    "symbolic-ref",
                    "refs/remotes/origin/HEAD",
                    "refs/remotes/origin/dev",
                ],
            );
            git_at(dir, &["branch", "-q", "-D", "master"]);
        });
        let head = git_at(&dir, &["rev-parse", "HEAD"]);
        let short = head[..7].to_owned();
        // The precondition that makes this case load-bearing: name-rev itself
        // answers with the prefix the ladder must strip.
        let raw = git_at(
            &dir,
            &["name-rev", "--name-only", "--exclude=refs/tags/*", "HEAD"],
        );
        assert_eq!(raw, "remotes/origin/master", "fixture must reach name-rev");
        let got = super::git_identity(&dir).expect("a repository yields an identity");
        assert_eq!(got, format!("master:{short}"), "the prefix is stripped");
        let _ = std::fs::remove_dir_all(&dir);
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
            "master:c0736c",  // 6 hex: one below the floor
            "master:C0736C3", // uppercase hash
            "master:zzzzzzz", // non-hex
            "master:12345678901234567890123456789012345678901", // 41 hex
        ] {
            assert!(
                parse_identity_token(bad).is_none(),
                "{bad:?} must not become an identity"
            );
        }
    }
}
