//! Process configuration — the A bootstrap layer.
//!
//! Every knob is an environment variable so the container image stays
//! configuration-free: the deployment layer (compose / systemd) passes
//! values, the site configuration lives in the `settings` table. A set
//! variable that fails to parse is an explicit error — never a silent
//! fallback.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use ipnet::IpNet;
use plana::jsonrpc::WireMode;

/// Default bind address. The port stays unprivileged on purpose: the runtime
/// image runs as a non-root user, which cannot bind ports below 1024.
pub const DEFAULT_LISTEN: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED), 8080);

/// Default root for blobs (`media/` and `media-cache/` live below it),
/// matching the legacy `MEDIA_DIR` / `MEDIA_CACHE_DIR` semantics.
pub const DEFAULT_MEDIA_ROOT: &str = "data";

/// Default directory of the web UI dist (the DEV lane: without the
/// `embedded-frontend` feature the server reads the tree from disk at
/// request time; with it the dist is compiled in and this is unused).
pub const DEFAULT_STATIC_DIR: &str = "dist/webui";

/// Default concurrent upload-pipeline slots (the legacy limit was 4).
pub const DEFAULT_UPLOAD_CONCURRENCY: usize = 4;

/// Hard request-body cap (the legacy router limit); the configurable
/// per-site `upload.image-size-limit` is enforced on top of it.
pub const BODY_LIMIT: usize = 16 * 1024 * 1024;

/// Default first-boot admin password (README says it loudly: change it).
pub const DEFAULT_SEED_ADMIN_PASSWORD: &str = "admin";

/// Default for `I0721_COOKIE_SECURE`.
pub const DEFAULT_COOKIE_SECURE: &str = "auto";

/// The configuration-file key carrying the `/api/rpc` wire dialect.
pub const RPC_WIRE_MODE_KEY: &str = "i0721.rpc_wire_mode";

/// The environment fallback for [`RPC_WIRE_MODE_KEY`]: the plana
/// facility's own switch name, so the family documentation and this crate
/// cannot drift apart on what the variable is called.
pub const RPC_WIRE_MODE_ENV: &str = plana_rpc_server::WIRE_MODE_ENV;

/// Why the environment could not be turned into a [`Config`].
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// A required variable is not set.
    #[error("{var} is not set — the service refuses to start without it")]
    Missing {
        /// The variable name.
        var: &'static str,
    },
    /// `I0721_LISTEN` is not a socket address.
    #[error("I0721_LISTEN `{value}` is not a socket address")]
    Listen {
        /// The raw value.
        value: String,
        /// The parser error.
        #[source]
        source: std::net::AddrParseError,
    },
    /// `I0721_UPLOAD_CONCURRENCY` is not a positive integer.
    #[error("I0721_UPLOAD_CONCURRENCY `{value}` is not a positive integer")]
    UploadConcurrency {
        /// The raw value.
        value: String,
    },
    /// `I0721_TRUSTED_PROXIES` contains a non-CIDR entry.
    #[error("I0721_TRUSTED_PROXIES entry `{value}` is not a CIDR network")]
    TrustedProxies {
        /// The raw value.
        value: String,
    },
    /// `I0721_PUBLIC_ORIGIN` is not an absolute https origin (the http
    /// exception is localhost/127.0.0.1/::1 only).
    #[error("I0721_PUBLIC_ORIGIN `{value}` is not an absolute https origin (http only for localhost/127.0.0.1, no path, no userinfo)")]
    PublicOrigin {
        /// The raw value.
        value: String,
    },
    /// `I0721_COOKIE_SECURE` is not one of `auto` / `always` / `never`.
    #[error("I0721_COOKIE_SECURE `{value}` is not one of auto, always, never")]
    CookieSecure {
        /// The raw value.
        value: String,
    },
    /// The `/api/rpc` wire dialect spelling — from the file key
    /// [`RPC_WIRE_MODE_KEY`] or its environment fallback
    /// [`RPC_WIRE_MODE_ENV`] — is not one of `legacy` / `dual` /
    /// `strict`.
    #[error("{origin} `{value}` is not one of legacy, dual, strict")]
    WireMode {
        /// Which source carried the value (the file key or the environment
        /// name). Not called `source`: thiserror reads that name as the
        /// error's underlying cause.
        origin: &'static str,
        /// The raw value.
        value: String,
    },
}

