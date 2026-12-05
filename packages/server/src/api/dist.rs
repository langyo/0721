//! The artifact publication lane: `POST /api/dist/{slug}/{tag}/{name}`.
//!
//! A PARALLEL channel to `POST /api/files`, not a variant of it. The media
//! lane's contract is "an image service": it caps the body at the site's
//! image limit, runs the WebP pipeline and stores a thumbnail. A release
//! artifact is the opposite of all three — its bytes ARE the artifact, its
//! address IS its sha256, and any transcoding would break both. So this
//! lane:
//!
//! - reads the raw request body (no multipart wrapper),
//! - hashes it exactly as sent,
//! - stores it under `storage_key = sha256` in a distribution bucket,
//! - writes NO thumbnail and NO kind conversion (`kind` is the coarse
//!   class of a binary: `Document` only for a name that means JSON/text,
//!   else `Media`),
//! - charges the caller's quota like any other byte,
//! - answers `200` with the existing row when the same
//!   `(slug, tag, name)` already holds the SAME content, and `409` when it
//!   holds DIFFERENT content (a published name is never silently
//!   rewritten under a client that already cached it).
//!
//! Authority: an authenticated session, and an explicit `write` grant on a
//! bucket that passes ALL FOUR distribution conditions
//! ([`crate::distribution`]). Every refusal of the bucket axis is the same
//! 404 — a caller without rights never learns whether the slug exists.
//!
//! Size: [`DIST_BODY_LIMIT`] is this lane's own cap, applied by the router
//! to this route only. The global `/api/files` limit is untouched: the
//! image service keeps its 16 MiB hard cap.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use serde::Serialize;

use crate::api::auth::require_auth;
use crate::api::settings::site_config;
use crate::blob::BlobSlot;
use crate::distribution;
use crate::error::ApiError;
use crate::pipeline::hex_sha256;
use crate::state::AppState;
use i0721_proto::{validate_file_name, FileKind, NewFile};

/// The publication lane's own body cap: 64 MiB. An artifact is a whole
/// binary (a desktop build, a firmware image, a container layer is sized
/// well below this), while the media lane's cap answers a different
/// question — "is this still an image someone hotlinks" — and must not be
/// raised for this lane's sake.
pub const DIST_BODY_LIMIT: usize = 64 * 1024 * 1024;

/// The publication lane's body cap as a LAYER, so the limit travels with the
/// route instead of being clamped by a router-wide layer meant for images.
///
/// `RequestBodyLimitLayer` is a fast-fail for a declared `Content-Length`
/// only (it ignores chunked bodies); the handler's own bounded read is the
/// authoritative cap. Both use the same number: `to_bytes` is inclusive, so
/// exactly `DIST_BODY_LIMIT` bytes is a legal publication.
#[must_use]
pub fn publication_cap() -> tower_http::limit::RequestBodyLimitLayer {
    tower_http::limit::RequestBodyLimitLayer::new(DIST_BODY_LIMIT)
}

/// The publication a successful call produced.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../webui/src/types/")]
pub struct PublishedArtifact {
    /// The metadata row's id.
    pub id: String,
    /// The content address — equal to the row's `storage_key` and
    /// `sha256`.
    pub sha256: String,
    /// The bucket slug the artifact lives in.
    pub bucket: String,
    /// The release name (`slug`), as published.
    pub slug: String,
    /// The release tag, as published.
    pub tag: String,
    /// The artifact file name, as published.
    pub name: String,
    /// Byte length.
    #[ts(type = "number")]
    pub size: i64,
    /// The immutable download address (`/dl/<sha256>`).
    pub url: String,
    /// `true` when this call created the row; `false` when it was the
    /// idempotent repeat of the same content under the same
    /// `(slug, tag, name)`.
    pub created: bool,
}

/// The segments a request names. Each must already look like a release
/// coordinate; anything else is a 400 (never a 404 — the SHAPE is wrong,
/// not the authority).
struct Coordinates {
    slug: String,
    tag: String,
    name: String,
}

impl Coordinates {
    fn parse(slug: &str, tag: &str, name: &str) -> Result<Self, ApiError> {
        for (label, value) in [("slug", slug), ("tag", tag)] {
            if !is_release_segment(value) {
                return Err(ApiError::bad_request(format!(
                    "{label} must be 1-64 chars of [A-Za-z0-9._-] and start with a letter or digit"
                )));
            }
        }
        validate_file_name(name)
            .map_err(|err| ApiError::bad_request(format!("artifact name: {err}")))?;
        Ok(Self {
            slug: slug.to_owned(),
            tag: tag.to_owned(),
            name: name.to_owned(),
        })
    }
}

