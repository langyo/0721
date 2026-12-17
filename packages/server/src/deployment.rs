//! i0721's deployment settings — paths, tuning, storage selection — read from
//! one configuration file.
//!
//! The server's [`crate::config::Config`] has always resolved through an
//! injected lookup (`from_env_with`); this module is the file-backed lookup,
//! so the knobs come from a versioned file instead of scattered environment
//! variables.
//!
//! # The embedder's contract
//!
//! `main` installs the store once, then threads one resolve function through
//! everything — the `Config` load, the blob-registry credential lookup, and
//! the bootstrap params:
//!
//! ```no_run
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let _ = i0721_server::deployment::install(i0721_server::deployment::load()?);
//! let resolve = i0721_server::deployment::resolver();
//! let config = i0721_server::config::Config::from_env_with(&resolve)?;
//! # Ok(()) }
//! ```
//!
//! # What stays in the environment
//!
//! Boot roots and credentials are deliberately NOT in this module's table:
//! `I0721_DATABASE_URL`, `JWT_SECRET`, `I0721_LISTEN`, `I0721_PUBLIC_ORIGIN`,
//! `I0721_SEED_ADMIN_PASSWORD`, and the `I0721_PASSWORD_LOGIN` pin resolve
//! through the fall-through (undeclared keys answer `None`, and the embedder
//! chains the environment read). The blob registry's per-bucket credential
//! keys are likewise DB-driven and dynamic — they can never be enumerated in
//! a static table, so they keep their environment source.
//!
//! # Hard cut
//!
//! Every key in [`KEYS`] has NO environment slot: after this change the old
//! `I0721_MEDIA_ROOT` / `I0721_STORAGE_BACKEND` / … names are inert. The
//! compose deployments mount the file and set `I0721_CONFIG` instead.
//!
//! The one deliberate exception is `i0721.rpc_wire_mode`: the plana
//! facility's own switch name `PLANA_RPC_WIRE_MODE` stays a LIVE fallback
//! below the file (file > env > the default `dual`, resolved in
//! `config::Config::from_env_with`). An operator moving one instance to
//! `strict` must not have to learn a second spelling, and the family-wide
//! name is the one the plana documentation prints.

use std::sync::OnceLock;

use kirino_config::{ConfigError, ConfigStore, KeySpec, Schema};

/// The environment variable naming the configuration file (A-class boot root).
pub const CONFIG_ENV: &str = "I0721_CONFIG";

/// Every deployment knob this crate reads: the file key and the environment
/// name it used to come from.
pub const KEYS: &[(&str, &str)] = &[
    ("i0721.media_root", "I0721_MEDIA_ROOT"),
    ("i0721.static_dir", "I0721_STATIC_DIR"),
    ("i0721.upload_concurrency", "I0721_UPLOAD_CONCURRENCY"),
    ("i0721.cookie_secure", "I0721_COOKIE_SECURE"),
    ("i0721.storage_backend", "I0721_STORAGE_BACKEND"),
    ("i0721.ipfs_api", "I0721_IPFS_API"),
    ("i0721.s3_bucket", "I0721_S3_BUCKET"),
    ("i0721.log", "I0721_LOG"),
    // The `/api/rpc` wire dialect (`legacy` / `dual` / `strict`). Unlike
    // the rows above, the second name is NOT retired: the family-wide switch
    // stays a live fallback below the file ("Hard cut" above).
    (
        crate::config::RPC_WIRE_MODE_KEY,
        crate::config::RPC_WIRE_MODE_ENV,
    ),
];

/// This module's declarations.
///
/// ```
/// # use kirino_config::Schema;
/// let schema = i0721_server::deployment::schema();
/// assert!(schema.validate().is_ok());
/// ```
#[must_use]
pub fn schema() -> Schema {
    Schema::new(
        KEYS.iter()
            // No `.env(..)`: the cut is deliberate — the compose deployments
            // mount this file instead of carrying the old variables.
            .map(|(key, _)| KeySpec::plain(key))
            .collect(),
    )
}

/// Read the configuration file named by [`CONFIG_ENV`].
///
/// A missing file is not an error (every key falls back to its built-in
/// default); a malformed file or an unknown key **is**.
pub fn load() -> Result<ConfigStore, ConfigError> {
    ConfigStore::builder()
        .schema(schema())
        .file_from_env(CONFIG_ENV)
        .load()
}

/// Install the store for the process. Call once, early.
pub fn install(store: ConfigStore) -> Option<ConfigStore> {
    STORE.set(store).err()
}

/// The installed store, if [`install`] ran.
#[must_use]
pub fn store() -> Option<&'static ConfigStore> {
    STORE.get()
}

/// Whether `key` is one this module declares (as opposed to a boot root or a
/// DB-driven per-bucket credential key, which keep their environment source).
#[must_use]
pub fn is_declared(key: &str) -> bool {
    KEYS.iter().any(|(k, _)| *k == key)
}

