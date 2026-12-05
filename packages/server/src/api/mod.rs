//! The slim `/api` whitelist: everything else moved to the RPC lane
//! (`crate::rpc`). What stays is what cannot or should not ride a
//! JSON control lane: the session lifecycle (login plants the httpOnly
//! cookie, refresh rotates it, logout expires it — Set-Cookie needs
//! HTTP headers a WS method cannot carry) and the multipart binary
//! upload.
//!
//! No route here carries an API version segment. A protocol version
//! belongs to the conversation, not to the address (user ruling
//! 2026-12-03): the address is a contract other people's links and
//! registrations point at, so it does not move when we revise the
//! wire format. The versioned `/api/v1/...` addresses these eight
//! routes used to answer on survive as a transition alias in
//! `crate::routes` — the same handlers, no second behaviour — until
//! every stored link and every client has been migrated.
//!
//! The OAuth pair was never part of this whitelist and is unchanged:
//! it lives on [`oauth_router`] (see `crate::routes` for its mount).

pub mod auth;
pub mod dist;
pub mod files;
pub mod settings;
pub mod unregistered;
/// The upload chain shared by the multipart lane and the MCP tool.
pub(crate) mod upload_core;

use axum::routing::{get, post};
use axum::Router;

use crate::state::AppState;

/// The whitelist's routes, relative to the `/api` prefix `crate::routes`
/// mounts them under (stateless: the caller applies the state).
///
/// Nothing in this tree names a version segment: the caller mounts the
/// SAME tree twice — once canonical, once as the transition alias — so
/// the two prefixes cannot drift into different handlers.
///
/// The OAuth pair is deliberately NOT here: it lives on
/// [`oauth_router`], beside this tree under `/api/auth/oauth`.
pub fn router() -> Router<AppState> {
    // The image service's cap belongs to THIS nest, not to the whole app:
    // the publication lane has its own (larger) cap, and a router-wide layer
    // would silently clamp every artifact to the image limit.
    //
    // BOTH limits are needed. `DefaultBodyLimit` raises axum's multipart
    // extractor cap (default 2 MiB) — without it the extractor refuses at
    // 2 MiB and the 16 MiB layer below can never even be reached, which is
    // what made the documented 16 MiB a fiction. `RequestBodyLimitLayer`
    // then fast-fails an oversized declared `Content-Length` at transport.
    let files_api = Router::new()
        .route("/", post(files::upload))
        .layer(axum::extract::DefaultBodyLimit::max(
            crate::config::BODY_LIMIT,
        ))
        .layer(tower_http::limit::RequestBodyLimitLayer::new(
            crate::config::BODY_LIMIT,
        ));
    Router::new()
        .route("/auth/login", post(auth::login))
        .route("/auth/account-methods", post(auth::account_methods))
        .route("/auth/refresh", post(auth::refresh))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/ws-ticket", post(auth::ws_ticket))
        .route("/auth/login-methods", get(auth::login_methods))
        .route("/share/{token}/meta", get(crate::share::meta))
        .route("/share/{token}/download", get(crate::share::download))
        .nest("/files", files_api)
        // The artifact publication lane. Its handler reads the body itself
        // under its own inclusive cap (`api::dist::publication_cap`), so the
        // image service's 16 MiB never applies to a 64 MiB artifact.
        .merge(crate::api::dist_router())
}

/// The publication lane's router — the body cap lives HERE, on this nest
/// alone, so `/api/files` keeps the image service's hard limit.
///
/// `RequestBodyLimitLayer` is a fast-fail for a declared `Content-Length`: it
/// refuses an oversized announcement before a byte is read. It is NOT the cap
/// itself — tower-http's limit ignores chunked bodies, so the handler's own
/// bounded read (see `api::dist::publish`) is what actually enforces the
/// limit. Both use the same `DIST_BODY_LIMIT`: `to_bytes` is inclusive, so a
/// body of exactly `limit` bytes is a legal publication.
pub fn dist_router() -> Router<AppState> {
    // The publication lane streams a raw artifact body (no multipart
    // extractor), so its cap is stated on the route itself and enforced by
    // the handler's bounded read.
    Router::new()
        .route("/dist/{slug}/{tag}/{name}", post(crate::api::dist::publish))
        .layer(crate::api::dist::publication_cap())
}

/// The OAuth pair, mounted OUTSIDE the versioned lane: these two URLs are
/// the only ones a third party (the IdP) is ever configured with, and a
/// protocol version belongs to the conversation, not to the address
/// (user ruling 2026-12-03). Nested at `/api/auth/oauth`.
pub fn oauth_router() -> Router<AppState> {
    Router::new()
        .route("/{provider}", get(crate::oauth::redirect))
        .route("/{provider}/callback", get(crate::oauth::callback))
}
