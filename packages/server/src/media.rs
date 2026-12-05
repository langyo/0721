//! `GET /media/{key}` — the public path legacy image links depend on.
//!
//! Behavior carried over from the legacy engine: the referrer allow-list
//! (empty list = no check), anonymous access, `?thumbnail=true` serving
//! the cached WebP thumbnail — regenerating it on demand when the cache
//! entry is missing.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use serde::Deserialize;

use crate::api::settings::site_config;
use crate::blob::BlobSlot;
use crate::bucket_acl::{resolve_access, BucketAccess};
use crate::error::ApiError;
use crate::pipeline::thumbnail_for_media;
use crate::state::AppState;

/// The query of the media endpoint.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct MediaQuery {
    /// Serve the thumbnail variant.
    pub thumbnail: Option<bool>,
}

/// The referrer allow-list check shared by the media and share lanes.
pub(crate) async fn referer_allows(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<bool, ApiError> {
    let config = site_config(state).await?;
    if config.router.limit_referrer_host.is_empty() {
        return Ok(true);
    }
    let Some(referer) = headers
        .get(header::REFERER)
        .and_then(|value| value.to_str().ok())
    else {
        return Ok(true);
    };
    let referer = url::Url::parse(referer)
        .map_err(|err| ApiError::bad_request(format!("bad referer: {err}")))?;
    let host = referer.host_str().unwrap_or_default();
    Ok(config
        .router
        .limit_referrer_host
        .iter()
        .any(|allowed| allowed == host))
}

/// The credential the media lane accepted (`None` = anonymous).
#[derive(Debug, Clone)]
pub(crate) enum MediaActor {
    /// No session cookie, no Bearer key: the anonymous lane (I3 — its
    /// only possible answers are 200 and 404).
    Anonymous,
    /// A proven session (JWT cookie / Bearer JWT).
    Session(Arc<i0721_proto::UserRecord>),
    /// A live API key (I6: its authority = `ops` ∩ `buckets` ∩ the
    /// owner's current grants — the owner is the acting user).
    ApiKey {
        user: Arc<i0721_proto::UserRecord>,
        buckets: std::collections::BTreeSet<String>,
    },
}

/// Resolve the media lane's credential: a Bearer API key (`i0721-…`) is
/// a live MCP key; any other Bearer or the session cookie is a JWT.
async fn media_actor(state: &AppState, headers: &HeaderMap) -> Result<MediaActor, ApiError> {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        });
    if let Some(raw) = bearer {
        // `i0721-` distinguishes an API key from a JWT (the MCP lane mints
        // keys with this prefix and nothing else starts with it).
        if raw.starts_with(crate::mcp::KEY_PREFIX) {
            let record = crate::mcp::verify_api_key(state, raw).await?;
            let user = state
                .store
                .get_user(record.user_id)
                .await?
                .ok_or_else(|| ApiError::unauthorized("user not found"))?;
            return Ok(MediaActor::ApiKey {
                user: Arc::new(user),
                buckets: crate::key_scopes::parse_scopes_buckets(&record.scopes),
            });
        }
        let user = session_user_from_token(state, raw).await?;
        return Ok(MediaActor::Session(user));
    }
    if let Some(token) = headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|cookies| {
            cookies.split(';').find_map(|pair| {
                pair.trim()
                    .strip_prefix("i0721-token=")
                    .filter(|t| !t.is_empty())
            })
        })
    {
        let user = session_user_from_token(state, token).await?;
        return Ok(MediaActor::Session(user));
    }
    Ok(MediaActor::Anonymous)
}

/// Verify a JWT and load its user — the RPC `verify_identity` semantics
/// (signature + expiry + watermark) for the REST media lane.
async fn session_user_from_token(
    state: &AppState,
    token: &str,
) -> Result<Arc<i0721_proto::UserRecord>, ApiError> {
    let claims = state
        .signer
        .verify(token)
        .map_err(|err| ApiError::unauthorized(format!("invalid token: {err}")))?;
    let user_id: uuid::Uuid = claims
        .sub
        .parse()
        .map_err(|_| ApiError::unauthorized("invalid token subject"))?;
    let user = state
        .store
        .get_user(user_id)
        .await?
        .ok_or_else(|| ApiError::unauthorized("user not found"))?;
    let watermark = state
        .store
        .get_setting(&crate::auth::watermark_key(user.id))
        .await?
        .and_then(|value| value.as_str().map(str::to_owned));
    if !crate::auth::clears_watermark(watermark.as_deref(), claims.iat) {
        return Err(ApiError::unauthorized("token expired"));
    }
    Ok(Arc::new(user))
}

