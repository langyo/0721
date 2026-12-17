//! The router assembly — `app(state)` for serving, `router(state)` for
//! oneshot tests (the ayane split).
//!
//! Two API lanes share the tree: the WebSocket JSON-RPC surface at
//! `/api/rpc` (the webui's primary API) and a deliberately TINY REST
//! whitelist — `/api/health` (probes + container healthcheck), the
//! password login (the bootstrap: it mints the JWT every later call,
//! WS included, rides), the multipart upload (binary bodies do not
//! belong on a JSON control lane), and `/media/{key}` (large binary
//! serving). The REST whitelist carries NO API version segment
//! (`api::router`), and the versioned addresses it used to answer on
//! stay mounted as a transition alias (see below). Every other former
//! `/api/v1` route lives on as an RPC method (`rpc.rs`); unknown `/api`
//! paths answer 404 JSON (the fallback's API-territory rule).
//!
//! Two things sit OUTSIDE the version segment. The OAuth redirect/callback
//! pair is mounted at `/api/auth/oauth` ([`api::oauth_router`]), because
//! those two URLs are the ones an identity provider is configured with and
//! a protocol version belongs to the conversation, not to the address. And
//! the whole REST whitelist is mounted at `/api` ([`api::router`]) — user
//! ruling 2026-12-03: an address is a contract that other people's links
//! and registrations point at, so it does not move when we revise the wire
//! format.
//!
//! Both former versioned mounts survive as transition aliases — the same
//! router values mounted a second time, so the prefixes cannot drift —
//! until every client (and every share link already handed out) has moved
//! and every deployment's registered `redirect_uri` is updated. The
//! removal conditions are written at those two nests.

use axum::routing::get;
use axum::Router;
use tower_http::compression::predicate::SizeAbove;
use tower_http::compression::CompressionLayer;

use plana_error_landing::ErrorLanding;

use crate::api;
use crate::config::Config;
use crate::media;
use crate::rpc;
use crate::state::AppState;
use crate::static_files;

/// The complete app: the router plus the body limit and the dynamic
/// gzip layer. The predicate deliberately drops tower-http's default
/// "skip images" rule — the gzip-test branch's intent was compressing
/// the dynamically served media responses themselves for clients that
/// advertise `Accept-Encoding: gzip` (bodies above 1 KiB only; smaller
/// ones lose more to gzip framing than they gain).
pub fn app(state: AppState) -> Router {
    // The body cap is per-lane, not per-app:
    //   * the image service (`/api/files`) carries the 16 MiB cap on its own
    //     nest (`api::router`);
    //   * the publication lane carries its own, larger cap (`api::dist_router`).
    // A router-wide `RequestBodyLimitLayer` would clamp every artifact to the
    // image limit, which is exactly the defect this split removes.
    router(state)
        // The plana self-geo facility (`/geo/self`): default-closed, the
        // plana deployment store decides. Same-origin for this webui's own
        // theme clock; CORS `*` for the family's other hikari surfaces.
        //
        // TRUST MODEL (declared divergence, ledger follow-up): the route
        // resolves the visitor from the rightmost `X-Forwarded-For` entry
        // with NO peer-trust gate — plana's audited display-only
        // attribution semantics (`detect_network` reads the same way;
        // authentication never reads it). A client can therefore choose its
        // own sun-clock position, which is self-selection, not a security
        // boundary. 0721's own auth lane keeps its trusted-proxy model
        // (`effective_client_ip`); gating the geo route on trusted proxies
        // is a plana follow-up slice.
        .merge(plana::rpc_server::geo::router())
        .layer(CompressionLayer::new().compress_when(SizeAbove::new(1024)))
}

