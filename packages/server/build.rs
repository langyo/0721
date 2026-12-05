//! Build script: stamp the engine's git identity into the binary.
//!
//! The panel footer prints `<semver> <branch>:<hash7>` from a value vite bakes
//! at build time (`packages/webui/src/lib/buildIdentity.ts`). The ENGINE row
//! must carry the same shape, but the server has no vite — and a Docker
//! build has no `.git` either. So the ladder mirrors the panel's exactly:
//! the container hand-off first, then git read from the tree, then nothing.
//! "Nothing" is honest: `/api/health` omits the identity and the footer
//! degrades to the bare version rather than inventing a branch name.
//!
//! The validator lives in `src/build_identity.rs` (not here): cargo never
//! adds a test target for a build script, so a `#[cfg(test)]` in this file
//! would compile and never run.
//!
//! Why not `CARGO_PKG_VERSION` alone: two builds of the same `0.4.0` are
//! indistinguishable without the commit, which is the whole point of the row.

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status.success().then_some(())?;
    String::from_utf8(out.stdout)
        .ok()
        .map(|s| s.trim().to_owned())
}

use i0721_build_identity_shim::parse_identity_token;

/// A copy of `src/build_identity.rs::git_in` (pinned equal by the parity test).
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

/// A copy of `src/build_identity.rs::git_identity` (a build script cannot
/// link its crate); `tests/build_identity_parity.rs` pins the two equal.
fn git_identity(root: &std::path::Path) -> Option<String> {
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

/// The container hand-off. `PANEL_BUILD_IDENTITY` is the one name the whole
/// pipeline already speaks (vite reads it, `publish.yml` passes it), so the
/// engine and the panel can never disagree about which variable carries the
/// identity. `I0721_BUILD_IDENTITY` stays as a server-local alias for
/// hand-driven builds; a malformed value falls THROUGH to git, never bakes.
/// A copy of `src/build_identity.rs::hand_off` (a build script cannot link
/// its crate); `tests/build_identity_parity.rs` pins the two equal — the
/// LOOP included, not just the parser it calls (a lib-only edit to the loop
/// used to pass every gate because this copy was never compared).
fn hand_off(get: impl Fn(&str) -> Option<String>) -> Option<String> {
    for key in ["PANEL_BUILD_IDENTITY", "I0721_BUILD_IDENTITY"] {
        if let Some(parsed) = get(key).and_then(|raw| parse_identity_token(&raw)) {
            return Some(parsed);
        }
    }
    None
}

fn main() {
    for key in ["PANEL_BUILD_IDENTITY", "I0721_BUILD_IDENTITY"] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    // Watch the files that actually MOVE on a commit, by RESOLVED path: in a
    // worktree `.git` is a file and the real `HEAD` lives under
    // `.git/worktrees/<name>/HEAD`, so a bare `.git/HEAD` decorator would
    // point at nothing (cargo silently skips a missing path). Both the
    // resolved `HEAD` and the branch ref are watched:
    //   * ATTACHED: a commit rewrites the ref `HEAD` points at, not `HEAD`;
    //   * DETACHED: `symbolic-ref` is empty and the hash lives in `HEAD`.
    if let Some(path) = git(&["rev-parse", "--git-path", "HEAD"]) {
        println!("cargo:rerun-if-changed={path}");
    }
    if let Some(reference) = git(&["symbolic-ref", "-q", "HEAD"]) {
        if let Some(path) = git(&["rev-parse", "--git-path", &reference]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    // Bake what THIS build took as the hand-off, next to the identity it
    // stamped, so a test can assert "the hand-off won" against build-time
    // facts — never against the test process's own environment, which under
    // `cargo test` IS the build environment and would make the assertion
    // self-referential (a build that silently ignored the variable stayed
    // green for exactly that reason).
    // The RAW hand-off the environment offered (first set variable,
    // verbatim, BEFORE parsing) — so a build that silently IGNORES a set and
    // VALID variable is observable: the test re-parses the offered value with
    // the same parser and, when it parses, requires that it was taken. A
    // malformed offer is legitimately refused (and that is pinned by the
    // parser's own tests), so no env is consulted at test time.
    //
    // The raw value rides in the binary, so this variable must carry ONLY a
    // build identity — never anything secret. `/api/health` exposes the
    // validated token alone; this raw copy is dead-code-eliminated from the
    // shipped binary (only the tests read it).
    // The RAW value of the variable `hand_off` will actually ADOPT — the same
    // first-that-PARSES rule, not merely the first that is set. Taking the
    // first set variable made the two disagree exactly in the state the
    // ladder's own doc comment blesses ("a malformed PANEL is skipped, not
    // fatal"): PANEL=`garbage` + a valid alias baked `garbage` as the offer
    // while adopting the alias, and the parity pin that compares them then
    // reddened on correct code.
    let hand_off_offered = ["PANEL_BUILD_IDENTITY", "I0721_BUILD_IDENTITY"]
        .iter()
        .filter_map(|key| std::env::var_os(key))
        .find_map(|raw| {
            let text = raw.to_str()?.to_owned();
            parse_identity_token(&text).map(|_| text)
        });
    let baked_hand_off =
        hand_off(|key| std::env::var_os(key).and_then(|v| v.to_str().map(str::to_owned)));
    let identity = baked_hand_off
        .clone()
        .or_else(|| git_identity(std::path::Path::new(".")));
    match baked_hand_off.as_deref() {
        Some(hand_off) => println!("cargo:rustc-env=I0721_BUILD_HAND_OFF={hand_off}"),
        None => println!("cargo:rustc-env=I0721_BUILD_HAND_OFF="),
    }
    match hand_off_offered.as_deref() {
        Some(offered) => println!("cargo:rustc-env=I0721_BUILD_HAND_OFF_OFFERED={offered}"),
        None => println!("cargo:rustc-env=I0721_BUILD_HAND_OFF_OFFERED="),
    }
    match identity.as_deref() {
        Some(identity) => println!("cargo:rustc-env=I0721_BUILD_IDENTITY={identity}"),
        None => println!("cargo:rustc-env=I0721_BUILD_IDENTITY="),
    }
}

/// A build script cannot link its own crate, so the parser is duplicated
/// here byte-for-byte from `src/build_identity.rs` — which is where its
/// tests live and run. `tests/build_identity_parity.rs` pins that the two
/// copies agree, so they cannot drift.
mod i0721_build_identity_shim {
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
}
