//! Build script: stamp the engine's git identity into the binary.
//!
//! The panel footer prints `<semver> <branch>:<hash7>` from a value vite bakes
//! at build time (`packages/webui/src/lib/buildIdentity.ts`). The ENGINE row
//! must carry the same shape, but the server has no vite: a Docker build has
//! no `.git` either, so the ladder mirrors the panel's exactly —
//! `I0721_BUILD_IDENTITY` (the container hand-off, validated) first, then
//! git read from the tree, then nothing. "Nothing" is honest: `/api/health`
//! then omits the field and the footer degrades to the bare version rather
//! than inventing a branch name.
//!
//! Why not `CARGO_PKG_VERSION` alone: two builds of the same `0.4.0` are
//! indistinguishable without the commit, which is the whole point of the row.

use std::process::Command;
use std::sync::LazyLock;

/// `<branch>:<hash7..40>`, single colon, lowercase hex hash. The branch may
/// itself contain colons (the split is on the LAST one) — the panel's rule.
fn parse_identity_token(raw: &str) -> Option<String> {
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

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status.success().then_some(())?;
    String::from_utf8(out.stdout)
        .ok()
        .map(|s| s.trim().to_owned())
}

/// The git ladder, identical to the panel's: short hash, then the branch —
/// or, when HEAD is detached, the default branch's name if HEAD is exactly
/// its tip, else `name-rev` with `~N` depth stripped.
fn git_identity() -> Option<String> {
    let short = git(&["rev-parse", "--short=7", "HEAD"])?;
    if !(7..=40).contains(&short.len()) || !short.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let commit = short.to_lowercase();
    let mut branch = git(&["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    if branch.is_empty() || branch == "HEAD" {
        if let Some(sym) = git(&["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]) {
            let name = sym.split('/').skip(1).collect::<Vec<_>>().join("/");
            if !name.is_empty() && name != "HEAD" {
                if let Some(head) = git(&["rev-parse", "HEAD"]) {
                    for reference in [
                        format!("refs/heads/{name}"),
                        format!("refs/remotes/origin/{name}"),
                    ] {
                        if git(&["rev-parse", "--verify", &reference]).as_deref()
                            == Some(head.as_str())
                        {
                            return Some(format!("{name}:{commit}"));
                        }
                    }
                }
            }
        }
        branch =
            git(&["name-rev", "--name-only", "--exclude=refs/tags/*", "HEAD"]).unwrap_or_default();
        branch = branch
            .trim_end_matches(|c: char| c.is_ascii_digit())
            .trim_end_matches('~')
            .to_owned();
        // `~N` stripped above; `^N` too, and the origin prefix either way.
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

/// The resolved identity: env hand-off, then git, then `None`. Cached so the
/// `rerun-if-changed` advice and the stamped value come from ONE read.
static IDENTITY: LazyLock<Option<String>> = LazyLock::new(|| {
    if let Some(raw) = std::env::var_os("I0721_BUILD_IDENTITY") {
        if let Some(parsed) = raw.to_str().and_then(parse_identity_token) {
            return Some(parsed);
        }
        // A malformed hand-off falls THROUGH to git, never bakes a bogus identity.
    }
    git_identity()
});

fn main() {
    println!("cargo:rerun-if-env-changed=I0721_BUILD_IDENTITY");
    println!("cargo:rerun-if-changed=.git/HEAD");
    if let Some(reference) = git(&["symbolic-ref", "-q", "HEAD"]) {
        // A commit rewrites the branch ref, not `.git/HEAD`: watch the file
        // that actually moves so an incremental build never keeps a stale one.
        if let Some(path) = git(&["rev-parse", "--git-path", &reference]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    match IDENTITY.as_deref() {
        Some(identity) => println!("cargo:rustc-env=I0721_BUILD_IDENTITY={identity}"),
        None => println!("cargo:rustc-env=I0721_BUILD_IDENTITY="),
    }
}

#[cfg(test)]
mod tests {
    use super::parse_identity_token;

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
            Some(full.as_str())
        );
    }

    #[test]
    fn refuses_every_malformed_shape_instead_of_baking_it() {
        for bad in [
            "",
            "master",
            ":c0736c3",
            "master:",
            "master:c0736",
            "master:C0736C3",
            "master:zzzzzzz",
        ] {
            assert!(
                parse_identity_token(bad).is_none(),
                "{bad:?} must not become an identity"
            );
        }
    }
}