/// The bucket record of one live row — the store's rows with the
/// registry's id→slug map as the fixture-lane fallback (the same
/// posture `bucket_row_for_id` uses for the per-id lookups).
pub(crate) async fn bucket_of_row(
    state: &AppState,
    row: &i0721_proto::FileRecord,
) -> Result<Option<i0721_proto::StorageBucketRecord>, ApiError> {
    let Some(bucket_id) = row.bucket_id else {
        // The legacy NULL-bucket shape resolves to the enabled bootstrap
        // bucket — its row when the store seeds one, otherwise the
        // registry's synthetic posture.
        let id = state
            .registry
            .bootstrap_bucket_id()
            .map_err(|err| ApiError::internal(format!("storage backend unavailable: {err}")))?;
        return crate::bucket_acl::bucket_row_for_id(state.store.as_ref(), &state.registry, id)
            .await
            .map_err(ApiError::from);
    };
    crate::bucket_acl::bucket_row_for_id(state.store.as_ref(), &state.registry, bucket_id)
        .await
        .map_err(ApiError::from)
}

/// Whether the actor READS through this row's bucket: the owner's grant
/// (the R-A resolution) — for an API key additionally intersected with
/// the key's `buckets` (I6's call-time intersection), admin = all.
pub(crate) async fn actor_reads_row(
    state: &AppState,
    actor: &MediaActor,
    row: &i0721_proto::FileRecord,
) -> Result<bool, ApiError> {
    let Some(bucket) = bucket_of_row(state, row).await? else {
        return Ok(false);
    };
    let user = match actor {
        MediaActor::Anonymous => return Ok(false),
        MediaActor::Session(user) => user,
        MediaActor::ApiKey { user, buckets } => {
            if !buckets.contains(&bucket.slug) {
                return Ok(false);
            }
            user
        }
    };
    if user.role == i0721_proto::Role::Admin {
        return Ok(true);
    }
    Ok(resolve_access(state.store.as_ref(), user, &bucket)
        .await?
        .read)
}

/// Whether the row's bucket is VISIBLE to the actor but holds no `Read`
/// bit — the 403 face's condition (session/key only; anonymous never
/// 403s, I3). Visibility = the R-A `any()` bit set (Q14).
async fn row_is_visible_without_read(
    state: &AppState,
    actor: &MediaActor,
    row: &i0721_proto::FileRecord,
) -> Result<bool, ApiError> {
    let Some(bucket) = bucket_of_row(state, row).await? else {
        return Ok(false);
    };
    let user = match actor {
        MediaActor::Anonymous => return Ok(false),
        MediaActor::Session(user) => user,
        MediaActor::ApiKey { user, buckets } => {
            if !buckets.contains(&bucket.slug) {
                return Ok(false);
            }
            user
        }
    };
    if user.role == i0721_proto::Role::Admin {
        return Ok(false);
    }
    let access: BucketAccess = resolve_access(state.store.as_ref(), user, &bucket).await?;
    Ok(access.any() && !access.read)
}

/// The PURE serving-row selection inside the authorized set: sort the
/// rows by `id ASC` (the set's construction order — witnesses first —
/// must not decide; the id does), then take the first one the caller's
/// availability predicate accepts. Defense-in-depth for future stores
/// whose key-scan order is not `id ASC`.
fn select_serving_row<'a>(
    authorized: &[&'a i0721_proto::FileRecord],
    is_servable: impl Fn(&i0721_proto::FileRecord) -> bool,
) -> Option<&'a i0721_proto::FileRecord> {
    let mut rows: Vec<&'a i0721_proto::FileRecord> = authorized.to_vec();
    rows.sort_by_key(|row| row.id);
    rows.dedup();
    rows.into_iter().find(|row| is_servable(row))
}

