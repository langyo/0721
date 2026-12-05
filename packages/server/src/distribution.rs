//! The distribution-bucket policy — the ONE place "may this bucket carry
//! release artifacts" is answered.
//!
//! A bucket qualifies only when ALL FOUR hold, read fresh on every call
//! (no cache — an operator's flip takes effect on the next request):
//!
//! 1. its slug is named in the `storage_dispatch.buckets` setting
//!    (default empty = nothing is distributed);
//! 2. `anonymous_read = TRUE` — a distribution artifact is public;
//! 3. `grant_on_signup = FALSE` — a new account must not be able to reach
//!    (or write to) the release namespace by default; publishing needs an
//!    explicit grant;
//! 4. `is_bootstrap = FALSE` — the bootstrap bucket is every deployment's
//!    generic upload target and must never double as the release namespace.
//!
//! The setting is read through the R-F four-state contract: `Absent` is an
//! empty list, `Value` must be an array of non-empty strings (anything
//! else is `Corrupt`), `Corrupt`/`Unreadable` are an ERROR naming the key —
//! a broken setting may not silently turn into "nothing is distributed"
//! for a lane whose refusals are indistinguishable 404s (I2).
//!
//! Removal semantics: a distribution artifact's `public, immutable`
//! directive cannot be recalled once a client has it. Withdrawing one means
//! deleting its object AND its row — unlisting the bucket only stops NEW
//! clients from resolving the key; it never un-downloads anything.

use crate::bucket_acl::resolve_access;
use crate::error::ApiError;
use crate::state::AppState;
use i0721_proto::StorageBucketRecord;

/// The settings key holding the distribution bucket whitelist (a JSON
/// array of bucket slugs).
pub const DISPATCH_BUCKETS_SETTINGS_KEY: &str = "storage_dispatch.buckets";

/// The reason a bucket is (not) a distribution namespace — named so the
/// publish lane can say WHY a slug was refused without leaking whether the
/// bucket exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DistributionRefusal {
    /// The slug is not in the whitelist.
    NotListed,
    /// The whitelisted bucket is not anonymously readable.
    NotAnonymousRead,
    /// The whitelisted bucket still grants on signup.
    GrantOnSignup,
    /// The whitelisted bucket is the deployment's bootstrap bucket.
    Bootstrap,
}

impl DistributionRefusal {
    /// The stable machine-readable tag (logs and the publish lane's refusal
    /// body).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotListed => "not_listed",
            Self::NotAnonymousRead => "not_anonymous_read",
            Self::GrantOnSignup => "grant_on_signup",
            Self::Bootstrap => "bootstrap",
        }
    }
}

/// The four conditions, evaluated on one bucket row.
///
/// The answer is the refusal, never a store error — the caller decides how
/// loudly to say it.
pub fn qualifies(bucket: &StorageBucketRecord, listed: bool) -> Result<(), DistributionRefusal> {
    if !listed {
        return Err(DistributionRefusal::NotListed);
    }
    if !bucket.anonymous_read {
        return Err(DistributionRefusal::NotAnonymousRead);
    }
    if bucket.grant_on_signup {
        return Err(DistributionRefusal::GrantOnSignup);
    }
    if bucket.is_bootstrap {
        return Err(DistributionRefusal::Bootstrap);
    }
    Ok(())
}

/// The R-F four-state read of the whitelist: the slug list, or an error
/// naming what is wrong with the setting.
///
/// # Errors
///
/// [`ApiError`] (500) for `Corrupt` / `Unreadable` / a store failure; the
/// message names the key and the state and never the raw payload of a
/// readable-but-wrong row beyond what the operator wrote there.
pub async fn whitelist(state: &AppState) -> Result<Vec<String>, ApiError> {
    use i0721_store::SettingsState;
    match state
        .store
        .settings_state(DISPATCH_BUCKETS_SETTINGS_KEY)
        .await?
    {
        SettingsState::Absent => Ok(Vec::new()),
        SettingsState::Value(serde_json::Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let Some(slug) = item.as_str() else {
                    return Err(ApiError::internal(format!(
                        "the {DISPATCH_BUCKETS_SETTINGS_KEY} setting is corrupt: \
                         not an array of bucket slugs"
                    )));
                };
                if slug.is_empty() {
                    return Err(ApiError::internal(format!(
                        "the {DISPATCH_BUCKETS_SETTINGS_KEY} setting is corrupt: \
                         it carries an empty bucket slug"
                    )));
                }
                out.push(slug.to_owned());
            }
            Ok(out)
        }
        SettingsState::Value(_) => Err(ApiError::internal(format!(
            "the {DISPATCH_BUCKETS_SETTINGS_KEY} setting is corrupt: not an array"
        ))),
        SettingsState::Corrupt { .. } => Err(ApiError::internal(format!(
            "the {DISPATCH_BUCKETS_SETTINGS_KEY} setting is corrupt: not valid JSON"
        ))),
        SettingsState::Unreadable { err } => Err(ApiError::internal(format!(
            "the {DISPATCH_BUCKETS_SETTINGS_KEY} setting is unreadable: {err}"
        ))),
    }
}

