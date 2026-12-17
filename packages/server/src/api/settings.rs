//! `/api/health` + the site-config read the RPC settings methods
//! (`settings.get` / `settings.put` in `crate::rpc`) share.
//!
//! The legacy engine read a mutable `Config.toml` and restarted the
//! process to apply it. The rewrite stores the same shape in the
//! `settings` table and reads it per request — no restart.

use axum::extract::State;
use axum::response::{IntoResponse, Json};
use plana_rpc_server::WireMetrics;
use serde::Serialize;

use i0721_proto::{default_site_config, SiteConfig, CONFIG_SETTING_KEY};

use crate::error::ApiError;
use crate::state::AppState;

/// One row of the health report's `settings` array (P-10): the key and
/// its R-F four-state tag (`absent` / `corrupt` / `unreadable` / `value`).
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../webui/src/types/")]
pub struct SettingHealth {
    /// The settings key.
    pub key: String,
    /// The four-state tag.
    pub state: String,
}

/// The settings keys health reports on (the site config, the upload
/// default bucket and the distribution whitelist — the keys the service
/// executes).
pub const HEALTH_SETTINGS_KEYS: [&str; 3] = [
    CONFIG_SETTING_KEY,
    "storage_defaults",
    crate::distribution::DISPATCH_BUCKETS_SETTINGS_KEY,
];

/// The `/api/rpc` lane's wire dialect and dual-read counters — the
/// strict-mode gate (the plana wire migration's W3 observability). An
/// instance may enter `strict` only after `legacy_frames` has stayed at 0
/// over the agreed soak window, so the two counters are what an operator
/// reads BEFORE flipping `i0721.rpc_wire_mode`.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../webui/src/types/")]
pub struct WireHealth {
    /// The dialect in effect: `legacy` / `dual` / `strict` — the
    /// configured value, or `dual` when nothing was configured.
    pub mode: &'static str,
    /// Frames that arrived in the legacy shape (no `kind`) on this server
    /// since it was built. `null` = this state mounted no RPC lane
    /// (nothing measured — never reported as a zero).
    #[ts(type = "number | null")]
    pub legacy_frames: Option<u64>,
    /// Legacy frames carrying contradictory JSON-RPC members (refused
    /// instead of being read twice). Same `null` rule as `legacy_frames`.
    #[ts(type = "number | null")]
    pub ambiguous_frames: Option<u64>,
}

/// The health/config view of the settings source.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../webui/src/types/")]
pub struct HealthReport {
    /// Always `"ok"` — a failure fails the request instead.
    pub status: &'static str,
    /// Service version.
    pub version: &'static str,
    /// The engine's build identity, `<branch>:<hash7>` — the same shape the
    /// panel footer bakes at vite time, so the two rows of the status bar
    /// are distinguishable the same way. `None` when the binary carries no
    /// identity (a build with no git metadata and no `I0721_BUILD_IDENTITY`
    /// hand-off); the footer then degrades to the bare version rather than
    /// inventing a branch name. Stamped by `build.rs`.
    pub build_identity: Option<&'static str>,
    /// Where the site configuration came from in the last read:
    /// `settings` (a valid stored row), `default` (absent or corrupt —
    /// the documented fallback) or `unreadable` (the store itself
    /// failed; previously this was wrongly reported as `default`).
    pub config_source: &'static str,
    /// Every registered bucket's runtime state (empty when the registry
    /// could not be built, which fails the start instead).
    pub buckets: Vec<crate::blob_registry::BucketHealth>,
    /// The executed settings keys' four-state read (P-10). A read
    /// FAILURE is `unreadable`, never `absent` — the truth, not a
    /// fallback (R-P/HealthReport).
    pub settings: Vec<SettingHealth>,
    /// The `/api/rpc` wire dialect and its dual-read counters.
    pub rpc_wire: WireHealth,
}

/// Read the site configuration: the stored row when present and valid,
/// the seed defaults otherwise (with a log line — a missing or corrupt
/// row never takes the service down; `GET /api/health` exposes it).
///
/// # Errors
///
/// [`ApiError`] only when the store itself fails.
pub async fn site_config(state: &AppState) -> Result<SiteConfig, ApiError> {
    match state.store.get_setting(CONFIG_SETTING_KEY).await? {
        Some(raw) => match serde_json::from_value::<SiteConfig>(raw) {
            Ok(config) => Ok(config),
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "stored site config is unreadable — serving defaults"
                );
                Ok(default_site_config())
            }
        },
        None => Ok(default_site_config()),
    }
}

/// `GET /api/health` (mounted at the app root, ayane-style).
pub async fn health(State(state): State<AppState>) -> axum::response::Response {
    use i0721_store::SettingsState;
    // The P-10 four-state array: one row per executed settings key.
    let mut settings = Vec::with_capacity(HEALTH_SETTINGS_KEYS.len());
    for key in HEALTH_SETTINGS_KEYS {
        let state_tag = match state.store.settings_state(key).await {
            Ok(SettingsState::Absent) => "absent",
            Ok(SettingsState::Corrupt { .. }) => "corrupt",
            Ok(SettingsState::Unreadable { .. }) => "unreadable",
            Ok(SettingsState::Value(_)) => "value",
            // A store failure must NOT read as "absent" — the truth is a
            // distinct fourth state (the same lesson config_source
            // learned: a failure is never a default).
            Err(_) => "unreadable",
        };
        settings.push(SettingHealth {
            key: key.to_owned(),
            state: state_tag.to_owned(),
        });
    }
    let config_source = match state.store.settings_state(CONFIG_SETTING_KEY).await {
        Ok(SettingsState::Value(value)) => {
            if serde_json::from_value::<SiteConfig>(value).is_ok() {
                "settings"
            } else {
                "default"
            }
        }
        Ok(_) => "default",
        // R-P/HealthReport: a store failure is NOT a "default" — the
        // truth ("unreadable") is a distinct fourth state.
        Err(err) => {
            tracing::warn!(error = %err, "settings read failed — health reports unreadable");
            "unreadable"
        }
    };
    // NEVER cacheable. This report IS the live state of this process — its
    // `build_identity` names the binary answering right now — so a shared
    // proxy replaying it would show the WRONG build behind a completed
    // upgrade. The error paths already carry `no-store`; the 200 path was the
    // exception (reviewer-proven: no ETag, no Cache-Control).
    // The wire counters are a gauge read at answer time off the RPC lane
    // THIS router serves (bound in `routes::router`).
    let wire = state.wire_metrics.as_ref().map(WireMetrics::snapshot);
    let mut response = Json(HealthReport {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        build_identity: crate::build_identity::stamped_identity(),
        config_source,
        buckets: state.registry.health(),
        settings,
        rpc_wire: WireHealth {
            mode: crate::config::rpc_wire_mode_spelling(state.config.rpc_wire_mode),
            legacy_frames: wire.map(|snapshot| snapshot.legacy_frames),
            ambiguous_frames: wire.map(|snapshot| snapshot.ambiguous_frames),
        },
    })
    .into_response();
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}
