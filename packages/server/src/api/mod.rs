//! The slim `/api/v1` whitelist: everything else moved to the RPC lane
//! (`crate::rpc`). What stays is what cannot or should not ride a
//! JSON control lane: the session lifecycle (login plants the httpOnly
//! cookie, refresh rotates it, logout expires it — Set-Cookie needs
//! HTTP headers a WS method cannot carry) and the multipart binary
//! upload.
//!
//! The OAuth pair is the one exception to the version segment: its two
//! URLs are configured INTO the identity provider, so they carry no API
//! version ([`oauth_router`]).

pub mod auth;
pub mod files;
pub mod settings;
pub mod unregistered;
/// The upload chain shared by the multipart lane and the MCP tool.
pub(crate) mod upload_core;

use axum::routing::{get, post};
use axum::Router;

use crate::state::AppState;

/// Mount the v1 whitelist (stateless: the caller applies the state).
///
/// The OAuth pair is deliberately NOT here: it lives on
/// [`oauth_router`], outside the version segment.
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