/// The bucket rows that pass all four conditions right now. The read lane
/// keeps the live rows whose `bucket_id` is in this set.
///
/// # Errors
///
/// As [`whitelist`], plus the store's bucket listing.
pub async fn qualifying_bucket_ids(
    state: &AppState,
) -> Result<std::collections::HashSet<uuid::Uuid>, ApiError> {
    let listed = whitelist(state).await?;
    let mut out = std::collections::HashSet::new();
    for bucket in state.store.list_storage_buckets().await? {
        if listed.iter().any(|slug| slug == &bucket.slug) && qualifies(&bucket, true).is_ok() {
            out.insert(bucket.id);
        }
    }
    Ok(out)
}

/// The distribution bucket a publish request names, with the caller's
/// explicit `write` right on it.
///
/// Every refusal here is a flat 404 with the same body: "no such
/// distribution bucket". The distinctions are logged, never told — a
/// caller without rights must not learn that the slug exists (the same
/// posture the invisible-bucket arm of `run_upload` takes).
///
/// # Errors
///
/// [`ApiError::not_found`] for every refusal; [`whitelist`]'s errors when
/// the setting itself is broken.
pub async fn publish_target(
    state: &AppState,
    user: &i0721_proto::UserRecord,
    slug: &str,
) -> Result<StorageBucketRecord, ApiError> {
    let refusal = ApiError::not_found("no such distribution bucket");
    let listed = whitelist(state).await?;
    let is_listed = listed.iter().any(|name| name == slug);
    let Some(bucket) = state.store.get_storage_bucket_by_slug(slug).await? else {
        // An unknown slug and an unlisted one are indistinguishable to the
        // caller (both 404) — the log is where the distinction lives.
        tracing::info!(
            slug,
            reason = DistributionRefusal::NotListed.as_str(),
            "distribution publish refused"
        );
        return Err(refusal);
    };
    if let Err(reason) = qualifies(&bucket, is_listed) {
        tracing::info!(
            slug,
            reason = reason.as_str(),
            "distribution publish refused"
        );
        return Err(refusal);
    }
    // The publish right: an explicit `write` grant. `grant_on_signup` is
    // FALSE for a qualifying bucket, so a member's only path to a bit here
    // is a `bucket_grants` row. An ADMIN holds every bit by role — that
    // is the deployment operator, and refusing them would leave a fresh
    // deployment unable to publish its own first release.
    let access = resolve_access(state.store.as_ref(), user, &bucket).await?;
    if !access.write {
        tracing::info!(slug, user = %user.id, "distribution publish refused");
        return Err(refusal);
    }
    Ok(bucket)
}

#[cfg(test)]
mod tests {
    use super::*;
    use i0721_proto::BucketBackend;
    use jiff::Timestamp;

    fn bucket(
        anonymous_read: bool,
        grant_on_signup: bool,
        is_bootstrap: bool,
    ) -> StorageBucketRecord {
        StorageBucketRecord {
            id: uuid::Uuid::new_v4(),
            slug: "dist".to_owned(),
            display_name: "dist".to_owned(),
            backend: BucketBackend::Local,
            location: "loc".to_owned(),
            endpoint_ref: "x".to_owned(),
            anonymous_read,
            grant_on_signup,
            enabled: true,
            is_bootstrap,
            created_at: Timestamp::now(),
        }
    }

    /// All four conditions are load-bearing: flipping any ONE of them
    /// turns the qualifying bucket into a refusal (and says which).
    #[test]
    fn all_four_conditions_gate_a_distribution_bucket() {
        assert_eq!(qualifies(&bucket(true, false, false), true), Ok(()));
        assert_eq!(
            qualifies(&bucket(true, false, false), false),
            Err(DistributionRefusal::NotListed)
        );
        assert_eq!(
            qualifies(&bucket(false, false, false), true),
            Err(DistributionRefusal::NotAnonymousRead)
        );
        assert_eq!(
            qualifies(&bucket(true, true, false), true),
            Err(DistributionRefusal::GrantOnSignup)
        );
        assert_eq!(
            qualifies(&bucket(true, false, true), true),
            Err(DistributionRefusal::Bootstrap)
        );
    }

    /// `enabled` is NOT one of the four conditions: a disabled bucket still
    /// QUALIFIES (the availability predicate refuses at serve time, with
    /// the 503/404 shape, not at policy time).
    #[test]
    fn enabled_is_not_a_qualification_condition() {
        let mut row = bucket(true, false, false);
        row.enabled = false;
        assert_eq!(qualifies(&row, true), Ok(()));
    }
}