/// Whether the row's bucket (the NULL shape reads through the bootstrap
/// bucket) is `Ready` in the registry.
fn row_bucket_ready(state: &AppState, row: &i0721_proto::FileRecord) -> bool {
    let bucket_id = row
        .bucket_id
        .or_else(|| state.registry.bootstrap_bucket_id().ok());
    bucket_id
        .and_then(|id| state.registry.slug_for_bucket_id(id))
        .is_some_and(|slug| {
            state
                .registry
                .health()
                .into_iter()
                .any(|h| h.slug == slug && h.state == "ready")
        })
}

/// What one holder of a key read back.
///
/// The fields are private to this module: the ONLY constructor is the
/// kernel, which runs the authoritative corrective read. A reader lane
/// consumes the claim; it cannot manufacture one.
#[derive(Debug, Clone)]
pub(crate) struct Inspection {
    row: i0721_proto::FileRecord,
    body: Option<Bytes>,
}

impl Inspection {
    /// The serving row.
    #[must_use]
    pub(crate) fn row(&self) -> &i0721_proto::FileRecord {
        &self.row
    }

    /// The bytes — present exactly when the context asked for a body and
    /// they were there.
    #[must_use]
    pub(crate) fn body(&self) -> Option<&Bytes> {
        self.body.as_ref()
    }
}

/// The R-J set predicate A as the kernel observed it: "some live row with
/// this key sits in a bucket with `anonymous_read = TRUE`" (enabled
/// ignored — the row's availability is the serving row's business).
pub(crate) type AFlag = bool;

/// The verdict the shared kernel produces. A lane phrases it; it never
/// decides it. Boxed where the payload is large: the interesting arms carry
/// a whole row + its bytes, the refusal arms carry nothing.
#[derive(Debug)]
pub(crate) enum Reading {
    /// A usable serving row (with its bytes when the context asked).
    Serve(Box<Inspection>, AFlag),
    /// The actor cannot reach this key at all.
    Missing,
    /// The actor SEES the key's bucket but holds no `Read` bit on it.
    Denied,
    /// The actor's authorized rows exist but none can serve right now.
    Unavailable,
}

/// The per-request context of one reader lane.
pub(crate) struct MediaContext<'a> {
    actor: MediaActor,
    wants_body: bool,
    /// The lane's extra per-row gate, applied BEFORE the R-J set predicate
    /// is evaluated. `None` = no extra gate (the media lane's posture: the
    /// set predicate IS its whole policy). `/dl` supplies one, so that a
    /// distribution row can never reach another lane through the
    /// bootstrap fallback a NULL-bucket row takes.
    policy: Option<&'a (dyn Fn(&i0721_proto::FileRecord) -> bool + Sync)>,
    /// The R-J set predicate A, decided over the lane's own view of the
    /// key and recorded so `/media`'s cache directive keeps its exact
    /// definition.
    set_predicate_held: bool,
}

impl<'a> MediaContext<'a> {
    /// A context that reads the bytes (the `GET` posture).
    pub(crate) fn with_body(actor: MediaActor) -> Self {
        Self {
            actor,
            wants_body: true,
            policy: None,
            set_predicate_held: false,
        }
    }

    /// Add the lane's own row gate (see the field).
    #[must_use]
    pub(crate) fn with_policy(
        mut self,
        policy: &'a (dyn Fn(&i0721_proto::FileRecord) -> bool + Sync),
    ) -> Self {
        self.policy = Some(policy);
        self
    }
}

/// What the reader asked the kernel for: one key, and the lane's own
/// publication policy over the rows carrying it.
pub(crate) struct KeyQuery<'a> {
    /// The shared key (`storage_key`).
    pub key: &'a str,
    /// Whether a row may enter this lane's authorized set at all. The
    /// media lane keeps every live row (the R-J set predicate IS its
    /// policy); `/dl` keeps only what a distribution bucket vouches for.
    pub keep: &'a (dyn Fn(&i0721_proto::FileRecord) -> bool + Sync),
}

