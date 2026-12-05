//! Print the build identity `build.rs` would stamp for the repository at
//! `cwd` (or the path given as the only argument): `<branch>:<hash7>`, or
//! nothing (exit 1) when the directory is not a repository.
//!
//! Exists so a hand-driven container build can pass the SAME value the build
//! script would resolve, instead of hand-rolling `git rev-parse --abbrev-ref
//! HEAD` — which yields the literal `HEAD` on a detached checkout (the
//! normal worktree shape), a VALID token that would silently mislabel the
//! status bar's engine row.
//!
//! ```sh
//! PANEL_BUILD_IDENTITY="$(cargo run -q -p i0721-server --bin i0721-build-identity)" \
//!   docker compose up -d --build
//! ```

fn main() {
    let root = std::env::args_os()
        .nth(1)
        .map_or_else(std::env::current_dir, |p| Ok(std::path::PathBuf::from(p)))
        .expect("cwd");
    match i0721_server::build_identity::git_identity(&root) {
        Some(identity) => println!("{identity}"),
        None => {
            eprintln!("{}: not a git repository", root.display());
            std::process::exit(1);
        }
    }
}