/// Widen one address into its singleton network (`/32` or `/128`).
fn ip_to_singleton_net(ip: IpAddr) -> IpNet {
    match ip {
        IpAddr::V4(v4) => {
            IpNet::V4(ipnet::Ipv4Net::new(v4, 32).expect("a valid v4 address accepts /32"))
        }
        IpAddr::V6(v6) => {
            IpNet::V6(ipnet::Ipv6Net::new(v6, 128).expect("a valid v6 address accepts /128"))
        }
    }
}

/// Whether `net` covers `ip` (mixed families simply do not match).
#[must_use]
pub fn net_contains(net: &IpNet, ip: IpAddr) -> bool {
    match (net, ip) {
        (IpNet::V4(net), IpAddr::V4(ip)) => net.contains(&ip),
        (IpNet::V6(net), IpAddr::V6(ip)) => net.contains(&ip),
        _ => false,
    }
}

/// Parse a comma-separated CIDR list (`I0721_TRUSTED_PROXIES`).
fn parse_trusted_proxies(raw: &str) -> Result<Vec<IpNet>, ConfigError> {
    let mut nets = Vec::new();
    for entry in raw.split(',') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        // CIDRs parse directly; a bare host address widens to /32 (or
        // /128) so "192.168.1.1" and "10.0.0.0/8" both work.
        let candidate = entry
            .parse::<IpNet>()
            .ok()
            .or_else(|| entry.parse::<IpAddr>().ok().map(ip_to_singleton_net));
        nets.push(candidate.ok_or_else(|| ConfigError::TrustedProxies {
            value: entry.to_owned(),
        })?);
    }
    Ok(nets)
}

/// Resolve the `/api/rpc` wire dialect: file > environment > `dual`.
///
/// The spelling belongs to the plana facility — the same `parse_wire_mode`
/// its own `RpcServerConfig::from_env()` uses — so a configuration file,
/// an environment variable and the facility can never disagree on what a
/// name means, and a typo is a start failure rather than a silent `dual`
/// (the dialect decides which clients the instance refuses).
fn resolve_rpc_wire_mode(
    file: Option<(&'static str, String)>,
    env: Option<(&'static str, String)>,
) -> Result<WireMode, ConfigError> {
    match file.or(env) {
        Some((origin, raw)) => plana_rpc_server::parse_wire_mode(&raw)
            .map_err(|_| ConfigError::WireMode { origin, value: raw }),
        None => Ok(WireMode::Dual),
    }
}

/// The wire dialect's canonical spelling — the parse spelling, which
/// `/api/health` reports next to the dual-read counters.
#[must_use]
pub fn rpc_wire_mode_spelling(mode: WireMode) -> &'static str {
    match mode {
        WireMode::Legacy => "legacy",
        WireMode::Dual => "dual",
        WireMode::Strict => "strict",
    }
}

/// Environment-driven process configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// PostgreSQL URL handed to the store.
    pub database_url: String,
    /// HTTP bind address.
    pub listen: SocketAddr,
    /// HS256 secret for the transition-era JWTs.
    pub jwt_secret: String,
    /// Root of the blob directories (`media/`, `media-cache/`).
    pub media_root: PathBuf,
    /// Directory of the web UI dist (dev mode; see [`DEFAULT_STATIC_DIR`]).
    pub static_dir: PathBuf,
    /// Concurrent upload-pipeline slots.
    pub upload_concurrency: usize,
    /// `tracing` filter directive.
    pub log_filter: String,
    /// First-boot admin password (empty user table only).
    pub seed_admin_password: String,
    /// `I0721_COOKIE_SECURE`: `auto` (default, trust X-Forwarded-Proto),
    /// `always` (edge terminates TLS without forwarding the scheme) or `never`.
    pub cookie_secure: String,
    /// Networks whose `X-Forwarded-For` is honored for client-IP
    /// derivation (login throttling). Empty = never trust the header.
    pub trusted_proxies: Vec<IpNet>,
    /// The deployment's public origin (`I0721_PUBLIC_ORIGIN`), an
    /// absolute https URL (http allowed for localhost/127.0.0.1 dev).
    /// Drives the OAuth redirect URI; absent = Host derivation.
    pub public_origin: Option<String>,
    /// The blob backend selection, read ONLY while the bucket migration
    /// is pending (R-U): `None` is the normal state after 0007 applied.
    pub storage_backend: Option<String>,
    /// The `/api/rpc` wire dialect: the file's `i0721.rpc_wire_mode`, else
    /// the environment's `PLANA_RPC_WIRE_MODE`, else the migration default
    /// `dual`. Read once at start; a bad spelling refuses the start.
    pub rpc_wire_mode: WireMode,
}

