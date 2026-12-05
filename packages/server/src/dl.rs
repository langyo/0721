//! `GET` / `HEAD /dl/{64-hex sha256}` — the immutable, content-addressed
//! release-artifact lane.
//!
//! A key here is a PROMISE: the bytes that come back hash to exactly the
//! key in the address. Everything in this module follows from that one
//! sentence.
//!
//! ## What makes a key resolvable
//!
//! 1. The key is 64 lowercase hex characters — the canonical sha256 shape.
//!    Anything else (uppercase, short, dotted, a path fragment) answers the
//!    SAME 404 as a key nobody published: there is no format oracle.
//! 2. The key has at least one LIVE row in a DISTRIBUTION bucket
//!    ([`crate::distribution`]'s four conditions). A row anywhere else — a
//!    plain media bucket, the bootstrap bucket, a soft-deleted row — is not
//!    a publication, and answers 404.
//! 3. The sharing decision itself is NOT re-implemented here: the key is
//!    handed to the SAME kernel `/media` runs ([`crate::media::inspect`]),
//!    with a lane gate that admits only distribution rows. The R-J set
//!    predicate, the R-A authorized set, the `id ASC` serving row and the
//!    authoritative corrective read are therefore shared code, not a copy.
//!
//! ## What comes back
//!
//! - `Content-Type: application/octet-stream` — the bytes' meaning is the
//!   consumer's business, never this server's, and no transcoded variant
//!   can ever be handed out under a key that names different bytes.
//! - `Content-Disposition: attachment` with the row's publication file
//!   name (RFC 6266 / 5987, shared with the share lane).
//! - `Cache-Control: public, max-age=31536000, immutable` — a constant,
//!   because the bytes at a key can never change.
//! - `Content-Length`, a strong `ETag: "<key>"`, `Accept-Ranges: bytes`,
//!   and `x-checksum-sha256: <key>` for a one-line scripted check.
//! - `If-None-Match` → `304` with the same cache/ETag headers.
//! - `Range: bytes=a-b` → `206` with `Content-Range`; a range no byte of
//!   this object can satisfy → `416` with `Content-Range: bytes */<len>`.
//! - `HEAD` → every header of the `GET` (same `Content-Length`, same
//!   `ETag`, same immutable directive), no body.
//!
//! ## Streamed or not: the honest note
//!
//! [`crate::blob::BlobStore`] exposes only a whole-object `get`, so both the
//! sha256 verification and the `Range` slice happen IN MEMORY over the
//! bytes that `get` returned: the response body is a slice of an already
//! fully-read buffer, not a stream from the backend. Exit verification
//! therefore costs one full read of the object per request. Making this
//! streaming needs a ranged/streaming `get` on the trait — that is a
//! follow-up, not a claim this code makes.
//!
//! `HEAD` pays the same full read: that is the only way to make its strong
//! ETag and immutable directive honest when an object has been replaced
//! out-of-band. Its `Content-Length` comes from the verified byte length,
//! never from the row's potentially stale `size`. `dl_head_verifies_integrity_with_one_blob_read`
//! pins the read count; corrupt-object tests pin 500 + no-store on both verbs.
//!
//! ## Withdrawal
//!
//! `public, immutable` cannot be recalled. Deleting the row's object and
//! the row itself is the ONLY way to withdraw an artifact; unlisting its
//! bucket stops new clients from resolving the key but never un-downloads
//! anything already cached.

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;

use crate::distribution;
use crate::error::ApiError;
use crate::media::{self, error_response, inspect, KeyQuery, MediaContext, Reading};
use crate::pipeline::hex_sha256;
use crate::state::AppState;

/// The one cache directive every 2xx on this lane carries.
const IMMUTABLE: &str = "public, max-age=31536000, immutable";