/// Where one round of the kernel ended, before the corrective vote.
enum Outcome {
    Serve(Box<Inspection>, AFlag),
    Missing,
    Denied,
    Unavailable,
    /// A servable row existed but its bytes (or its bucket) failed the
    /// read — the case the authoritative vote decides.
    ReadLost,
}

/// THE reader kernel: the one place a stored key becomes bytes.
///
/// Both reader lanes (`/media` and `/dl`) run exactly this code below the
/// credential: the key's live rows → the lane's publication gate
/// (`keep`) → per-row bucket resolution → the R-J set predicate A → the
/// R-A authorized set → the pure `id ASC` serving-row selection → the
/// row's bytes. A lane supplies only (a) which rows are its business and
/// (b) how the verdict is phrased. There is no second copy of the
/// authorization arithmetic anywhere in the service.
///
/// Between the listing and the answer sits the authoritative corrective
/// read. A row offered by the listing may have been soft-deleted (or had
/// its storage key rewritten) after that snapshot — and blob reclamation
/// removes bytes on the strength of exactly that. Serving such a row would
/// republish bytes for a row its owner already deleted, which `/dl`'s
/// immutable directive would make unrecallable. So: when a selected row's
/// bytes fail to read, the key gets an authoritative re-read, and
/// - a vanished/rewritten row → the panes are rebuilt and the decision
///   runs again;
/// - a row that is STILL live, still selecting, with a ready store →
///   the bytes are genuinely gone: `Unavailable` (or `Missing` to an
///   anonymous actor, keeping `/media`'s 200-or-404 shape).
pub(crate) async fn inspect<'ctx, F>(
    state: &AppState,
    query: KeyQuery<'_>,
    mut context: MediaContext<'ctx>,
    per_row: &F,
) -> Result<Reading, ApiError>
where
    F: for<'r> Fn(
            &'r AppState,
            &'r MediaActor,
            &'r i0721_proto::FileRecord,
        ) -> Pin<Box<dyn Future<Output = Result<bool, ApiError>> + Send + 'r>>
        + Sync,
{
    let anonymous = matches!(context.actor, MediaActor::Anonymous);
    for _ in 0..CORRECTION_ROUNDS {
        match attempt(state, &query, &mut context, per_row).await? {
            Outcome::Serve(inspection, a) => return Ok(Reading::Serve(inspection, a)),
            Outcome::Missing => return Ok(Reading::Missing),
            Outcome::Denied => return Ok(Reading::Denied),
            Outcome::Unavailable => return Ok(Reading::Unavailable),
            Outcome::ReadLost => {}
        }
        // The vote: is the row we just failed to read still live, still
        // this key, still selected by this lane, on a serving bucket?
        if let Some(row) = latest_reading(state, query.key).await? {
            let bucket = bucket_of_row(state, &row).await?;
            let still_ours = bucket.is_some_and(|bucket| {
                (query.keep)(&row) && bucket.anonymous_read && bucket.enabled
            });
            if still_ours && state.registry.for_row(&row).is_ok() {
                return Ok(if anonymous {
                    Reading::Missing
                } else {
                    Reading::Unavailable
                });
            }
        }
        // Otherwise the page was stale (deleted or rewritten): rebuild.
    }
    Ok(Reading::Missing)
}

/// The rounds the corrective read is allowed (the listing, the vote, one
/// rebuild).
const CORRECTION_ROUNDS: usize = 3;

/// The latest authoritative reading of a key: the highest-id live row
/// carrying it. Read fresh per corrective round, never cached.
async fn latest_reading(
    state: &AppState,
    key: &str,
) -> Result<Option<i0721_proto::FileRecord>, ApiError> {
    Ok(state
        .store
        .list_live_rows_by_storage_key(key)
        .await?
        .into_iter()
        .next_back())
}