impl Config {
    /// Read the configuration from the process environment.
    ///
    /// # Errors
    ///
    /// [`ConfigError`] when a required variable is missing or a set
    /// variable cannot be parsed.
    /// The knobs as this process is deployed: declared keys come from the
    /// configuration file (via the installed store), boot roots and the
    /// DB-driven per-bucket credential names fall through to the environment.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_env_with(crate::deployment::resolver())
    }

    /// Injection point so configuration mapping is testable without racing
    /// on process-global environment variables.
    #[doc(hidden)]
    pub fn from_env_with(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let database_url = lookup("I0721_DATABASE_URL").ok_or(ConfigError::Missing {
            var: "I0721_DATABASE_URL",
        })?;
        let jwt_secret = lookup("JWT_SECRET").ok_or(ConfigError::Missing { var: "JWT_SECRET" })?;
        let listen = match lookup("I0721_LISTEN") {
            Some(raw) => raw
                .clone()
                .parse()
                .map_err(|source| ConfigError::Listen { value: raw, source })?,
            None => DEFAULT_LISTEN,
        };
        let media_root = PathBuf::from(
            lookup("I0721_MEDIA_ROOT").unwrap_or_else(|| DEFAULT_MEDIA_ROOT.to_owned()),
        );
        let static_dir = PathBuf::from(
            lookup("I0721_STATIC_DIR").unwrap_or_else(|| DEFAULT_STATIC_DIR.to_owned()),
        );
        let upload_concurrency = match lookup("I0721_UPLOAD_CONCURRENCY") {
            Some(raw) => raw
                .parse::<usize>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or(ConfigError::UploadConcurrency { value: raw.clone() })?,
            None => DEFAULT_UPLOAD_CONCURRENCY,
        };
        let log_filter =
            lookup("I0721_LOG").unwrap_or_else(|| "i0721_server=info,tower_http=warn".to_owned());
        let seed_admin_password = lookup("I0721_SEED_ADMIN_PASSWORD")
            .unwrap_or_else(|| DEFAULT_SEED_ADMIN_PASSWORD.to_owned());
        let trusted_proxies = match lookup("I0721_TRUSTED_PROXIES") {
            Some(raw) => parse_trusted_proxies(&raw)?,
            None => Vec::new(),
        };
        let public_origin = match lookup("I0721_PUBLIC_ORIGIN") {
            Some(raw) => {
                let raw = raw.trim().to_owned();
                let parsed = url::Url::parse(&raw)
                    .map_err(|_| ConfigError::PublicOrigin { value: raw.clone() })?;
                let scheme_ok = parsed.scheme() == "https"
                    || (parsed.scheme() == "http"
                        && matches!(
                            parsed.host_str(),
                            Some("localhost") | Some("127.0.0.1") | Some("::1")
                        ));
                let pathless = parsed.path() == "/" || parsed.path() == "";
                if !scheme_ok || !pathless || parsed.username() != "" {
                    return Err(ConfigError::PublicOrigin { value: raw });
                }
                // Normalize without the trailing slash.
                let mut origin = parsed.to_string();
                while origin.ends_with('/') {
                    origin.pop();
                }
                Some(origin)
            }
            None => None,
        };
        let rpc_wire_mode = resolve_rpc_wire_mode(
            lookup(RPC_WIRE_MODE_KEY).map(|raw| (RPC_WIRE_MODE_KEY, raw)),
            lookup(RPC_WIRE_MODE_ENV).map(|raw| (RPC_WIRE_MODE_ENV, raw)),
        )?;
        Ok(Self {
            database_url,
            listen,
            jwt_secret,
            media_root,
            static_dir,
            upload_concurrency,
            log_filter,
            seed_admin_password,
            cookie_secure: {
                let value = lookup("I0721_COOKIE_SECURE")
                    .unwrap_or_else(|| DEFAULT_COOKIE_SECURE.to_owned());
                // Fail fast: a typo must not silently fall back to `auto`
                // (that is how a production https edge ends up serving the
                // session cookie without `Secure`).
                match value.as_str() {
                    "auto" | "always" | "never" => value,
                    other => {
                        return Err(ConfigError::CookieSecure {
                            value: other.to_owned(),
                        })
                    }
                }
            },
            trusted_proxies,
            public_origin,
            storage_backend: lookup("I0721_STORAGE_BACKEND"),
            rpc_wire_mode,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trusted_proxies_parse_cidrs_and_bare_ips() {
        let nets = parse_trusted_proxies("10.0.0.0/8, 192.168.1.1, 2001:db8::/32").unwrap();
        assert_eq!(nets.len(), 3);
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert!(net_contains(&nets[0], ip("10.1.2.3")));
        assert!(net_contains(&nets[1], ip("192.168.1.1")));
        assert!(!net_contains(&nets[1], ip("192.168.1.2")));
        assert!(net_contains(&nets[2], ip("2001:db8::1")));
        assert!(!net_contains(&nets[0], ip("2001:db8::1")));
        assert!(parse_trusted_proxies(" , ").unwrap().is_empty());
        assert!(parse_trusted_proxies("not-a-net").is_err());
        let err = parse_trusted_proxies("10.0.0.0/8, bogus").unwrap_err();
        assert!(err.to_string().contains("bogus"));
    }

    #[test]
    fn listen_errors_carry_the_raw_value() {
        let err = "not-an-addr".parse::<SocketAddr>().unwrap_err();
        let err = ConfigError::Listen {
            value: "not-an-addr".to_owned(),
            source: err,
        };
        assert!(err.to_string().contains("I0721_LISTEN"));
    }
}

#[cfg(test)]
mod listen_tests {
    use super::DEFAULT_LISTEN;

    /// The runtime image runs as a non-root user: a default below 1024 would
    /// make every container boot fail on bind. Pin the unprivileged default.
    #[test]
    fn default_listen_port_is_unprivileged() {
        assert!(
            DEFAULT_LISTEN.port() >= 1024,
            "default listen must stay >= 1024"
        );
    }
}

#[cfg(test)]
mod from_env_with_tests {
    use super::{Config, ConfigError, RPC_WIRE_MODE_ENV, RPC_WIRE_MODE_KEY};
    use plana::jsonrpc::WireMode;

    fn lookup<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            vars.iter()
                .find(|(k, _)| **k == *key)
                .map(|(_, v)| String::from(*v))
        }
    }

    fn required() -> Vec<(&'static str, &'static str)> {
        vec![
            ("I0721_DATABASE_URL", "postgres://x/y"),
            ("JWT_SECRET", "s"),
        ]
    }

    /// The required roots plus one wire-dialect spelling under `name`.
    fn with_wire_var(name: &'static str, raw: &'static str) -> Vec<(&'static str, &'static str)> {
        let mut vars = required();
        vars.push((name, raw));
        vars
    }

    #[test]
    fn seed_admin_password_defaults_to_the_documented_value() {
        let config = Config::from_env_with(lookup(&required())).unwrap();
        assert_eq!(
            config.seed_admin_password,
            super::DEFAULT_SEED_ADMIN_PASSWORD
        );
    }

    #[test]
    fn seed_admin_password_honors_the_override() {
        let mut vars = required();
        vars.push(("I0721_SEED_ADMIN_PASSWORD", "first-boot-secret"));
        let config = Config::from_env_with(lookup(&vars)).unwrap();
        assert_eq!(config.seed_admin_password, "first-boot-secret");
    }

    #[test]
    fn missing_database_url_fails_loudly() {
        let err = Config::from_env_with(lookup(&[])).unwrap_err();
        assert!(matches!(
            err,
            super::ConfigError::Missing {
                var: "I0721_DATABASE_URL"
            }
        ));
    }

    /// MUT:wire-default-dual — the unset knob must land on `dual`: never
    /// `strict` implicitly (that would refuse every legacy client on an
    /// unconfigured boot) and never `legacy`. Reading a different arm in
    /// `resolve_rpc_wire_mode` turns this red.
    #[test]
    fn rpc_wire_mode_defaults_to_dual() {
        let config = Config::from_env_with(lookup(&required())).unwrap();
        assert_eq!(config.rpc_wire_mode, WireMode::Dual);
    }

    /// MUT:wire-env-map — dropping the environment lookup (a bare default)
    /// turns this red: the family-wide `PLANA_RPC_WIRE_MODE` must reach the
    /// config under all three spellings.
    #[test]
    fn rpc_wire_mode_maps_the_three_spellings_from_the_env() {
        for (raw, mode) in [
            ("legacy", WireMode::Legacy),
            ("dual", WireMode::Dual),
            ("strict", WireMode::Strict),
        ] {
            let config =
                Config::from_env_with(lookup(&with_wire_var(RPC_WIRE_MODE_ENV, raw))).unwrap();
            assert_eq!(config.rpc_wire_mode, mode, "{raw:?}");
        }
    }

    /// file > env: the configured file outranks the environment, and the
    /// file alone configures the dialect. (The file layer itself — the
    /// installed store answering the declared key — is pinned by
    /// `deployment::tests::a_file_supplies_the_storage_knobs`.)
    #[test]
    fn rpc_wire_mode_file_wins_over_the_env() {
        let mut vars = with_wire_var(RPC_WIRE_MODE_ENV, "strict");
        vars.push((RPC_WIRE_MODE_KEY, "legacy"));
        let config = Config::from_env_with(lookup(&vars)).unwrap();
        assert_eq!(
            config.rpc_wire_mode,
            WireMode::Legacy,
            "the file outranks the environment"
        );
        let config =
            Config::from_env_with(lookup(&with_wire_var(RPC_WIRE_MODE_KEY, "strict"))).unwrap();
        assert_eq!(
            config.rpc_wire_mode,
            WireMode::Strict,
            "the file alone configures the dialect"
        );
    }

    /// MUT:wire-fail-fast — swallowing the parse error into the default
    /// turns this red. A typo (`stric`, a capitalized or a padded spelling)
    /// must refuse the start, naming the source and the raw value: the
    /// dialect decides which clients the instance refuses, so a silent
    /// `dual` would hide a misconfigured `strict` cutover behind a
    /// healthy-looking boot.
    #[test]
    fn an_invalid_rpc_wire_mode_fails_fast() {
        for (name, raw) in [
            (RPC_WIRE_MODE_KEY, "stric"),
            (RPC_WIRE_MODE_ENV, "Dual"),
            (RPC_WIRE_MODE_ENV, "strict "),
        ] {
            let err = Config::from_env_with(lookup(&with_wire_var(name, raw))).unwrap_err();
            assert!(
                matches!(
                    &err,
                    ConfigError::WireMode { origin, value } if *origin == name && *value == raw
                ),
                "{name}={raw:?} must be refused with its source and value, got {err:?}"
            );
            let text = err.to_string();
            assert!(
                text.contains(name) && text.contains(raw),
                "the message names the source and the value: {text}"
            );
        }
    }

    /// The health spelling is the parse spelling: whatever the plana
    /// facility accepts round-trips through `rpc_wire_mode_spelling`.
    #[test]
    fn rpc_wire_mode_spelling_round_trips_the_parse_spelling() {
        for raw in ["legacy", "dual", "strict"] {
            let mode = plana_rpc_server::parse_wire_mode(raw).unwrap();
            assert_eq!(super::rpc_wire_mode_spelling(mode), raw);
        }
    }
}