/// The route tree alone.
///
/// The landing covers everything EXCEPT `/media/{key}`: a media key
/// answers the same 404 whatever asked for it (the R-J invariant — an
/// anonymous direct link gets 200 or 404 and nothing else, no oracle),
/// so a browser navigation to a missing key must keep the JSON body an
/// `<img>`-bearing page and a link-preview crawler see. A landing there
/// would make one status wear two shapes depending on headers.
///
/// axum applies `.layer()` only to the routes registered BEFORE it, so
/// the media lane is built as its own layer-free router and merged after
/// the layered tree.
pub fn router(state: AppState) -> Router {
    let rpc_state = state.clone();
    // Cheap to clone: the landing holds one `Arc<str>` and is resolved
    // once, when the state is assembled.
    let error_landing = state.error_landing.clone();
    let media_state = state.clone();
    // The RPC lane is assembled FIRST so its dual-read counters ride the
    // state `/api/health` reads: the report names the server that answers
    // `/api/rpc` in THIS router, never a fresh counter nobody feeds.
    let (rpc, wire_metrics) = rpc::build_server_with_metrics(rpc_state);
    let state = state.with_wire_metrics(wire_metrics);
    Router::new()
        .route("/api/health", get(api::settings::health))
        .route("/api/mcp/sse", get(crate::mcp::sse))
        .route("/api/mcp/message", axum::routing::post(crate::mcp::message))
        // The REST whitelist, canonical form: no version segment. An
        // address is a contract other people's links and registrations
        // point at, so it does not move when we revise the wire format
        // (user ruling 2026-12-03).
        .nest("/api", api::router())
        // The OAuth pair sits OUTSIDE the version segment: those two URLs
        // are the ones a third party (the identity provider) is configured
        // with, and a protocol version belongs to the conversation rather
        // than to the address (user ruling 2026-12-03).
        .nest(crate::oauth::OAUTH_PATH_PREFIX, api::oauth_router())
        // Both versioned mounts survive as transition aliases, and ONLY
        // for the transition — the SAME handler trees as the canonical
        // mounts above, so no prefix can drift into a different behaviour.
        // They serve two different populations that move on their own
        // schedule:
        //
        //  * `/api/v1/...` — every client that still speaks the versioned
        //    whitelist (an older webui tab, a script, an MCP client
        //    configured by hand), and above all every SHARE LINK already
        //    handed out (`…/api/v1/share/<token>/download`). A link is an
        //    address a human was given and may open months later; it has to
        //    keep resolving until that share expires or is moved.
        //  * `/api/v1/auth/oauth/...` — a deployment whose identity-provider
        //    registration still names the versioned callback. Without it the
        //    sign-in fails with a 404 AT THE PROVIDER, the one error nobody
        //    sees from this side.
        //
        // Removal conditions (a deployment fact this code cannot observe,
        // hence prose rather than a build-time check):
        //   1. every client in the tree calls the unversioned paths — the
        //      webui already does; `grep -rn "/api/v1" packages/webui/src`
        //      finds only the new pins' own negative assertions;
        //   2. every deployment's registered `redirect_uri` names the
        //      unversioned callback, and no live share link names the
        //      versioned form. From this change on `crate::share` and the
        //      MCP `get_share_link` tool emit unversioned URLs, so the
        //      versioned population is frozen at what was handed out
        //      BEFORE it — wait one share-expiry horizon (or move those
        //      rows) before deleting these nests, then narrow the OAuth
        //      binding cookie's `Path` from `/api` back to
        //      `OAUTH_PATH_PREFIX` (#74's own step, see `crate::oauth`).
        .nest("/api/v1", api::router())
        .nest(crate::oauth::LEGACY_OAUTH_PATH_PREFIX, api::oauth_router())
        .route("/", get(static_files::serve_root))
        .route("/assets/{*path}", get(static_files::serve_asset))
        .fallback(static_files::fallback)
        .with_state(state)
        // The RPC lane owns its state (the builder captured it); merge
        // the stateless router it produces after the stateful tree.
        .merge(rpc.mount_at("/api/rpc"))
        // Innermost, over the whole tree ABOVE — every handler and the
        // fallback included, so `app()`'s body limit and gzip sit
        // OUTSIDE it. The layer rewrites only a browser navigation that
        // ended in a 4xx/5xx bare-text body; fetch/XHR keeps its JSON.
        .layer(ErrorLanding::clone(&error_landing).layer())
        // The media lane, deliberately OUTSIDE the landing (see above).
        .merge(
            Router::new()
                .route("/media/{key}", get(media::download))
                // `/dl` sits in the same landing-free tree and answers BOTH
                // verbs through one handler, so a HEAD's headers cannot
                // drift from the GET's.
                .route(
                    "/dl/{key}",
                    get(crate::dl::download).head(crate::dl::download),
                )
                .with_state(media_state),
        )
}

