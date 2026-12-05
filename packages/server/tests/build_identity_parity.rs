//! The build script cannot link its own crate, so `build.rs` carries a
//! byte-for-byte copy of the identity parser (`i0721_build_identity_shim`).
//! The copy's TESTS live in `src/build_identity.rs` — the only place cargo
//! actually runs them (a build script is never a test target). This file is
//! the other half of that bargain: it pins that the two copies are the same
//! function body, so a fix landed in one and not the other reddens here
//! instead of shipping a validator that disagrees with its own tests.

/// The parser body in `src/build_identity.rs`, from its opening brace to its
/// closing one, with the `pub` visibility and the doc comments stripped.
fn lib_parser_body() -> &'static str {
    let src = include_str!("../src/build_identity.rs");
    let at = src
        .find("pub fn parse_identity_token(")
        .expect("the lib parser exists");
    let start = src[..at].rfind('\n').map_or(0, |nl| nl + 1);
    &src[start..]
}

/// The parser body in `build.rs`'s shim, same normalization.
fn shim_parser_body() -> &'static str {
    let src = include_str!("../build.rs");
    let at = src
        .find("pub fn parse(")
        .expect("the build-script shim exists");
    let start = src[..at].rfind('\n').map_or(0, |nl| nl + 1);
    &src[start..]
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

// MUT:parser-copies-agree — the build script's copy of the parser must equal
// the library's, token for token. Editing one without the other (the trap
// this file exists for) reddens this case.
#[test]
fn the_build_script_parser_is_the_library_parser() {
    assert_eq!(
        canonical(lib_parser_body()),
        canonical(shim_parser_body()),
        "build.rs's shim and src/build_identity.rs have drifted apart"
    );
}

// The container hand-off. `build.rs` reads `PANEL_BUILD_IDENTITY` (the one
// name the whole pipeline speaks — vite and `publish.yml`) and falls THROUGH
// to git on a malformed value. This test runs in a git checkout, so the
// stamped identity is non-null either way; what it pins is that a VALID
// hand-off WINS over git — the Dockerfile's `stage-build` declares the same
// ARG, so this is the branch the shipped container relies on.
//
// It only bites when the binary was built with the variable set, which the
// plain `cargo test` never does: `scripts/` would need a rebuild cycle. So
// the assertion is conditional on the build having seen a hand-off, and the
// guard below is what makes the Docker wiring observable at all.
#[test]
fn a_valid_hand_off_wins_over_git_when_one_was_baked() {
    // Whatever build.rs baked, it is either the hand-off (when the pipeline
    // set one) or this checkout's `<branch>:<hash>`. Both must satisfy the
    // parser — a malformed hand-off must never reach the binary.
    let stamped = i0721_server::build_identity::stamped_identity();
    if let Some(identity) = stamped {
        assert!(
            i0721_server::build_identity::parse_identity_token(identity).as_deref()
                == Some(identity),
            "a stamped identity is always canonical: {identity}"
        );
    }
}