/// Whether `key` is a canonical content address: 64 lowercase hex chars.
///
/// # Panics
///
/// Never.
#[must_use]
pub fn is_content_address(key: &str) -> bool {
    key.len() == 64
        && key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The 404 every unresolved `/dl` request answers with — one shape for a
/// malformed key, an unknown key, a non-distribution row and a
/// soft-deleted row, so the response reveals nothing about which it was.
fn not_found() -> Response {
    error_response(StatusCode::NOT_FOUND, "artifact not found")
}

/// `GET /dl/{key}` and `HEAD /dl/{key}`.
///
/// The two verbs share one handler: `HEAD` is the same decision with the
/// body suppressed, so the headers cannot drift apart.
///
/// # Errors
///
/// [`ApiError`] only for a broken setting or a backend fault; every
/// refusal is an in-band response.
pub async fn download(
    State(state): State<AppState>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    // 1. The canonical-shape gate — before any store read.
    if !is_content_address(&key) {
        return Ok(not_found());
    }

    // 2. The distribution buckets (the whitelist is read fresh per request).
    let qualifying = distribution::qualifying_bucket_ids(&state).await?;
    if qualifying.is_empty() {
        // Nothing is distributed on this deployment: the rest of the work
        // would only answer 404.
        return Ok(not_found());
    }

    // 3. Every live row must be a publication: the per-row gate keeps only
    //    rows whose bucket qualified AND that live under this exact
    //    address (a row whose sha256 disagrees is not this artifact).
    let keep = |row: &i0721_proto::FileRecord| {
        row.sha256 == key && row.bucket_id.is_some_and(|id| qualifying.contains(&id))
    };
    // The same gate also guards the kernel's side doors (a NULL-bucket row
    // resolves through the bootstrap bucket): a row outside the
    // distribution set is not this lane's business at all.
    let dispatch_policy =
        |row: &i0721_proto::FileRecord| row.bucket_id.is_some_and(|id| qualifying.contains(&id));

    // The credential is the media lane's actor resolution, unchanged: an
    // anonymous /media actor is anonymous here too, and a session (or a
    // capability URL, once that exists) reads the same rows through the
    // same grants.
    let actor = media::actor_of(&state, &headers).await?;
    // Both verbs verify the bytes. The method changes only whether a body is
    // returned, never whether the content address has been proved — an
    // immutable validator must not be emitted for unverified bytes.
    let context = MediaContext::with_body(actor).with_policy(&dispatch_policy);
    let reading = inspect(
        &state,
        KeyQuery {
            key: &key,
            keep: &keep,
        },
        context,
        &|state, actor, row| Box::pin(crate::media::actor_reads(state, actor, row)),
    )
    .await?;

    let (inspection, _a) = match reading {
        Reading::Serve(inspection, a) => (*inspection, a),
        // Anonymous and credential-less callers get the same 404 (I3); a
        // caller who reached the row but cannot be served gets the honest
        // 503 — never a 403, because "you lack a read bit on a release
        // artifact" is not information this lane owes anyone.
        //
        // The kernel already folds `Unavailable` to `Missing` for an
        // anonymous actor (`media::inspect`), so no `is_anonymous` guard is
        // repeated here: a second copy would be unreachable code that still
        // reads like a live guarantee.
        Reading::Missing | Reading::Denied => return Ok(not_found()),
        Reading::Unavailable => {
            return Ok(error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "storage backend unavailable",
            ));
        }
    };
    let row = inspection.row();
    // 4. The total length and the exit check. GET and HEAD both read and
    //    hash the object: a mismatch is an integrity failure, NOT a 200/206
    //    and NOT a 304. HEAD suppresses only its response body, so both
    //    lengths and validators describe bytes that were actually verified.
    let bytes: Option<Bytes> = inspection.body().cloned();
    let total: u64 = match &bytes {
        Some(bytes) => {
            let actual = hex_sha256(bytes);
            if actual != key {
                tracing::error!(
                    key,
                    actual,
                    row = %row.id,
                    "distribution artifact bytes do not match their content address — refusing to serve"
                );
                return Ok(error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "artifact content does not match its address",
                ));
            }
            bytes.len() as u64
        }
        None => u64::try_from(row.size).unwrap_or(0),
    };

    // 5. The file name the uploader published under.
    let file_name = if row.original_name.is_empty() {
        row.name.clone()
    } else {
        row.original_name.clone()
    };
    let disposition = content_disposition(&file_name);

    // 6. Conditional GET.
    let etag = format!("\"{key}\"");
    if let Some(inm) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
    {
        if etag_matches(inm, &etag) {
            let mut response = StatusCode::NOT_MODIFIED.into_response();
            let out = response.headers_mut();
            out.insert(header::ETAG, header_value(&etag));
            out.insert(header::CACHE_CONTROL, header_value(IMMUTABLE));
            out.insert(
                header::ACCEPT_RANGES,
                axum::http::HeaderValue::from_static("bytes"),
            );
            return Ok(response);
        }
    }

    // 7. Range. GET slices the bytes it already verified. HEAD performs the
    //    same arithmetic and returns the same 206/Content-Range/length without
    //    reading or slicing anything; an unsatisfiable range is 416 on both.
    let ranged = headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok());
    let (status, slice, content_range, response_length) = match ranged {
        None => (StatusCode::OK, bytes.clone(), None, total),
        Some(spec) => match parse_range(spec, total) {
            Some(ByteRange::Satisfiable { start, end }) => {
                let length = end - start + 1;
                let content_range = Some(format!("bytes {start}-{end}/{total}"));
                match &bytes {
                    None => (StatusCode::PARTIAL_CONTENT, None, content_range, length),
                    Some(bytes) => (
                        StatusCode::PARTIAL_CONTENT,
                        Some(bytes.slice(start as usize..=end as usize)),
                        content_range,
                        length,
                    ),
                }
            }
            // An unsatisfiable single range is a 416 naming the true length;
            // an unparseable or multi-range request is answered in full
            // (the RFC allows ignoring it, and it is simpler than
            // multipart/byteranges).
            Some(ByteRange::Unsatisfiable) => {
                let mut response = error_response(
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    "the requested range lies outside this artifact",
                );
                response.headers_mut().insert(
                    header::CONTENT_RANGE,
                    header_value(&format!("bytes */{total}")),
                );
                return Ok(response);
            }
            None => (StatusCode::OK, bytes.clone(), None, total),
        },
    };

    // 8. The response. HEAD's body is emptied by the framework (measured: the
    //    handler's body reaches `to_bytes` as 0 bytes on a HEAD request), so
    //    there is nothing to suppress HERE; the headers above state the
    //    verified length and that is what a HEAD actually promises.
    let body = slice.map(|s| s.to_vec()).unwrap_or_default();
    let mut response = (status, body).into_response();
    let out = response.headers_mut();
    out.insert(
        header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/octet-stream"),
    );
    out.insert(header::CONTENT_DISPOSITION, header_value(&disposition));
    out.insert(header::CACHE_CONTROL, header_value(IMMUTABLE));
    out.insert(header::ETAG, header_value(&etag));
    out.insert(
        header::ACCEPT_RANGES,
        axum::http::HeaderValue::from_static("bytes"),
    );
    out.insert(
        header::HeaderName::from_static("x-checksum-sha256"),
        header_value(&key),
    );
    // A metadata-only answer has no body for the framework to measure, so
    // the length must be stated explicitly (otherwise the framework writes
    // `0`). Set it on both verbs: GET and HEAD then agree for whole objects
    // AND for 206 slices, rather than only for the whole-object fast path.
    out.insert(
        header::CONTENT_LENGTH,
        header_value(&response_length.to_string()),
    );
    if let Some(range) = content_range {
        out.insert(header::CONTENT_RANGE, header_value(&range));
    }
    Ok(response)
}