/// Resolve one key from the installed store (`None` when nothing is installed
/// or the key is unset). Declared keys only — bootstrap params use the file
/// layer, while undeclared boot roots keep their environment source.
#[must_use]
pub fn value(key: &str) -> Option<String> {
    store()?.plain(key)
}

/// The resolve function the whole server threads through its seams: declared
/// keys come from the installed store; undeclared keys (boot roots, the
/// DB-driven per-bucket credential names) fall through to the process
/// environment, which remains their only source.
pub fn resolver() -> impl Fn(&str) -> Option<String> {
    move |key: &str| -> Option<String> {
        if is_declared(key) {
            store()?.plain(key)
        } else {
            std::env::var(key).ok()
        }
    }
}

static STORE: OnceLock<ConfigStore> = OnceLock::new();

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("i0721-deployment-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn the_schema_validates() {
        schema().validate().expect("i0721's declarations are legal");
    }

    #[test]
    fn keys_are_unique_and_namespaced() {
        let mut seen = std::collections::HashSet::new();
        for (key, _) in KEYS {
            assert!(key.starts_with("i0721."), "{key} must be namespaced");
            assert!(seen.insert(*key), "{key} declared twice");
        }
    }

    #[test]
    fn boot_roots_are_not_declared() {
        // The cut's boundary: these MUST fall through to the environment.
        for boot in [
            "I0721_DATABASE_URL",
            "JWT_SECRET",
            "I0721_LISTEN",
            "I0721_PUBLIC_ORIGIN",
            "I0721_SEED_ADMIN_PASSWORD",
            "I0721_PASSWORD_LOGIN",
        ] {
            assert!(!is_declared(boot), "{boot} is a boot root, not a file key");
        }
    }

    #[test]
    fn a_file_supplies_the_storage_knobs() {
        // Every declared key gets a value here: a row dropped from the table
        // would leave its setting unconfigurable (the load refuses the file
        // as carrying an unknown key) — MUT:i0721-key-row-dropped reds this
        // and the resolver boundary test together.
        let dir = scratch("file");
        let path = dir.join("i0721.toml");
        std::fs::write(
            &path,
            "[i0721]\n\
             media_root = \"/data/media\"\n\
             static_dir = \"/data/static\"\n\
             upload_concurrency = \"8\"\n\
             cookie_secure = \"always\"\n\
             storage_backend = \"ipfs\"\n\
             ipfs_api = \"http://kubo:5001\"\n\
             s3_bucket = \"i0721-blobs\"\n\
             rpc_wire_mode = \"strict\"\n\
             log = \"i0721_server=debug\"\n",
        )
        .expect("write");
        let store = ConfigStore::builder()
            .schema(schema())
            .file(&path)
            .load()
            .expect("load");
        for (key, value) in [
            ("i0721.media_root", "/data/media"),
            ("i0721.static_dir", "/data/static"),
            ("i0721.upload_concurrency", "8"),
            ("i0721.cookie_secure", "always"),
            ("i0721.storage_backend", "ipfs"),
            ("i0721.ipfs_api", "http://kubo:5001"),
            ("i0721.s3_bucket", "i0721-blobs"),
            ("i0721.log", "i0721_server=debug"),
            (crate::config::RPC_WIRE_MODE_KEY, "strict"),
        ] {
            assert_eq!(
                store.plain(key).as_deref(),
                Some(value),
                "{key} must resolve from the file"
            );
        }
    }

    #[test]
    fn an_undeclared_key_refuses_the_load() {
        let dir = scratch("unknown");
        let path = dir.join("i0721.toml");
        std::fs::write(&path, "[i0721]\nstorage_backed = \"ipfs\"\n").expect("write");
        assert!(ConfigStore::builder()
            .schema(schema())
            .file(&path)
            .load()
            .is_err());
    }

    #[test]
    fn the_resolver_boundary_is_declared_versus_undeclared() {
        // `resolver()` reads declared keys from the installed store and lets
        // undeclared ones fall through to `std::env::var` — the boot roots
        // (I0721_DATABASE_URL, JWT_SECRET, …) and the DB-driven per-bucket
        // credential names keep the environment as their only source. The
        // crate forbids `unsafe`, so the boundary itself is pinned by
        // `is_declared` (this test) plus the boot-roots-not-declared test.
        let dir = scratch("resolver");
        let path = dir.join("i0721.toml");
        std::fs::write(&path, "[i0721]\nstorage_backend = \"s3\"\n").expect("write");
        let store = ConfigStore::builder()
            .schema(schema())
            .file(&path)
            .load()
            .expect("load");
        let _ = install(store);
        let resolve = resolver();
        assert_eq!(resolve("i0721.storage_backend").as_deref(), Some("s3"));
        for boot in ["I0721_DATABASE_URL", "JWT_SECRET", "I0721_LISTEN"] {
            assert!(!is_declared(boot), "{boot} must stay undeclared");
        }
    }
}
