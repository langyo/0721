//! The build script cannot link its own crate, so `build.rs` carries a
//! byte-for-byte copy of the identity parser (`i0721_build_identity_shim`).
//! The copy's TESTS live in `src/build_identity.rs` — the only place cargo
//! actually runs them (a build script is never a test target). This file is
//! the other half of that bargain: it pins that the two copies are the same
//! function body, so a fix landed in one and not the other reddens here
//! instead of shipping a validator that disagrees with its own tests.

/// Read a source file at RUNTIME, not `include_str!`: cargo's dep-info does
/// track `include_str!` targets, but only once a test binary has been built
/// against them — a `--reuse-target` cache can serve a stale binary and the
/// pin passes against an old snapshot. Reading on every run makes the pin
/// independent of the build cache's state.
fn source(relative: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

/// The function starting at `marker` (`pub fn <name>(`), from its signature
/// line to its closing brace.
fn function_in<'a>(source: &'a str, marker: &str) -> &'a str {
    let at = source
        .find(marker)
        .unwrap_or_else(|| panic!("{marker:?} not found"));
    let start = source[..at].rfind('\n').map_or(0, |nl| nl + 1);
    &source[start..]
}

/// A function in `src/build_identity.rs` by its signature marker.
fn lib_fn(marker: &str) -> String {
    function_in(&source("src/build_identity.rs"), marker).to_owned()
}

/// A function in `build.rs` by its signature marker (the shim's parser is
/// named `parse`; the ladder keeps its name).
fn shim_fn(marker: &str) -> String {
    function_in(&source("build.rs"), marker).to_owned()
}

/// Reduce a Rust function to the tokens that matter: strip line comments and
/// doc comments, collapse whitespace, and drop the SIGNATURE (name, `pub`,
/// parameter name) so only the BODY is compared — the build script's copy is
/// allowed to carry a different name (it is a private shim), but every
/// statement inside must match.
fn canonical(fn_src: &str) -> String {
    let mut out = String::new();
    for line in fn_src.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") {
            continue;
        }
        out.push_str(line.trim());
        out.push('\n');
        // The function ends at the first line that is exactly `}` at depth 0.
        if line.trim() == "}" && out.matches('{').count() == out.matches('}').count() {
            break;
        }
    }
    // Keep only the body: everything after the signature's opening brace.
    // Both copies take the parameter as `raw`, so the body compares as-is.
    let body_start = out.find('{').map_or(0, |at| at + 1);
    out[body_start..].trim().to_owned()
}

// The git helper is duplicated the same way (build script ↔ lib) and pinned
// the same way: a fix landed in one copy and not the other is exactly the
// drift this catches.
//
// MUT:git-in-copies-agree
#[test]
fn the_build_script_git_helper_is_the_library_git_helper() {
    assert_eq!(
        canonical(&lib_fn("fn git_in(")),
        canonical(&shim_fn("fn git_in(")),
        "build.rs's git_in and src/build_identity.rs have drifted apart"
    );
}

// MUT:hand-off-loop-copies-agree — the build script's hand-off LOOP (which
// names it tries, in what order, what it does on a malformed value) is a
// copy like the parser is; a lib-only edit to it used to pass every gate.
#[test]
fn the_build_script_hand_off_is_the_library_hand_off() {
    assert_eq!(
        canonical(&lib_fn("pub fn hand_off(")),
        canonical(&shim_fn("fn hand_off(")),
        "build.rs's hand_off and src/build_identity.rs have drifted apart"
    );
}

// MUT:ladder-copies-agree — text parity here is DEFENCE IN DEPTH only: a
// bug present in BOTH copies is invisible to it, which is why the ladder's
// behaviour is additionally driven through real repositories in the lib.
#[test]
fn the_build_script_ladder_is_the_library_ladder() {
    assert_eq!(
        canonical(&lib_fn("pub fn git_identity(")),
        canonical(&shim_fn("fn git_identity(")),
        "build.rs's git ladder and src/build_identity.rs have drifted apart"
    );
}

// MUT:parser-copies-agree — the build script's copy of the parser must equal
// the library's, token for token. Editing one without the other (the trap
// this file exists for) reddens this case.
#[test]
fn the_build_script_parser_is_the_library_parser() {
    assert_eq!(
        canonical(&lib_fn("pub fn parse_identity_token(")),
        canonical(&shim_fn("pub fn parse_identity_token(")),
        "build.rs's shim and src/build_identity.rs have drifted apart"
    );
}

// Three BUILD-TIME facts are baked into every binary: what the environment
// OFFERED as a hand-off (raw), what the build TOOK (parsed), and the final
// identity. Their consistency is what "a valid hand-off wins over git" means,
// asserted without ever consulting the test process's env (under `cargo test`
// that env IS the build env, so an env-derived expectation is self-referential
// and a build that silently ignored the variable stayed green).
//
//   offered parses     → taken == parsed(offer) AND identity == taken
//   offered malformed  → taken == None (refused), identity is git's
//   nothing offered     → taken == None, identity is git's
//
// MUT:hand-off-wins — a `hand_off()` that returns None while a VALID value
// was offered fails the first row; one that returns a hand-off but stamps
// git's answer instead fails the identity equality.
#[test]
fn a_valid_offered_hand_off_is_taken_and_stamped() {
    use i0721_server::build_identity::{
        baked_hand_off, hand_off_offered, parse_identity_token, stamped_identity,
    };
    let offered = hand_off_offered();
    let taken = baked_hand_off();
    match offered {
        Some(raw) => {
            let parsed = parse_identity_token(raw);
            assert_eq!(
                taken,
                parsed.as_deref(),
                "a VALID offer must be taken verbatim; a malformed one must be refused"
            );
            if let (Some(taken), Some(stamped)) = (taken, stamped_identity()) {
                assert_eq!(
                    taken, stamped,
                    "the taken hand-off must BE the stamped identity"
                );
            }
        }
        None => {
            assert_eq!(
                taken, None,
                "nothing was offered, so nothing may have been taken"
            );
        }
    }
}