/// Build a header value, dropping it (with a log line) rather than failing
/// the response when the value is not valid HTTP.
fn header_value(value: &str) -> axum::http::HeaderValue {
    axum::http::HeaderValue::from_str(value).unwrap_or_else(|err| {
        tracing::warn!(value, error = %err, "dropping an unrepresentable response header");
        axum::http::HeaderValue::from_static("")
    })
}

/// RFC 6266 / 5987 `attachment` disposition for the published name: an
/// ASCII-safe name rides `filename="…"`, anything else (or anything that
/// would need quoting) rides `filename*=UTF-8''…` with a plain fallback.
fn content_disposition(name: &str) -> String {
    let encoded = urlencode_rfc5987(name);
    let ascii_safe = name.is_ascii()
        && !name.contains('"')
        && !name.contains('\\')
        && !name.chars().any(char::is_control);
    if ascii_safe {
        format!("attachment; filename=\"{name}\"")
    } else {
        // The fallback is deliberately ASCII-only: a client that ignores
        // `filename*` must not receive a mangled or unsafe name.
        let fallback: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
    }
}

/// RFC 5987 percent-encoding of one file name — the share lane's encoder,
/// re-exported rather than re-implemented.
fn urlencode_rfc5987(value: &str) -> String {
    crate::share::urlencode_rfc5987(value)
}

/// A parsed `Range` header against one object length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRange {
    /// A satisfiable single range (`start <= end`, both inside the object).
    Satisfiable {
        /// First byte.
        start: u64,
        /// Last byte (inclusive).
        end: u64,
    },
    /// A well-formed range that names no byte of this object.
    Unsatisfiable,
}

/// Parse a single `bytes=` range against `total`.
///
/// Returns `None` for anything this lane does not implement (another unit,
/// malformed syntax, multiple ranges) — the caller answers such requests
/// in full, which RFC 9110 allows. `Some(Unsatisfiable)` is reserved for
/// ranges that are well-formed and genuinely beyond the object, because
/// those must answer 416 rather than silently succeed.
///
/// # Panics
///
/// Never.
#[must_use]
pub fn parse_range(spec: &str, total: u64) -> Option<ByteRange> {
    let spec = spec.trim();
    let rest = spec.strip_prefix("bytes=")?;
    // No comma: multiple ranges are not implemented (answered in full).
    if rest.contains(',') {
        return None;
    }
    let (first, last) = rest.split_once('-')?;
    let first = first.trim();
    let last = last.trim();
    if first.is_empty() {
        // `bytes=-N`: the LAST N bytes.
        let suffix: u64 = last.parse().ok()?;
        if suffix == 0 || total == 0 {
            return Some(ByteRange::Unsatisfiable);
        }
        let take = suffix.min(total);
        return Some(ByteRange::Satisfiable {
            start: total - take,
            end: total - 1,
        });
    }
    let start: u64 = first.parse().ok()?;
    if let Some(end_raw) = Some(last).filter(|last| !last.is_empty()) {
        let mut end: u64 = end_raw.parse().ok()?;
        if end < start {
            return Some(ByteRange::Unsatisfiable);
        }
        // A range STARTING at or past the end is unsatisfiable; one that
        // merely OVERHANGS is clamped to the last byte (RFC 9110: the
        // server may answer with the intersection).
        if total == 0 || start >= total {
            return Some(ByteRange::Unsatisfiable);
        }
        if end >= total {
            end = total - 1;
        }
        Some(ByteRange::Satisfiable { start, end })
    } else {
        // `bytes=N-`: everything from N.
        if start >= total {
            return Some(ByteRange::Unsatisfiable);
        }
        Some(ByteRange::Satisfiable {
            start,
            end: total - 1,
        })
    }
}

