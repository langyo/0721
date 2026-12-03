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
    let files_api = Router::new().route("/", post(files::upload));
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
