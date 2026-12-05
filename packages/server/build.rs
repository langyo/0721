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

/// The git ladder, identical to the panel's: short hash, then the branch —
/// or, when HEAD is detached, the default branch's name if HEAD is exactly
/// its tip, else `name-rev` with `~N` / `^N` depth stripped.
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
fn hand_off() -> Option<String> {
    for key in ["PANEL_BUILD_IDENTITY", "I0721_BUILD_IDENTITY"] {
        if let Some(raw) = std::env::var_os(key) {
            if let Some(parsed) = raw.to_str().and_then(i0721_build_identity_shim::parse) {
                return Some(parsed);
            }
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
    let identity = hand_off().or_else(git_identity);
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
    pub fn parse(raw: &str) -> Option<String> {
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