/// One round: the set predicate, the authorized set, the serving row and
/// (when the context asked) its bytes.
async fn attempt<F>(
    state: &AppState,
    query: &KeyQuery<'_>,
    visiting: &mut MediaContext<'_>,
    per_row: &F,
) -> Result<Outcome, ApiError>
where
    F: for<'r> Fn(
            &'r AppState,
            &'r MediaActor,
            &'r i0721_proto::FileRecord,
        ) -> Pin<Box<dyn Future<Output = Result<bool, ApiError>> + Send + 'r>>
        + Sync,
{
    let actor = &visiting.actor;
    // The lane's live rows: the listing, then the lane's gate, then the
    // per-row bucket resolution (once per row). A is decided over the
    // UNGATED listing — the R-J set predicate is a property of the key,
    // not of the lane.
    let mut rows: Vec<(i0721_proto::FileRecord, i0721_proto::StorageBucketRecord)> = Vec::new();
    for row in state.store.list_live_rows_by_storage_key(query.key).await? {
        let Some(bucket) = bucket_of_row(state, &row).await? else {
            continue;
        };
        // The lane's own gate first (a row it does not own never reaches
        // the set predicate), then the set predicate over its own buckets.
        if let Some(policy) = visiting.policy {
            if !policy(&row) {
                continue;
            }
        }
        if bucket.anonymous_read {
            visiting.set_predicate_held = true;
        }
        if !(query.keep)(&row) {
            continue;
        }
        rows.push((row, bucket));
    }

    // The authorized set.
    let authorized: Vec<usize> = match actor {
        // Anonymous: A's witness rows — its only answers are 200 or 404.
        MediaActor::Anonymous => rows
            .iter()
            .enumerate()
            .filter(|(_, (_, bucket))| bucket.anonymous_read)
            .map(|(index, _)| index)
            .collect(),
        // Session/API key: A's witnesses, plus rows whose bucket grants
        // the actor Read (API key ∩ the key's `buckets`; admin = all).
        _ => {
            let mut out = Vec::new();
            for (index, (row, bucket)) in rows.iter().enumerate() {
                if bucket.anonymous_read || per_row(state, actor, row).await? {
                    out.push(index);
                }
            }
            out
        }
    };

    // R-J: the serving row is the first by `id ASC` WITHIN the authorized
    // set that passes the availability predicate (Ready ∧ enabled). The
    // async facts are precomputed; the selection itself stays pure.
    let mut ready = Vec::with_capacity(authorized.len());
    for index in &authorized {
        let (row, bucket) = &rows[*index];
        if state.registry.for_row(row).is_ok() && row_bucket_ready(state, row) && bucket.enabled {
            ready.push(*index);
        }
    }
    let servable: Vec<&i0721_proto::FileRecord> =
        ready.iter().map(|index| &rows[*index].0).collect();
    let Some(picked) = select_serving_row(&servable, |_| true) else {
        return Ok(if matches!(actor, MediaActor::Anonymous) {
            // A held but no usable serving row: 404 to anonymous, never a
            // 503 (I3).
            Outcome::Missing
        } else if !authorized.is_empty() {
            Outcome::Unavailable
        } else {
            // Empty authorized set: a live row in a VISIBLE bucket
            // WITHOUT Read → 403; otherwise 404.
            let mut visible_denied = false;
            for (row, _) in &rows {
                if row_is_visible_without_read(state, actor, row).await? {
                    visible_denied = true;
                    break;
                }
            }
            if visible_denied {
                Outcome::Denied
            } else {
                Outcome::Missing
            }
        });
    };
    let picked_index = rows
        .iter()
        .position(|(row, _)| row.id == picked.id)
        .ok_or_else(|| ApiError::internal("the selected row vanished from the set"))?;
    let (row, _bucket) = rows.swap_remove(picked_index);

    // Bytes (I4: the serving row's OWN bucket).
    let body = if visiting.wants_body {
        let Ok(store) = state.registry.for_row(&row) else {
            return Ok(Outcome::ReadLost);
        };
        match store.get(BlobSlot::Media, &row.storage_key).await {
            Ok(Some(bytes)) => Some(bytes),
            Ok(None) => return Ok(Outcome::ReadLost),
            // A backend fault is an infrastructure answer, never "the row
            // is gone": it surfaces as the lane's 5xx directly.
            Err(err) => return Err(ApiError::from(err)),
        }
    } else {
        None
    };
    Ok(Outcome::Serve(
        Box::new(Inspection { row, body }),
        visiting.set_predicate_held,
    ))
}