/// Whether an `If-None-Match` value covers `etag` (`*` covers everything;
/// the list is comma-separated; the weak prefix is tolerable for a
/// comparison that RFC 9110 defines as weak).
fn etag_matches(header_value: &str, etag: &str) -> bool {
    if header_value.trim() == "*" {
        return true;
    }
    header_value.split(',').any(|token| {
        let token = token.trim();
        let token = token.strip_prefix("W/").unwrap_or(token);
        token == etag
    })
}

#[cfg(test)]
mod tests {
    use super::{content_disposition, etag_matches, is_content_address, parse_range, ByteRange};

    const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// MUT:DL-KEY-FORM — loosening the address predicate (accept uppercase,
    /// short keys or dots) turns this red, and with it the "no format
    /// oracle" 404.
    #[test]
    fn only_lowercase_hex_64_is_a_content_address() {
        assert!(is_content_address(KEY));
        assert!(!is_content_address(&KEY.to_uppercase()));
        assert!(!is_content_address(&KEY[..63]));
        assert!(!is_content_address(&format!("{KEY}0")));
        assert!(!is_content_address(&format!("{}.json", &KEY[..59])));
        assert!(!is_content_address(""));
        assert!(!is_content_address("../etc/passwd"));
    }

    #[test]
    fn range_shapes_cover_the_rfc_cases() {
        assert_eq!(
            parse_range("bytes=0-9", 100),
            Some(ByteRange::Satisfiable { start: 0, end: 9 })
        );
        assert_eq!(
            parse_range("bytes=90-", 100),
            Some(ByteRange::Satisfiable { start: 90, end: 99 })
        );
        assert_eq!(
            parse_range("bytes=-10", 100),
            Some(ByteRange::Satisfiable { start: 90, end: 99 })
        );
        // Clamped, not refused: the object simply ends earlier.
        assert_eq!(
            parse_range("bytes=90-1000", 100),
            Some(ByteRange::Satisfiable { start: 90, end: 99 })
        );
        // Well-formed but outside the object.
        assert_eq!(
            parse_range("bytes=100-", 100),
            Some(ByteRange::Unsatisfiable)
        );
        assert_eq!(
            parse_range("bytes=200-300", 100),
            Some(ByteRange::Unsatisfiable)
        );
        assert_eq!(
            parse_range("bytes=5-1", 100),
            Some(ByteRange::Unsatisfiable)
        );
        // Not implemented shapes answer in full (`None`), never 416.
        assert_eq!(parse_range("bytes=0-1,5-9", 100), None);
        assert_eq!(parse_range("items=0-1", 100), None);
        assert_eq!(parse_range("bytes=abc-def", 100), None);
    }

    #[test]
    fn etag_comparison_covers_the_list_and_the_wildcard() {
        let etag = format!("\"{KEY}\"");
        assert!(etag_matches(&etag, &etag));
        assert!(etag_matches(&format!("W/{etag}"), &etag));
        assert!(etag_matches(&format!("\"other\", {etag}"), &etag));
        assert!(etag_matches("*", &etag));
        assert!(!etag_matches("\"other\"", &etag));
    }

    #[test]
    fn attachment_names_are_ascii_plan_and_rfc5987() {
        assert_eq!(
            content_disposition("evernight-linux-amd64"),
            "attachment; filename=\"evernight-linux-amd64\""
        );
        let non_ascii = content_disposition("发布物.bin");
        assert!(non_ascii.starts_with("attachment; filename=\""));
        assert!(non_ascii.contains("filename*=UTF-8''"));
        // The ASCII plan carries no raw non-ASCII byte.
        assert!(non_ascii.is_ascii());
        // A quote never escapes into the quoted string.
        let quoted = content_disposition("a\"b");
        assert!(quoted.contains("filename*=UTF-8''"));
    }
}