/// A release coordinate segment: 1-64 bytes of `[A-Za-z0-9._-]`, not
/// starting with a dot (no hidden or relative-looking names).
fn is_release_segment(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// The coarse class a published artifact gets: text-ish names are
/// documents, everything else is opaque media. Never `Image` — this lane
/// does not decode images and must not invite a thumbnail.
fn artifact_kind(name: &str) -> FileKind {
    let lower = name.to_ascii_lowercase();
    let document = lower.ends_with(".json")
        || lower.ends_with(".txt")
        || lower.ends_with(".md")
        || lower.ends_with(".sig")
        || lower.ends_with(".asc")
        || lower.ends_with(".toml")
        || lower.ends_with(".yaml")
        || lower.ends_with(".yml");
    if document {
        FileKind::Document
    } else {
        FileKind::Media
    }
}

/// The publication name a row carries: the file name, and the release
/// coordinates in `original_name` (the files table has no tag/platform
/// column — the coordinates ride the name, and the display name stays a
/// legal file name).
fn published_name(slug: &str, tag: &str, name: &str) -> (String, String) {
    (format!("{slug}@{tag}~{name}"), name.to_owned())
}

/// `POST /api/dist/{slug}/{tag}/{name}`
///
/// The body is the artifact, byte for byte.
///
/// # Errors
///
/// `401` without a session; `400` for a malformed coordinate; `404` for
/// any bucket-axis refusal (unknown slug, not whitelisted, not
/// anonymous-readable, still signup-granting, the bootstrap bucket, or no
/// `write` grant); `413` over [`DIST_BODY_LIMIT`] or over quota; `409` when
/// the same `(slug, tag, name)` already holds DIFFERENT bytes; `500` for a
/// backend failure.
pub async fn publish(
    State(state): State<AppState>,
    Path((slug, tag, name)): Path<(String, String, String)>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: axum::body::Body,
) -> Result<Response, ApiError> {
    // AUTHENTICATE FIRST. The cap below buffers up to 64 MiB in memory, so
    // letting an anonymous caller reach it would let anyone force that
    // allocation per request with no credential, no grant and no rate limit
    // on this lane. The credential is cheap to resolve and answers 401 before
    // a single body byte is read.
    //
    // The cap itself is a BODY cap (artifact plus framing): `to_bytes` accepts
    // a body of exactly `DIST_BODY_LIMIT` bytes and errors on the first byte
    // beyond it, which is the documented contract. It is enforced HERE because
    // `RequestBodyLimitLayer` only inspects a declared `Content-Length` — a
    // chunked body would stream past that layer unbounded. Measured: exactly
    // the limit publishes, limit + 1 is 413.
    let (_, user) = require_auth(&state, &headers, &uri).await?;
    let body: Bytes = axum::body::to_bytes(body, DIST_BODY_LIMIT)
        .await
        .map_err(|_| {
            ApiError::too_large(format!(
                "artifact body exceeds the {DIST_BODY_LIMIT}-byte publication limit"
            ))
        })?;
    let coordinates = Coordinates::parse(&slug, &tag, &name)?;

    // The bucket axis: a qualifying distribution bucket the caller holds
    // an explicit `write` grant on. Every refusal is the same 404.
    let bucket = distribution::publish_target(&state, &user, &coordinates.slug).await?;
    let (bucket_id, storage_backend, bucket_store) = state
        .registry
        .resolve_upload_bucket(Some(&bucket.slug), None)
        .map_err(|err| ApiError::internal(format!("storage backend unavailable: {err}")))?;

    // The content address: the bytes are hashed EXACTLY as received.
    let sha256 = hex_sha256(&body);
    let (display_name, original_name) =
        published_name(&coordinates.slug, &coordinates.tag, &coordinates.name);
    // The stored row's name is the CONCATENATED coordinate, which is longer
    // than its parts: a legal 255-char artifact name under a 64-char slug and
    // tag would exceed the record invariant the media lane enforces. Refuse it
    // here rather than persisting a row the crate calls illegal.
    validate_file_name(&display_name)
        .map_err(|err| ApiError::bad_request(format!("published name: {err}")))?;

    // An exact repeat is resolved BEFORE the quota (below), so it never
    // charges twice — it re-puts the bytes, healing a blob that disappeared
    // behind the metadata row. Returning the old row for a new tag/name would
    // silently alias a release that never happened, so that request is an
    // explicit conflict instead.
    // This probe is deliberately BROADER than the store's unique index
    // (`owner × bucket × sha256`): by ignoring the bucket it also finds bytes
    // the owner holds in another bucket or through the media lane, which the
    // index alone would have accepted as a second row. Only an exact
    // distribution publication is idempotent; any other holder of the same
    // bytes is an explicit, actionable conflict (a "retry" would be a dead
    // end, because the owner-scoped refusal fires every time).
    if let Some(existing) = state
        .store
        .get_file_by_owner_and_sha256(user.id, &sha256)
        .await?
    {
        let same_publication =
            existing.bucket_id == Some(bucket_id) && existing.name == display_name;
        if !same_publication {
            return Err(ApiError::conflict(format!(
                "these bytes already exist in your account as {} and the store keeps one \
                 live row per owner per content hash; delete that row or publish different bytes",
                existing.name
            )));
        }
        bucket_store.put(BlobSlot::Media, &sha256, &body).await?;
        return Ok(published_response(
            existing,
            &bucket.slug,
            false,
            StatusCode::OK,
        ));
    }

    // Idempotency is exact-coordinate + content: a same name with different
    // bytes is a rewrite attempt (409), because a client that already cached
    // the name must never see it mean something else. A new tag is supported
    // only for NEW content.
    if let Some(taken) = published_row_named(&state, user.id, bucket_id, &display_name).await? {
        if taken.sha256 != sha256 {
            return Err(ApiError::conflict(format!(
                "{}@{} already holds different content under {}; publish a new tag instead",
                coordinates.slug, coordinates.tag, coordinates.name
            )));
        }
        return Ok(published_response(
            taken,
            &bucket.slug,
            false,
            StatusCode::OK,
        ));
    }

    // The quota: the same rule the media lane applies (user override ?? the
    // site default; None = unlimited), checked before anything is written.
    let config = site_config(&state).await?;
    let quota = match user.quota_bytes {
        Some(q) => Some(q),
        None => config.upload.default_quota_bytes,
    };
    if let Some(quota) = quota {
        let used = state.store.sum_live_sizes(user.id).await?;
        if used + body.len() as i64 > quota {
            return Err(ApiError::too_large(format!(
                "quota exceeded: {used} bytes used, the limit is {quota}"
            )));
        }
    }

    let new_file = NewFile {
        owner_id: user.id,
        parent_id: None,
        name: display_name.clone(),
        kind: artifact_kind(&coordinates.name),
        // The row's mime is descriptive only; `/dl` always answers
        // application/octet-stream.
        mime: "application/octet-stream".to_owned(),
        size: body.len() as i64,
        sha256: sha256.clone(),
        bucket_id: Some(bucket_id),
        storage_backend: storage_backend.as_str().to_owned(),
        storage_key: sha256.clone(),
        // No thumbnail: this lane never transcodes, so there is no derived
        // variant to record.
        thumbnail_key: None,
        original_name,
    };
    match state.store.create_file(new_file).await {
        Ok(record) => {
            // The row exists; now land the bytes verbatim under their own
            // hash. `/dl` verifies them against this address on every read,
            // so a half-written publication can never be served as valid.
            if let Err(err) = bucket_store.put(BlobSlot::Media, &sha256, &body).await {
                // Do not leave a row whose bytes are missing: retire it and
                // report the storage failure honestly.
                let _ = state.store.soft_delete_file(record.id).await;
                return Err(err.into());
            }
            Ok(published_response(
                record,
                &bucket.slug,
                true,
                StatusCode::CREATED,
            ))
        }
        // A concurrent insert can hit EITHER unique axis. Content resolves
        // only an EXACT-coordinate repeat; a different coordinate is an
        // explicit conflict rather than an alias of the winner's old row.
        Err(i0721_store::StoreError::Conflict(_)) => {
            if let Some(existing) = state
                .store
                .get_file_by_owner_bucket_and_sha256(user.id, Some(bucket_id), &sha256)
                .await?
            {
                if existing.name != display_name {
                    return Err(ApiError::conflict(format!(
                        "these bytes are already published under {}; publish different content or use that coordinate",
                        existing.name
                    )));
                }
                return Ok(published_response(
                    existing,
                    &bucket.slug,
                    false,
                    StatusCode::OK,
                ));
            }
            let Some(existing) =
                published_row_named(&state, user.id, bucket_id, &display_name).await?
            else {
                return Err(ApiError::conflict(
                    "the publication name was taken concurrently; retry",
                ));
            };
            if existing.sha256 != sha256 {
                return Err(ApiError::conflict(format!(
                    "{}@{} already holds different content under {}",
                    coordinates.slug, coordinates.tag, coordinates.name
                )));
            }
            Ok(published_response(
                existing,
                &bucket.slug,
                false,
                StatusCode::OK,
            ))
        }
        Err(err) => Err(err.into()),
    }
}

/// The owner's live row in `bucket_id` carrying exactly this publication
/// name, if any — the idempotency axis's read side.
///
/// An EXACT store lookup (`get_file_by_owner_bucket_and_name`): owner ×
/// bucket × live × name, no window and no page size. The earlier version
/// scanned one page of the owner's root rows, which would have stopped
/// finding a publication once an owner held more rows than the page —
/// publishing that name twice would then have inserted a SECOND row
/// instead of answering the 409. The publisher is a member with an
/// explicit grant (admin holds every bit by role), and the lookup is
/// scoped to their own row, so `None` never makes another owner's row
/// reachable.
async fn published_row_named(
    state: &AppState,
    owner_id: uuid::Uuid,
    bucket_id: uuid::Uuid,
    display_name: &str,
) -> Result<Option<i0721_proto::FileRecord>, ApiError> {
    Ok(state
        .store
        .get_file_by_owner_bucket_and_name(owner_id, Some(bucket_id), display_name)
        .await?)
}

/// The success shape.
fn published_response(
    record: i0721_proto::FileRecord,
    bucket_slug: &str,
    created: bool,
    status: StatusCode,
) -> Response {
    let url = format!("/dl/{}", record.sha256);
    // The coordinates ride back out of the display name's shape.
    let (slug, tag) = record
        .name
        .split_once('@')
        .and_then(|(slug, rest)| rest.split_once('~').map(|(tag, _)| (slug, tag)))
        .unwrap_or((record.name.as_str(), ""));
    let body = PublishedArtifact {
        id: record.id.to_string(),
        sha256: record.sha256.clone(),
        bucket: bucket_slug.to_owned(),
        slug: slug.to_owned(),
        tag: tag.to_owned(),
        name: if record.original_name.is_empty() {
            record.name.clone()
        } else {
            record.original_name.clone()
        },
        size: record.size,
        url,
        created,
    };
    (status, Json(body)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_segments_reject_path_like_values() {
        for good in ["dist", "evernight", "v1.2.3", "linux-amd64", "a_b"] {
            assert!(is_release_segment(good), "{good} is a legal segment");
        }
        for bad in ["", ".hidden", "..", "a/b", "a b", "a@b", "a~b", "发布"] {
            assert!(!is_release_segment(bad), "{bad} must be refused");
        }
    }

    #[test]
    fn artifact_class_is_never_image() {
        assert_eq!(artifact_kind("manifest.json"), FileKind::Document);
        assert_eq!(artifact_kind("evernight-linux-amd64"), FileKind::Media);
        assert_eq!(artifact_kind("a.png"), FileKind::Media);
    }

    #[test]
    fn publication_name_carries_the_coordinates() {
        let (display, original) = published_name("evernight", "v1.2.3", "app.tar.gz");
        assert_eq!(display, "evernight@v1.2.3~app.tar.gz");
        assert_eq!(original, "app.tar.gz");
        // The display name is still a legal file name.
        i0721_proto::validate_file_name(&display).expect("legal");
    }

    /// The concatenated name is bounded by the RECORD rule, not by the parts:
    /// slug and tag may each be 64 bytes, so a legal artifact name can still
    /// produce an illegal row name.
    #[test]
    fn a_long_coordinate_combination_is_rejected_not_persisted() {
        let long = "a".repeat(255);
        let (display, _) = published_name(&"s".repeat(64), &"t".repeat(64), &long);
        assert!(
            display.len() > 255,
            "the fixture must actually overflow the limit"
        );
        assert!(
            i0721_proto::validate_file_name(&display).is_err(),
            "the concatenation must be refused, not silently stored"
        );
    }
}