/// The media lane's publication gate: every live row is its business (the
/// R-J set predicate is the whole policy). `/dl` supplies a stricter one.
pub(crate) fn every_row(_row: &i0721_proto::FileRecord) -> bool {
    true
}

/// The media lane's actor resolution, shared so `/dl` speaks the same
/// credential channels (`/media` owns the classification).
pub(crate) async fn actor_of(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<MediaActor, ApiError> {
    media_actor(state, headers).await
}

/// [`actor_reads_row`], boxed for the kernel's per-row callback.
pub(crate) async fn actor_reads(
    state: &AppState,
    actor: &MediaActor,
    row: &i0721_proto::FileRecord,
) -> Result<bool, ApiError> {
    actor_reads_row(state, actor, row).await
}

/// `GET /media/{key}`
pub async fn download(
    State(state): State<AppState>,
    Path(key): Path<String>,
    Query(args): Query<MediaQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let config = site_config(&state).await?;

    // Hotlink protection — the legacy semantics: the allow-list gates
    // only requests that carry a Referer at all.
    if !config.router.limit_referrer_host.is_empty() {
        if let Some(referer) = headers
            .get(header::REFERER)
            .and_then(|value| value.to_str().ok())
        {
            let referer = url::Url::parse(referer)
                .map_err(|err| ApiError::bad_request(format!("bad referer: {err}")))?;
            let host = referer.host_str().unwrap_or_default();
            if !config
                .router
                .limit_referrer_host
                .iter()
                .any(|allowed| allowed == host)
            {
                return Err(ApiError::forbidden("Referer not allowed"));
            }
        }
    }

    let actor = media_actor(&state, &headers).await?;

    // The shared reader kernel (`/dl` runs the same function): the R-J set
    // predicate, the R-A authorized set, the `id ASC` serving row, the
    // authoritative corrective read and the per-row bytes. This lane's
    // publication gate is "every live row" — the set predicate IS its
    // policy.
    let context: MediaContext<'_> = MediaContext::with_body(actor);
    let reading = inspect(
        &state,
        KeyQuery {
            key: &key,
            keep: &every_row,
        },
        context,
        &|state, actor, row| Box::pin(actor_reads_row(state, actor, row)),
    )
    .await?;
    let (
        Inspection {
            row: serving,
            body: original,
        },
        a_held,
    ) = match reading {
        Reading::Serve(inspection, a) => (*inspection, a),
        // Every anonymous answer, and the session/key "no visible row"
        // arm: the same 404, never an oracle.
        Reading::Missing => return Ok(not_found_response()),
        Reading::Denied => return Ok(forbidden_response()),
        Reading::Unavailable => return Ok(unavailable_response()),
    };
    // R-S (I5): the cache directives key off the R-J set predicate A —
    // "some live row with this key sits in an anonymous-readable bucket"
    // (over ALL live rows, not just the serving one). A 2xx whose serving
    // row had to be reached through the actor's OWN grant is NOT A (the
    // key stays private to them).
    let a = a_held;

    // Every byte — original and thumbnail, cached or lazily regenerated
    // — comes from the SERVING ROW's own bucket (I4).
    let store = state
        .registry
        .for_row(&serving)
        .map_err(|err| ApiError::not_found(format!("media not available: {err}")))?;
    let original = original.ok_or_else(|| ApiError::internal("the kernel returned no body"))?;

    let (mime, bytes) = if args.thumbnail.unwrap_or(false) {
        if let Some(thumb_key) = serving.thumbnail_key.as_deref() {
            if let Some(cached) = store.get(BlobSlot::Cache, thumb_key).await? {
                ("image/webp".to_owned(), cached)
            } else {
                regenerate_thumbnail(&store, original, thumb_key).await?
            }
        } else {
            // No thumbnail recorded (non-image, or a distribution row):
            // serve the original.
            (serving.mime.clone(), original)
        }
    } else {
        (serving.mime.clone(), original)
    };

    // R-S (I5): the cache directives live ONLY in this known-2xx branch.
    // 2xx ∧ A → the immutable public directive; 2xx ∧ ¬A → private.
    let mut response = ([(header::CONTENT_TYPE, mime)], bytes).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static(if a {
            "public, max-age=31536000, immutable"
        } else {
            "private, no-store"
        }),
    );
    Ok(response)
}