/// The error landing's shell: the very `index.html` bytes `/` serves
/// (`static_files::index_bytes_blocking`, both the embedded and the dev
/// mode), read once while the state is assembled.
///
/// A build with no dist has no frontend to hand over, so the layer is
/// `disabled()` and every response passes through untouched — the same
/// posture as this tree's other headless paths, and never a landing
/// painted from a shell the service cannot serve.
///
/// Non-UTF-8 shell bytes are treated as no shell: the layer would have to
/// splice markup into a document it cannot read, and a direct pass-through
/// is the honest answer there.
pub(crate) fn error_landing(config: &Config) -> ErrorLanding {
    landing_from_shell(static_files::index_bytes_blocking(config))
}

/// The shell decision itself: decodable bytes build a landing, anything
/// else is inert. Split out so the degradation rules are unit-testable
/// without a dist tree on disk.
fn landing_from_shell(shell: Option<Vec<u8>>) -> ErrorLanding {
    match shell_decoded(shell) {
        Shell::None | Shell::Undecodable => ErrorLanding::disabled(),
        Shell::Document(shell) => ErrorLanding::new(shell),
    }
}

/// What the build could produce for the landing's shell — the three cases
/// that decide between a real landing and an inert one.
///
/// The crate hands back an opaque `ErrorLanding`, so the verdict is kept
/// here where it was made: a test can assert the degradation rule itself
/// instead of inferring it from behaviour that needs a dist tree.
#[derive(Debug, PartialEq, Eq)]
enum Shell {
    /// No `index.html` in the build (a headless `--no-default-features`
    /// binary, or a dev-mode process without a dist on disk).
    None,
    /// Bytes that are not UTF-8: not a document this layer may splice
    /// markup into.
    Undecodable,
    /// The shell to serve landings out of.
    Document(String),
}

/// Classify the shell bytes. See [`Shell`].
fn shell_decoded(shell: Option<Vec<u8>>) -> Shell {
    match shell {
        None => Shell::None,
        Some(bytes) => match String::from_utf8(bytes) {
            Ok(document) => Shell::Document(document),
            Err(_) => Shell::Undecodable,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shell decision, factored out of [`error_landing`] so the
    /// degradation rules are testable without a dist tree on disk.
    ///
    /// A build that cannot produce a shell must pass every response
    /// through (`disabled()`) rather than paint a landing from nothing —
    /// and shell bytes that are not UTF-8 are "cannot produce a shell":
    /// the layer splices markup into the document, so a document it
    /// cannot read is not one it may rewrite. `from_utf8_lossy` here
    /// would silently substitute U+FFFD and hand hikari a corrupted page;
    /// `a_non_utf8_shell_disables_the_landing` is the pin against that.
    #[test]
    fn a_missing_shell_disables_the_landing() {
        assert_eq!(shell_decoded(None), Shell::None);
    }

    #[test]
    fn a_decodable_shell_builds_a_landing() {
        assert_eq!(
            shell_decoded(Some(b"<!doctype html><html></html>".to_vec())),
            Shell::Document("<!doctype html><html></html>".to_owned())
        );
    }

    #[test]
    fn a_non_utf8_shell_disables_the_landing() {
        // 0xFF is not a valid UTF-8 start byte.
        assert_eq!(
            shell_decoded(Some(vec![0x3c, 0xff, 0xfe, 0x3e])),
            Shell::Undecodable
        );
    }
}