/// A 404 media answer with its no-store directive (R-S: EVERY non-2xx
/// carries `no-store`).
pub(crate) fn not_found_response() -> Response {
    error_response(StatusCode::NOT_FOUND, "media not found")
}

/// A 403 media answer (the visible-but-unreadable face; session/key
/// only).
pub(crate) fn forbidden_response() -> Response {
    error_response(
        StatusCode::FORBIDDEN,
        "you do not have read access to this media",
    )
}

/// A 503 media answer (the unusable-bucket face; session/key only).
pub(crate) fn unavailable_response() -> Response {
    error_response(
        StatusCode::SERVICE_UNAVAILABLE,
        "storage backend unavailable",
    )
}

/// The no-store error answer both reader lanes phrase their refusals
/// through (R-S: every non-2xx carries `no-store`).
pub(crate) fn error_response(status: StatusCode, message: &str) -> Response {
    let mut response = ApiError::new(status, message).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

/// The legacy lazy path: no cache entry → regenerate from the original
/// blob, store it, serve it — all inside the serving row's bucket.
async fn regenerate_thumbnail(
    store: &std::sync::Arc<dyn crate::blob::BlobStore>,
    original: Bytes,
    thumb_key: &str,
) -> Result<(String, Bytes), ApiError> {
    let thumbnail = thumbnail_for_media(&original)
        .map_err(|err| ApiError::internal(format!("thumbnail regeneration failed: {err}")))?;
    store.put(BlobSlot::Cache, thumb_key, &thumbnail).await?;
    Ok(("image/webp".to_owned(), thumbnail))
}

#[cfg(test)]
mod tests {
    use super::select_serving_row;
    use i0721_proto::{FileKind, FileRecord};
    use jiff::Timestamp;
    use uuid::Uuid;

    /// A minimal live row with the given id and storage key.
    fn row(id: u128, storage_key: &str) -> FileRecord {
        FileRecord {
            id: Uuid::from_u128(id),
            owner_id: Uuid::from_u128(1),
            parent_id: None,
            name: format!("row-{id}"),
            kind: FileKind::Image,
            mime: "image/png".to_owned(),
            size: 1,
            sha256: storage_key.to_owned(),
            bucket_id: None,
            storage_backend: "local".to_owned(),
            storage_key: storage_key.to_owned(),
            thumbnail_key: None,
            original_name: "x".to_owned(),
            created_at: Timestamp::now(),
            deleted_at: None,
        }
    }

    /// MUT:P2B-SORT — dropping the `id ASC` sort (relying on the
    /// caller's order) turns this red: the authorized slice arrives in
    /// REVERSE id order, with the lowest-id SERVABLE row in the middle;
    /// the selection must still return that row.
    #[test]
    fn select_serving_row_ignores_the_caller_order() {
        let rows = [row(3, "c"), row(1, "a"), row(2, "b")];
        // All rows servable — ONLY the id decides, never the position.
        let authorized: Vec<&FileRecord> = rows.iter().collect();
        let picked = select_serving_row(&authorized, |_| true).expect("a servable row exists");
        assert_eq!(
            picked.id,
            Uuid::from_u128(1),
            "the selection follows `id ASC`, never the caller's order"
        );
    }

    /// MUT:P2B-SORT-FIRST — taking the FIRST row regardless of
    /// servability turns this red: the lowest-id row is NOT servable;
    /// the next-lowest servable row must win.
    #[test]
    fn select_serving_row_skips_unservable_low_ids() {
        let rows = [row(1, "a"), row(2, "b"), row(3, "c")];
        let authorized: Vec<&FileRecord> = rows.iter().collect();
        let picked = select_serving_row(&authorized, |r| r.id != Uuid::from_u128(1))
            .expect("a servable row exists");
        assert_eq!(
            picked.id,
            Uuid::from_u128(2),
            "unservable low ids are skipped; the first SERVABLE row wins"
        );
    }
}
