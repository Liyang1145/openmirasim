//! Host key proxy (W2-2).
//!
//! Real upstream API keys stay in the server process. A sandboxed session gets:
//!
//! - a session token (`ost_` + 64 hex chars), valid only for that session, until it ends
//!   or its TTL passes, and
//! - for each configured provider, a loopback base URL (`http://127.0.0.1:<port>/p/<id>`)
//!   in the environment variable the agent already reads (`ANTHROPIC_BASE_URL`, ...),
//!   with the session token in the matching key variable (`ANTHROPIC_API_KEY`, ...).
//!
//! The proxy accepts the session token in `x-api-key`, `api-key` or
//! `Authorization: Bearer`, drops every client credential and hop-by-hop header,
//! injects the real key the way the provider expects it, and streams the upstream
//! response (SSE included) back unchanged. It never follows redirects, so a key cannot
//! be replayed to another host, and it only listens on loopback.
//!
//! Inside `bwrap`, reaching the host loopback needs a shared network namespace, so
//! [`ProxyEnvSandbox`] turns networking on for proxied sessions. The agent still holds
//! no key; restricting other egress (nftables / slirp4netns) is a separate step.
//!
//! With a [`pool::PoolRouter`], a session's space can route a provider through a
//! subscription pool instead of the single configured key: the proxy leases an account,
//! and on a rate limit or key rejection retries the same request on the next account
//! before anything reaches the agent (the body is already buffered). A provider may then
//! have no static key at all ([`ProviderConfig::pooled`]); sessions in spaces without a
//! pool for it get `503`.

mod credit_meter;
pub mod crypto;
pub mod failover;
pub use credit_meter::CreditRates;
pub(crate) use credit_meter::CreditTurn;
pub mod pool;
#[cfg(test)]
mod pool_tests;
#[cfg(test)]
mod tests;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use om_core::ids::{PoolAccountId, SessionId, SpaceId};
use om_core::proxy::{ProviderInfo, ProviderKind};
use om_core::sandbox::{CommandSpec, Sandbox, SandboxMode, SandboxSpec};
use om_core::{CoreError, CoreResult};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// Prefix of session tokens handed to agents.
pub const SESSION_TOKEN_PREFIX: &str = "ost_";

/// One upstream provider and its real key. `Debug` never prints the key.
#[derive(Clone)]
pub struct ProviderConfig {
    /// Path segment (`[a-z0-9_-]+`), e.g. `anthropic`, `deepseek`.
    pub id: String,
    pub kind: ProviderKind,
    /// Upstream base URL, including any version prefix the SDK expects in its base URL
    /// (`https://api.anthropic.com`, `https://api.openai.com/v1`,
    /// `https://api.deepseek.com`).
    pub upstream: String,
    /// `None` for a provider served only through subscription pools.
    api_key: Option<String>,
    /// Overrides the kind's default environment variable names.
    pub base_url_env: Option<String>,
    pub api_key_env: Option<String>,
}

impl ProviderConfig {
    pub fn new(
        id: impl Into<String>,
        kind: ProviderKind,
        upstream: impl Into<String>,
        api_key: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            kind,
            upstream: upstream.into(),
            api_key: Some(api_key.into()),
            base_url_env: None,
            api_key_env: None,
        }
    }

    /// A provider with no server-wide key: only sessions whose space has a subscription
    /// pool for it can use it.
    pub fn pooled(id: impl Into<String>, kind: ProviderKind, upstream: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind,
            upstream: upstream.into(),
            api_key: None,
            base_url_env: None,
            api_key_env: None,
        }
    }

    /// Uses custom environment variable names (e.g. `DEEPSEEK_BASE_URL`).
    pub fn with_env(mut self, base_url_env: &str, api_key_env: &str) -> Self {
        self.base_url_env = Some(base_url_env.into());
        self.api_key_env = Some(api_key_env.into());
        self
    }

    fn env_names(&self) -> (String, String) {
        let (b, k) = self.kind.default_env();
        (
            self.base_url_env.clone().unwrap_or_else(|| b.into()),
            self.api_key_env.clone().unwrap_or_else(|| k.into()),
        )
    }
}

impl fmt::Debug for ProviderConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderConfig")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("upstream", &self.upstream)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// Proxy settings.
#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub providers: Vec<ProviderConfig>,
    /// Lifetime of a session token; a resumed session gets a fresh one.
    pub token_ttl: Duration,
    /// Largest request body forwarded upstream.
    pub max_body_bytes: usize,
    pub connect_timeout: Duration,
    /// Honor `HTTPS_PROXY` / `HTTP_PROXY` / `NO_PROXY` for upstream calls (needed where
    /// providers are only reachable through an outbound proxy).
    pub use_system_proxy: bool,
    /// Longest gap between two reads of an upstream response (streams included).
    pub read_timeout: Duration,
    /// Longest time to receive a client's request body.
    pub body_timeout: Duration,
    /// Requests forwarded at once across all sessions; more get `503`.
    pub max_concurrent: usize,
    /// Requests forwarded at once for one session; more get `429`.
    pub max_concurrent_per_session: u64,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            providers: Vec::new(),
            token_ttl: Duration::from_secs(24 * 3600),
            max_body_bytes: 8 * 1024 * 1024,
            connect_timeout: Duration::from_secs(10),
            use_system_proxy: true,
            read_timeout: Duration::from_secs(300),
            body_timeout: Duration::from_secs(60),
            max_concurrent: 256,
            max_concurrent_per_session: 16,
        }
    }
}

/// Per-session request counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProxyStats {
    pub requests: u64,
    pub upstream_errors: u64,
}

/// What a session's agent receives: its token and the environment to set.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionGrant {
    pub token: String,
    pub env: BTreeMap<String, String>,
}

impl fmt::Debug for SessionGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionGrant")
            .field("env_keys", &self.env.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

struct Grant {
    session_id: SessionId,
    /// The session's space, which selects its subscription pools.
    space_id: Option<SpaceId>,
    expires_at: Instant,
    /// The member and turn a metered request is billed to; set by the session actor.
    credit_turn: Option<CreditTurn>,
    requests: AtomicU64,
    upstream_errors: AtomicU64,
    in_flight: AtomicU64,
}

/// Tokens and their sessions, kept under one lock so the two maps never disagree and
/// no two locks are ever taken in different orders.
#[derive(Default)]
struct GrantStore {
    /// sha256(token) -> grant
    grants: HashMap<String, Arc<Grant>>,
    /// session -> sha256(token), so a session holds at most one live token.
    by_session: HashMap<SessionId, String>,
}

impl GrantStore {
    fn purge_expired(&mut self, now: Instant) {
        let expired: Vec<String> = self
            .grants
            .iter()
            .filter(|(_, g)| g.expires_at <= now)
            .map(|(h, _)| h.clone())
            .collect();
        for h in expired {
            if let Some(g) = self.grants.remove(&h)
                && self.by_session.get(&g.session_id) == Some(&h)
            {
                self.by_session.remove(&g.session_id);
            }
        }
    }
}

/// A validated provider: its config plus the parsed base URL and the auth header value
/// (`None` for a pool-only provider).
struct Provider {
    config: ProviderConfig,
    base: reqwest::Url,
    key_header: Option<HeaderValue>,
}

/// The credential header for `key` the way `kind` expects it.
fn key_header(kind: ProviderKind, key: &str) -> Option<HeaderValue> {
    let mut v = HeaderValue::from_str(&match kind {
        ProviderKind::Anthropic => key.to_owned(),
        ProviderKind::OpenAi => format!("Bearer {key}"),
    })
    .ok()?;
    v.set_sensitive(true);
    Some(v)
}

fn set_key(headers: &mut HeaderMap, kind: ProviderKind, value: HeaderValue) {
    match kind {
        ProviderKind::Anthropic => headers.insert("x-api-key", value),
        ProviderKind::OpenAi => headers.insert(header::AUTHORIZATION, value),
    };
}

fn bearer_header(token: &str) -> Option<HeaderValue> {
    let mut v = HeaderValue::from_str(&format!("Bearer {token}")).ok()?;
    v.set_sensitive(true);
    Some(v)
}

fn raw_key_header(key: &str) -> Option<HeaderValue> {
    let mut v = HeaderValue::from_str(key).ok()?;
    v.set_sensitive(true);
    Some(v)
}

fn ensure_anthropic_beta_token(headers: &mut HeaderMap, token: &str) {
    let existing: Vec<String> = headers
        .get_all("anthropic-beta")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    if existing.iter().any(|item| item.eq_ignore_ascii_case(token)) {
        return;
    }
    let combined = if existing.is_empty() {
        token.to_owned()
    } else {
        format!("{},{token}", existing.join(","))
    };
    if let Ok(val) = HeaderValue::from_str(&combined) {
        headers.insert("anthropic-beta", val);
    }
}

/// Injects the upstream auth and required protocol headers for one leased pool account.
fn apply_account_headers(
    headers: &mut HeaderMap,
    provider_kind: ProviderKind,
    account_kind: om_core::subscription_pool::PoolAccountKind,
    secret: &pool::AccountSecret,
) -> bool {
    use om_core::subscription_pool::{PoolAccountKind, RelayAuthMode};

    headers.remove("x-api-key");
    headers.remove(header::AUTHORIZATION);

    match account_kind {
        PoolAccountKind::ApiKey => {
            let Some(val) = key_header(provider_kind, &secret.api_key) else {
                return false;
            };
            set_key(headers, provider_kind, val);
            true
        }
        PoolAccountKind::ExternalRelay => match secret.auth_mode {
            RelayAuthMode::Default => {
                let Some(val) = key_header(provider_kind, &secret.api_key) else {
                    return false;
                };
                set_key(headers, provider_kind, val);
                true
            }
            RelayAuthMode::Bearer => {
                let Some(val) = bearer_header(&secret.api_key) else {
                    return false;
                };
                headers.insert(header::AUTHORIZATION, val);
                true
            }
            RelayAuthMode::XApiKey => {
                let Some(val) = raw_key_header(&secret.api_key) else {
                    return false;
                };
                headers.insert("x-api-key", val);
                true
            }
        },
        PoolAccountKind::ClaudeOauth => {
            let Some(val) = bearer_header(&secret.api_key) else {
                return false;
            };
            headers.insert(header::AUTHORIZATION, val);
            ensure_anthropic_beta_token(headers, "oauth-2025-04-20");
            true
        }
        PoolAccountKind::CodexOauth => {
            let Some(val) = bearer_header(&secret.api_key) else {
                return false;
            };
            headers.insert(header::AUTHORIZATION, val);
            if let Some(aid) = &secret.account_id
                && let Ok(v) = HeaderValue::from_str(aid)
            {
                headers.insert("chatgpt-account-id", v);
            }
            if !headers.contains_key("openai-beta") {
                headers.insert(
                    "openai-beta",
                    HeaderValue::from_static("responses=experimental"),
                );
            }
            if !headers.contains_key("originator") {
                headers.insert("originator", HeaderValue::from_static("codex_cli_rs"));
            }
            true
        }
    }
}

/// Parses an upstream (or relay) base URL: http(s), a host, no query, fragment or
/// credentials; trailing slashes removed.
fn parse_upstream_base(raw: &str) -> CoreResult<reqwest::Url> {
    let url = reqwest::Url::parse(raw)
        .map_err(|e| CoreError::InvalidInput(format!("upstream URL: {e}")))?;
    if !matches!(url.scheme(), "https" | "http")
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str().is_none()
    {
        return Err(CoreError::InvalidInput(
            "upstream URL must be http(s) with a host and no query, fragment or credentials".into(),
        ));
    }
    let mut base = url;
    let trimmed = base.path().trim_end_matches('/').to_owned();
    base.set_path(&trimmed);
    Ok(base)
}

/// Validates that a pool relay or egress proxy URL does not target private, link-local,
/// metadata, or (unless explicitly enabled) loopback addresses.
pub(super) fn validate_proxy_target_host(
    url: &reqwest::Url,
    allow_loopback: bool,
) -> CoreResult<()> {
    validate_proxy_target_host_with_policy(url, allow_loopback, false)
}

/// Like [`validate_proxy_target_host`], with optional opt-in for loopback/RFC1918 LAN
/// self-hosted relays (`allow_private`), while ALWAYS blocking link-local / cloud metadata.
pub(super) fn validate_proxy_target_host_with_policy(
    url: &reqwest::Url,
    allow_loopback: bool,
    allow_private: bool,
) -> CoreResult<()> {
    let Some(host) = url.host_str() else {
        return Err(CoreError::InvalidInput("URL must include a host".into()));
    };
    let unbracketed = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    let ip_candidate = unbracketed.split('%').next().unwrap_or(unbracketed);

    if let Ok(ip) = ip_candidate.parse::<IpAddr>() {
        let is_loopback = match ip {
            IpAddr::V4(v4) => v4.is_loopback(),
            IpAddr::V6(v6) => {
                v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|m| m.is_loopback())
            }
        };
        if is_loopback {
            if !(allow_loopback || allow_private) {
                return Err(CoreError::InvalidInput(
                    "loopback proxy destinations are disabled (set OM_ALLOW_PRIVATE_RELAY_UPSTREAMS=1 to allow local relays)".into(),
                ));
            }
            return Ok(());
        }
        if allow_private {
            let is_rfc1918_or_tailscale = match ip {
                IpAddr::V4(v4) => {
                    let [a, b, _, _] = v4.octets();
                    v4.is_private() || (a == 100 && (64..=127).contains(&b))
                }
                IpAddr::V6(v6) => {
                    (v6.segments()[0] & 0xfe00) == 0xfc00
                        || v6.to_ipv4_mapped().is_some_and(|v4| {
                            let [a, b, _, _] = v4.octets();
                            v4.is_private() || (a == 100 && (64..=127).contains(&b))
                        })
                }
            };
            if is_rfc1918_or_tailscale {
                return Ok(());
            }
        }
        let disallowed = match ip {
            IpAddr::V4(v4) => crate::api::push::is_disallowed_ipv4(v4),
            IpAddr::V6(v6) => crate::api::push::is_disallowed_ipv6(v6),
        };
        if disallowed {
            return Err(CoreError::InvalidInput(
                "proxy destination IP address is not a public destination".into(),
            ));
        }
        return Ok(());
    }
    if host.starts_with('[') || host.ends_with(']') {
        return Err(CoreError::InvalidInput("invalid IPv6 host in URL".into()));
    }
    let domain = host.trim_end_matches('.').to_ascii_lowercase();
    if domain == "localhost" || domain.ends_with(".localhost") {
        if !(allow_loopback || allow_private) {
            return Err(CoreError::InvalidInput(
                "localhost proxy destinations are disabled (set OM_ALLOW_PRIVATE_RELAY_UPSTREAMS=1 to allow local relays)".into(),
            ));
        }
        return Ok(());
    }
    if domain == "metadata" || domain == "metadata.google.internal" {
        return Err(CoreError::InvalidInput(format!(
            "proxy destination host `{domain}` is not a public destination"
        )));
    }
    if !allow_private && (domain.ends_with(".internal") || domain.ends_with(".local")) {
        return Err(CoreError::InvalidInput(format!(
            "proxy destination host `{domain}` is not a public destination"
        )));
    }
    Ok(())
}

struct Inner {
    addr: SocketAddr,
    config: ProxyConfig,
    providers: HashMap<String, Provider>,
    store: Mutex<GrantStore>,
    in_flight: Arc<tokio::sync::Semaphore>,
    /// Bounds concurrent buffered request bodies in RAM (16 * 8 MiB <= 128 MiB worst-case).
    body_slots: Arc<tokio::sync::Semaphore>,
    client: reqwest::Client,
    pools: Option<Arc<pool::PoolRouter>>,
    /// Upstream clients per account egress proxy URL.
    egress_clients: Mutex<HashMap<String, reqwest::Client>>,
    /// Shared model credit metering for the providers it lists.
    credit_meter: Option<credit_meter::CreditMeter>,
    /// Bounds simultaneous usage collectors for metered responses.
    credit_slots: Arc<tokio::sync::Semaphore>,
}

/// Handle to the running proxy. Cheap to clone.
#[derive(Clone)]
pub struct KeyProxy {
    inner: Arc<Inner>,
}

fn hash(token: &str) -> String {
    use std::fmt::Write;
    Sha256::digest(token.as_bytes())
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

fn new_token() -> CoreResult<String> {
    use std::fmt::Write;
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf)
        .map_err(|e| CoreError::Storage(format!("OS random source failed: {e}")))?;
    Ok(buf
        .iter()
        .fold(String::from(SESSION_TOKEN_PREFIX), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        }))
}

fn validate(config: &ProxyConfig) -> CoreResult<HashMap<String, Provider>> {
    if config.max_concurrent == 0 || config.max_concurrent_per_session == 0 {
        return Err(CoreError::InvalidInput(
            "proxy concurrency limits must be at least 1".into(),
        ));
    }
    let mut providers = HashMap::new();
    let mut env_names = std::collections::HashSet::new();
    for p in &config.providers {
        let id_ok = !p.id.is_empty()
            && p.id.len() <= 32
            && p.id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
        if !id_ok {
            return Err(CoreError::InvalidInput(format!(
                "provider id `{}` must be 1-32 chars of [a-z0-9_-]",
                p.id
            )));
        }
        let base = parse_upstream_base(&p.upstream).map_err(|_| {
            CoreError::InvalidInput(format!(
                "provider `{}` upstream must be an http(s) URL with a host and no query, fragment or credentials",
                p.id
            ))
        })?;
        let key_header = match &p.api_key {
            None => None,
            Some(k) if k.trim().is_empty() => {
                return Err(CoreError::InvalidInput(format!(
                    "provider `{}` has an empty API key",
                    p.id
                )));
            }
            Some(k) => Some(key_header(p.kind, k).ok_or_else(|| {
                CoreError::InvalidInput(format!(
                    "provider `{}` API key is not a valid header value",
                    p.id
                ))
            })?),
        };
        let (b, k) = p.env_names();
        for name in [b, k] {
            if !env_names.insert(name.clone()) {
                return Err(CoreError::InvalidInput(format!(
                    "environment variable `{name}` is used by two providers; set distinct names with with_env"
                )));
            }
        }
        let provider = Provider {
            config: p.clone(),
            base,
            key_header,
        };
        if providers.insert(p.id.clone(), provider).is_some() {
            return Err(CoreError::InvalidInput(format!(
                "duplicate provider id `{}`",
                p.id
            )));
        }
    }
    Ok(providers)
}

impl KeyProxy {
    /// Validates the config, binds `bind` (must be a loopback address; port 0 picks one)
    /// and serves until the returned task is aborted.
    pub async fn start(
        config: ProxyConfig,
        bind: SocketAddr,
    ) -> CoreResult<(Self, JoinHandle<()>)> {
        Self::start_with_pools(config, bind, None).await
    }

    /// [`KeyProxy::start`] with subscription pools: sessions granted with
    /// [`KeyProxy::grant_in_space`] use their space's default pool for a provider.
    pub async fn start_with_pools(
        config: ProxyConfig,
        bind: SocketAddr,
        pools: Option<Arc<pool::PoolRouter>>,
    ) -> CoreResult<(Self, JoinHandle<()>)> {
        Self::start_full(config, bind, pools, None).await
    }

    /// [`KeyProxy::start`] that meters the providers listed in `rates` against the
    /// session's space credit pool.
    pub async fn start_with_credit_pool(
        config: ProxyConfig,
        bind: SocketAddr,
        db: crate::db::Db,
        rates: CreditRates,
    ) -> CoreResult<(Self, JoinHandle<()>)> {
        Self::start_full(config, bind, None, Some((db, rates))).await
    }

    /// Subscription pools and shared model credit together; either may be absent.
    /// Metering applies to the request whichever account (static key or pool) serves it.
    pub async fn start_full(
        config: ProxyConfig,
        bind: SocketAddr,
        pools: Option<Arc<pool::PoolRouter>>,
        credit: Option<(crate::db::Db, CreditRates)>,
    ) -> CoreResult<(Self, JoinHandle<()>)> {
        if !bind.ip().is_loopback() {
            return Err(CoreError::InvalidInput(
                "the key proxy only listens on a loopback address".into(),
            ));
        }
        let providers = validate(&config)?;
        let credit_meter = match credit {
            Some((db, rates)) => {
                rates.validate(|id| providers.contains_key(id))?;
                Some(credit_meter::CreditMeter { rates, db })
            }
            None => None,
        };
        let mut builder = reqwest::Client::builder()
            .connect_timeout(config.connect_timeout)
            .read_timeout(config.read_timeout)
            .redirect(reqwest::redirect::Policy::none());
        if !config.use_system_proxy {
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|e| CoreError::InvalidInput(format!("http client: {e}")))?;
        let listener = TcpListener::bind(bind).await?;
        let addr = listener.local_addr()?;
        let in_flight = Arc::new(tokio::sync::Semaphore::new(config.max_concurrent));
        let body_slots = Arc::new(tokio::sync::Semaphore::new(
            config.max_concurrent.clamp(1, 16),
        ));
        let credit_slots = Arc::new(tokio::sync::Semaphore::new(
            config.max_concurrent.clamp(1, 16),
        ));
        let proxy = Self {
            inner: Arc::new(Inner {
                credit_meter,
                credit_slots,
                in_flight,
                body_slots,
                addr,
                config,
                providers,
                store: Mutex::default(),
                client,
                pools,
                egress_clients: Mutex::default(),
            }),
        };
        let app = Router::new()
            .route("/p/{provider}", any(forward_root))
            .route("/p/{provider}/{*rest}", any(forward))
            .fallback(|| async { error(StatusCode::NOT_FOUND, "unknown route") })
            .with_state(proxy.clone());
        let task = tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app).await {
                tracing::error!(error = %e, "key proxy stopped");
            }
        });
        tracing::info!(%addr, providers = proxy.inner.providers.len(), "key proxy listening");
        Ok((proxy, task))
    }

    pub fn addr(&self) -> SocketAddr {
        self.inner.addr
    }

    /// Whether shared model credit metering is on.
    pub(crate) fn has_credit_pool(&self) -> bool {
        self.inner.credit_meter.is_some()
    }

    /// Each configured provider and whether its calls are metered, sorted by id.
    pub(crate) fn provider_status(&self) -> Vec<om_core::usage_dashboard::ProviderPlanStatus> {
        let mut v: Vec<_> = self
            .inner
            .providers
            .keys()
            .map(|id| om_core::usage_dashboard::ProviderPlanStatus {
                provider: id.clone(),
                metered: self
                    .inner
                    .credit_meter
                    .as_ref()
                    .is_some_and(|meter| meter.includes(id)),
            })
            .collect();
        v.sort_by(|a, b| a.provider.cmp(&b.provider));
        v
    }

    /// The billing slot of a live grant, when metering is on.
    pub(crate) fn credit_turn(&self, grant: &SessionGrant) -> Option<CreditTurn> {
        self.lookup(&grant.token)?.credit_turn.clone()
    }

    /// Configured providers, sorted by id, without keys.
    pub fn providers(&self) -> Vec<ProviderInfo> {
        let mut v: Vec<_> = self
            .inner
            .providers
            .values()
            .map(|p| ProviderInfo {
                id: p.config.id.clone(),
                kind: p.config.kind,
            })
            .collect();
        v.sort_by(|a, b| a.id.cmp(&b.id));
        v
    }

    /// Issues the session's token (revoking any previous one) and the environment its
    /// agent needs.
    pub fn grant(&self, session_id: &SessionId) -> CoreResult<SessionGrant> {
        self.issue(session_id, None)
    }

    /// [`KeyProxy::grant`] for a session of `space`, so its requests use the space's
    /// subscription pools.
    pub fn grant_in_space(
        &self,
        session_id: &SessionId,
        space: &SpaceId,
    ) -> CoreResult<SessionGrant> {
        self.issue(session_id, Some(space.clone()))
    }

    /// The pool router, when pools are enabled.
    pub fn pools(&self) -> Option<&Arc<pool::PoolRouter>> {
        self.inner.pools.as_ref()
    }

    /// Computes the agent environment variables for `space_id` using `token`.
    /// Only providers that have either a static host key or an enabled subscription pool in
    /// `space_id` are injected so unconfigured providers do not hijack a user's local CLI login.
    pub fn env_for_space(
        &self,
        space_id: Option<&SpaceId>,
        token: &str,
    ) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        for p in self.inner.providers.values() {
            let has_pool = self
                .inner
                .pools
                .as_ref()
                .zip(space_id)
                .is_some_and(|(router, space)| router.pool_for(space, &p.config.id).is_some());
            if p.key_header.is_none() && !has_pool {
                continue;
            }
            let (base_env, key_env) = p.config.env_names();
            env.insert(
                base_env,
                format!("http://{}/p/{}", self.inner.addr, p.config.id),
            );
            if p.config.kind == ProviderKind::OpenAi && key_env == "OPENAI_API_KEY" {
                env.insert("CODEX_API_KEY".into(), token.to_owned());
            }
            env.insert(key_env, token.to_owned());
        }
        env
    }

    fn issue(&self, session_id: &SessionId, space_id: Option<SpaceId>) -> CoreResult<SessionGrant> {
        let token = new_token()?;
        let h = hash(&token);
        let grant = Arc::new(Grant {
            session_id: session_id.clone(),
            space_id: space_id.clone(),
            expires_at: Instant::now() + self.inner.config.token_ttl,
            credit_turn: self.has_credit_pool().then(CreditTurn::default),
            requests: AtomicU64::new(0),
            upstream_errors: AtomicU64::new(0),
            in_flight: AtomicU64::new(0),
        });
        {
            let mut store = self.store();
            store.purge_expired(Instant::now());
            if let Some(old) = store.by_session.insert(session_id.clone(), h.clone()) {
                store.grants.remove(&old);
            }
            store.grants.insert(h, grant);
        }
        let env = self.env_for_space(space_id.as_ref(), &token);
        Ok(SessionGrant { token, env })
    }

    /// Revokes the session's token. Call when the session's agent stops.
    pub fn revoke_session(&self, session_id: &SessionId) {
        {
            let mut store = self.store();
            if let Some(h) = store.by_session.remove(session_id) {
                store.grants.remove(&h);
            }
        }
        if let Some(pools) = &self.inner.pools {
            pools.forget_session(session_id);
        }
    }

    /// Revokes `grant`'s token only if it is still the session's current one, so a
    /// stale owner cannot revoke the token a newer agent of the same session holds.
    pub fn revoke_grant(&self, session_id: &SessionId, grant: &SessionGrant) {
        let h = hash(&grant.token);
        let removed_current = {
            let mut store = self.store();
            let current = store.by_session.get(session_id) == Some(&h);
            if current {
                store.by_session.remove(session_id);
            }
            store.grants.remove(&h);
            current
        };
        if removed_current && let Some(pools) = &self.inner.pools {
            pools.forget_session(session_id);
        }
    }

    fn store(&self) -> std::sync::MutexGuard<'_, GrantStore> {
        self.inner
            .store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Counters for the session's current token.
    pub fn stats(&self, session_id: &SessionId) -> Option<ProxyStats> {
        let store = self.store();
        let h = store.by_session.get(session_id)?;
        store.grants.get(h).map(|g| ProxyStats {
            requests: g.requests.load(Ordering::Relaxed),
            upstream_errors: g.upstream_errors.load(Ordering::Relaxed),
        })
    }

    fn lookup(&self, token: &str) -> Option<Arc<Grant>> {
        if !token.starts_with(SESSION_TOKEN_PREFIX) {
            return None;
        }
        let store = self.store();
        store
            .grants
            .get(&hash(token))
            .filter(|g| g.expires_at > Instant::now())
            .cloned()
    }
}

fn error(status: StatusCode, message: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        serde_json::json!({"error": {"type": "om_proxy_error", "message": message}}).to_string(),
    )
        .into_response()
}

/// The session token the client sent, from whichever header its SDK uses. When several
/// credential headers are present, the one that looks like a session token wins.
fn client_token(headers: &HeaderMap) -> Option<&str> {
    let mut candidates = Vec::new();
    for name in ["x-api-key", "api-key"] {
        if let Some(v) = headers.get(name).and_then(|v| v.to_str().ok()) {
            candidates.push(v.trim());
        }
    }
    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        && let Some((scheme, token)) = auth.trim().split_once(' ')
        && scheme.eq_ignore_ascii_case("bearer")
    {
        candidates.push(token.trim());
    }
    candidates
        .iter()
        .find(|t| t.starts_with(SESSION_TOKEN_PREFIX))
        .or(candidates.first())
        .copied()
}

/// Request headers never forwarded upstream: credentials, hop-by-hop and
/// proxy-identifying headers.
fn drop_request_header(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "authorization"
            | "x-api-key"
            | "api-key"
            | "cookie"
            | "host"
            | "content-length"
            | "connection"
            | "keep-alive"
            | "proxy-authorization"
            | "proxy-authenticate"
            | "proxy-connection"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "forwarded"
    ) || name.as_str().starts_with("x-forwarded-")
}

fn drop_response_header(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "content-length"
            | "set-cookie"
    )
}

/// Value of a hex digit.
fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Percent-decodes one path segment; `None` on a malformed escape.
fn decode_segment(seg: &str) -> Option<Vec<u8>> {
    let b = seg.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hi = hex_val(*b.get(i + 1)?)?;
            let lo = hex_val(*b.get(i + 2)?)?;
            out.push(hi << 4 | lo);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Some(out)
}

/// Rejects paths that could climb out of the provider's base URL, change the query or
/// fragment, or be rewritten by URL parsers (which strip tabs and newlines), whether
/// written literally or percent-encoded.
fn safe_rest(rest: &str) -> bool {
    if rest.starts_with('/') {
        return false;
    }
    rest.split('/').all(|seg| {
        let Some(decoded) = decode_segment(seg) else {
            return false;
        };
        let bad_byte = decoded
            .iter()
            .chain(seg.as_bytes())
            .any(|&c| c <= 0x20 || c == 0x7f || matches!(c, b'?' | b'#' | b'\\' | b'/' | b';'));
        !bad_byte && decoded != b"." && decoded != b".."
    })
}

/// The upstream URL for `raw_rest` under `base`, checked again after parsing so it keeps
/// the base's scheme, host and port and stays under the base path.
fn upstream_url(base: &reqwest::Url, raw_rest: &str, query: Option<&str>) -> Option<reqwest::Url> {
    let mut s = base.as_str().trim_end_matches('/').to_owned();
    if !raw_rest.is_empty() {
        s.push('/');
        s.push_str(raw_rest);
    }
    if let Some(q) = query {
        if q.bytes().any(|c| c <= 0x20 || c == 0x7f || c == b'#') {
            return None;
        }
        s.push('?');
        s.push_str(q);
    }
    let url = reqwest::Url::parse(&s).ok()?;
    let base_path = base.path().trim_end_matches('/');
    let path_ok = url.path() == base_path
        || url.path() == format!("{base_path}/")
        || url.path().starts_with(&format!("{base_path}/"));
    (url.scheme() == base.scheme()
        && url.host_str() == base.host_str()
        && url.port_or_known_default() == base.port_or_known_default()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && path_ok)
        .then_some(url)
}

/// Header names a request's `Connection` header marks as hop-by-hop.
fn connection_named(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|n| n.trim().to_ascii_lowercase())
        .filter(|n| !n.is_empty())
        .collect()
}

/// Decrements a grant's in-flight count when the request (and its streamed response)
/// is done.
struct InFlight {
    grant: Arc<Grant>,
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.grant.in_flight.fetch_sub(1, Ordering::Relaxed);
    }
}

async fn forward_root(
    State(proxy): State<KeyProxy>,
    Path(provider): Path<String>,
    req: Request,
) -> Response {
    handle(proxy, provider, String::new(), req).await
}

async fn forward(
    State(proxy): State<KeyProxy>,
    Path((provider, rest)): Path<(String, String)>,
    req: Request,
) -> Response {
    handle(proxy, provider, rest, req).await
}

async fn handle(proxy: KeyProxy, provider_id: String, rest: String, req: Request) -> Response {
    let Some(grant) = client_token(req.headers()).and_then(|t| proxy.lookup(t)) else {
        return error(StatusCode::UNAUTHORIZED, "invalid or expired session token");
    };
    grant.requests.fetch_add(1, Ordering::Relaxed);
    let Some(provider) = proxy.inner.providers.get(&provider_id) else {
        return error(StatusCode::NOT_FOUND, "unknown provider");
    };
    let method = req.method().clone();
    if !matches!(
        method,
        Method::GET | Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) {
        return error(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
    }
    // Use the raw (still percent-encoded) path so the upstream sees exactly what the
    // client sent, after checking it cannot escape the base path. The router decoded
    // `provider`, so a raw path that does not start with it literally is refused
    // rather than falling back to the decoded rest.
    let _ = &rest;
    let raw_path = req.uri().path();
    let prefix = format!("/p/{provider_id}");
    let raw_rest = match raw_path.strip_prefix(&prefix) {
        Some("") => "",
        Some(r) if r.starts_with('/') => &r[1..],
        _ => return error(StatusCode::BAD_REQUEST, "path not allowed"),
    };
    if !safe_rest(raw_rest) {
        return error(StatusCode::BAD_REQUEST, "path not allowed");
    }
    let Some(url) = upstream_url(&provider.base, raw_rest, req.uri().query()) else {
        return error(StatusCode::BAD_REQUEST, "path not allowed");
    };
    let req_query = req.uri().query().map(str::to_owned);

    let meter = proxy
        .inner
        .credit_meter
        .as_ref()
        .filter(|meter| meter.includes(&provider_id));
    let metered = match meter {
        Some(meter) => match credit_meter::route(provider.config.kind, &method, raw_rest) {
            Ok(Some(api)) => {
                let Some(payer) = grant.credit_turn.as_ref().and_then(CreditTurn::payer) else {
                    return error(
                        StatusCode::FORBIDDEN,
                        "shared model credit requires an active member turn",
                    );
                };
                Some((meter, payer, api))
            }
            Ok(None) => None,
            Err(status) => return error(status, "endpoint is not enabled for shared model credit"),
        },
        None => None,
    };
    let raw_rest = raw_rest.to_owned();

    // Concurrency: check per-session cap BEFORE acquiring a global slot so a noisy session
    // cannot steal global capacity while being rate-limited with 429.
    let per_session = grant.in_flight.fetch_add(1, Ordering::Relaxed) + 1;
    if per_session > proxy.inner.config.max_concurrent_per_session {
        grant.in_flight.fetch_sub(1, Ordering::Relaxed);
        return error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many concurrent requests for this session",
        );
    }
    let Ok(permit) = proxy.inner.in_flight.clone().try_acquire_owned() else {
        grant.in_flight.fetch_sub(1, Ordering::Relaxed);
        return error(StatusCode::SERVICE_UNAVAILABLE, "proxy is busy");
    };
    let guard = InFlight {
        grant: grant.clone(),
        _permit: permit,
    };
    let credit_slot = if metered.is_some() {
        let Ok(slot) = proxy.inner.credit_slots.clone().try_acquire_owned() else {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "shared model credit proxy is busy",
            );
        };
        Some(slot)
    } else {
        None
    };

    let hop = connection_named(req.headers());
    let mut headers = HeaderMap::new();
    for (name, value) in req.headers() {
        if !drop_request_header(name) && !hop.iter().any(|h| h == name.as_str()) {
            headers.append(name.clone(), value.clone());
        }
    }
    let Ok(_body_permit) = proxy.inner.body_slots.clone().try_acquire_owned() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "proxy body buffer busy");
    };

    let body = match tokio::time::timeout(
        proxy.inner.config.body_timeout,
        axum::body::to_bytes(req.into_body(), proxy.inner.config.max_body_bytes),
    )
    .await
    {
        Ok(Ok(b)) => b,
        Ok(Err(_)) => return error(StatusCode::PAYLOAD_TOO_LARGE, "request body too large"),
        Err(_) => return error(StatusCode::REQUEST_TIMEOUT, "request body timed out"),
    };

    // Reserve credit before any upstream call. The (possibly rewritten) body is what
    // every pool attempt replays, and the one charge settles on the final response.
    let (body, charge) = match metered {
        Some((meter, payer, api)) => {
            let (body, charge) = match meter
                .admit(&grant.session_id, payer, &provider_id, api, body)
                .await
            {
                Ok(result) => result,
                Err(CoreError::InvalidInput(message)) => {
                    return error(StatusCode::BAD_REQUEST, &message);
                }
                Err(CoreError::LimitExceeded(message)) => {
                    return error(StatusCode::PAYMENT_REQUIRED, &message);
                }
                Err(CoreError::NotFound(message) | CoreError::Forbidden(message)) => {
                    return error(StatusCode::FORBIDDEN, &message);
                }
                Err(e) => {
                    tracing::error!(error = %e, session = %grant.session_id, "cannot reserve model credit");
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "shared model credit is unavailable",
                    );
                }
            };
            headers.remove(header::CONTENT_ENCODING);
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            headers.insert(
                header::ACCEPT_ENCODING,
                HeaderValue::from_static("identity"),
            );
            (
                body,
                Some(Charge {
                    charge,
                    api,
                    _slot: credit_slot,
                }),
            )
        }
        None => (body, None),
    };

    let pool = proxy.inner.pools.as_ref().and_then(|router| {
        let space = grant.space_id.as_ref()?;
        Some((router, router.pool_for(space, &provider_id)?))
    });
    if let Some((router, pool_id)) = pool {
        let target = Target {
            provider,
            provider_id: &provider_id,
            raw_rest: &raw_rest,
            query: req_query.as_deref(),
            method,
            headers,
            body,
        };
        return forward_pooled(&proxy, router, &pool_id, &grant, target, guard, charge).await;
    }

    let Some(key) = provider.key_header.clone() else {
        settle_rejected(charge).await;
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "no upstream account is configured for this provider in this space",
        );
    };
    set_key(&mut headers, provider.config.kind, key);
    let upstream = proxy
        .inner
        .client
        .request(method, url)
        .headers(headers)
        .body(body)
        .send()
        .await;
    drop(_body_permit);
    let resp = match upstream {
        Ok(r) => r,
        Err(e) => {
            let is_connect = e.is_connect();
            grant.upstream_errors.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(
                session = %grant.session_id,
                provider = %provider_id,
                error = %e.without_url(),
                "upstream request failed"
            );
            if is_connect {
                settle_rejected(charge).await;
            }
            return error(StatusCode::BAD_GATEWAY, "upstream request failed");
        }
    };
    stream_back(credit_meter::UpstreamReply::from(resp), guard, charge).await
}

/// Reads up to `limit` bytes of an error reply to classify it, and puts them back in
/// front of the rest so the client still gets the whole body.
async fn peek_body(reply: &mut credit_meter::UpstreamReply, limit: usize) -> bytes::Bytes {
    use futures::StreamExt;
    let mut body = std::mem::replace(&mut reply.body, futures::stream::empty().boxed());
    let mut buf = bytes::BytesMut::new();
    let mut failed = None;
    let read = async {
        while buf.len() < limit {
            match body.next().await {
                Some(Ok(chunk)) => buf.extend_from_slice(&chunk),
                Some(Err(e)) => {
                    failed = Some(e);
                    break;
                }
                None => break,
            }
        }
    };
    // An error body that trickles is read for at most a few seconds.
    let _ = tokio::time::timeout(Duration::from_secs(5), read).await;
    let head = buf.freeze();
    let mut front: Vec<Result<bytes::Bytes, reqwest::Error>> = Vec::new();
    if !head.is_empty() {
        front.push(Ok(head.clone()));
    }
    if let Some(e) = failed {
        front.push(Err(e));
    }
    reply.body = futures::stream::iter(front).chain(body).boxed();
    head
}

/// A reserved credit call riding on one proxied request.
struct Charge {
    charge: credit_meter::PendingCharge,
    api: credit_meter::WireApi,
    _slot: Option<tokio::sync::OwnedSemaphorePermit>,
}

/// Releases a reservation for a request that never reached a model.
async fn settle_rejected(charge: Option<Charge>) {
    if let Some(mut c) = charge {
        c.charge
            .finish(crate::db::credits::CreditSettlement::Rejected)
            .await;
    }
}

/// Copies an upstream response back to the client, holding `held` (concurrency slots,
/// pool lease) until the body is fully streamed.
/// A metered response settles its credit call from the usage it carries; any other
/// status settles as rejected or unverified before the body is streamed.
async fn stream_back<H: Send + Sync + 'static>(
    reply: credit_meter::UpstreamReply,
    held: H,
    charge: Option<Charge>,
) -> Response {
    use futures::StreamExt;
    let mut out = Response::builder().status(reply.status);
    let hop = connection_named(&reply.headers);
    for (name, value) in &reply.headers {
        if !drop_response_header(name) && !hop.iter().any(|h| h == name.as_str()) {
            out = out.header(name, value);
        }
    }
    let (body, slot) = match charge {
        Some(Charge { charge, api, _slot }) if reply.status.is_success() => {
            (charge.stream(reply, api).boxed(), _slot)
        }
        Some(Charge {
            mut charge, _slot, ..
        }) => {
            use crate::db::credits::CreditSettlement;
            let settlement = if credit_meter::rejected(reply.status) {
                CreditSettlement::Rejected
            } else {
                CreditSettlement::Unverified
            };
            charge.finish(settlement).await;
            (reply.body, _slot)
        }
        None => (reply.body, None),
    };
    let stream = body.map(move |chunk| {
        let _held = (&held, &slot);
        chunk
    });
    out.body(Body::from_stream(stream))
        .unwrap_or_else(|_| error(StatusCode::BAD_GATEWAY, "bad upstream response"))
}

/// A request ready to send upstream, minus the credential.
struct Target<'a> {
    provider: &'a Provider,
    provider_id: &'a str,
    raw_rest: &'a str,
    query: Option<&'a str>,
    method: Method,
    headers: HeaderMap,
    body: bytes::Bytes,
}

impl KeyProxy {
    /// The upstream client for an account's egress proxy (cached per proxy URL).
    fn egress_client(&self, egress: Option<&str>) -> Option<reqwest::Client> {
        let Some(url) = egress else {
            return Some(self.inner.client.clone());
        };
        let mut cache = self
            .inner
            .egress_clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(c) = cache.get(url) {
            return Some(c.clone());
        }
        let c = reqwest::Client::builder()
            .connect_timeout(self.inner.config.connect_timeout)
            .read_timeout(self.inner.config.read_timeout)
            .redirect(reqwest::redirect::Policy::none())
            .proxy(reqwest::Proxy::all(url).ok()?)
            .build()
            .ok()?;
        if cache.len() >= 256 {
            cache.clear();
        }
        cache.insert(url.to_owned(), c.clone());
        Some(c)
    }
}

/// How long a kept conversation's account gets before it is asked again.
const KEPT_RETRY_PAUSE: Duration = Duration::from_secs(1);

/// Sends `t` through the pool, moving to the next account on a rate limit, a key
/// rejection or a transport error, as long as nothing has reached the client yet.
async fn forward_pooled(
    proxy: &KeyProxy,
    router: &Arc<pool::PoolRouter>,
    pool_id: &om_core::ids::PoolId,
    grant: &Arc<Grant>,
    t: Target<'_>,
    guard: InFlight,
    charge: Option<Charge>,
) -> Response {
    use pool::{AcquireError, Outcome};
    let max_attempts = router_attempts(router);
    let mut excluded: std::collections::HashSet<PoolAccountId> = Default::default();
    let mut last: Option<(credit_meter::UpstreamReply, pool::PoolLease)> = None;
    // A transport error may hit after the model already ran, so such a request is
    // never released as rejected.
    let mut maybe_ran = false;
    // Whether the agent is sending tool results back, for the pool's session affinity.
    let ask = pool::Ask {
        continues_turn: failover::continues_turn(&t.body),
    };
    'accounts: for _ in 0..max_attempts {
        let lease = match router.acquire_for(pool_id, &grant.session_id, ask, &excluded) {
            Ok(l) => l,
            Err(e) => {
                if let Some((reply, lease)) = last {
                    return stream_back(reply, (guard, lease), charge).await;
                }
                if !maybe_ran {
                    // No account was ever reached: nothing ran on a model.
                    settle_rejected(charge).await;
                }
                return match e {
                    AcquireError::Busy => error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "every account of the pool is busy; retry shortly",
                    ),
                    AcquireError::Exhausted { retry_at } => {
                        let mut r = error(
                            StatusCode::TOO_MANY_REQUESTS,
                            "every account of the pool is rate-limited or unavailable",
                        );
                        if let Some(at) = retry_at {
                            let secs = ((at - om_core::now_ms()).max(0) + 999) / 1000;
                            if let Ok(v) = HeaderValue::from_str(&secs.max(1).to_string()) {
                                r.headers_mut().insert(header::RETRY_AFTER, v);
                            }
                        }
                        r
                    }
                };
            }
        };
        excluded.insert(lease.account_id.clone());
        let base = lease.base.as_ref().unwrap_or(&t.provider.base);
        let effective_rest =
            if lease.kind == om_core::subscription_pool::PoolAccountKind::CodexOauth {
                t.raw_rest.strip_prefix("v1/").unwrap_or(t.raw_rest)
            } else {
                t.raw_rest
            };
        let Some(url) = upstream_url(base, effective_rest, t.query) else {
            settle_rejected(charge).await;
            return error(StatusCode::BAD_REQUEST, "path not allowed");
        };
        let Some(client) = proxy.egress_client(lease.secret.egress_proxy_url.as_deref()) else {
            router.report(&lease, Outcome::transport());
            continue;
        };
        let mut active_secret = match router
            .ensure_fresh_oauth_secret(&lease, &client, false)
            .await
        {
            Ok(sec) => sec,
            Err(pool::OAuthRefreshError::Rejected(_)) => {
                router.report(&lease, Outcome::unusable_key());
                continue;
            }
            Err(pool::OAuthRefreshError::Transport) => {
                router.report(&lease, Outcome::transport());
                continue;
            }
        };
        let mut headers = t.headers.clone();
        if !apply_account_headers(
            &mut headers,
            t.provider.config.kind,
            lease.kind,
            &active_secret,
        ) {
            router.report(&lease, Outcome::unusable_key());
            continue;
        }
        // A conversation kept on this account by its affinity is asked once more after
        // a passing failure (an overload, a plain 5xx) before it moves, so its prompt
        // cache is not thrown away for a blip.
        let mut kept_retry = lease.kept && !lease.strict;
        let mut oauth_refreshed_on_401 = false;
        let reply = loop {
            let sent = client
                .request(t.method.clone(), url.clone())
                .headers(headers.clone())
                .body(t.body.clone())
                .send()
                .await;
            let resp = match sent {
                Ok(r) => r,
                Err(e) => {
                    let is_connect = e.is_connect();
                    grant.upstream_errors.fetch_add(1, Ordering::Relaxed);
                    tracing::warn!(
                        session = %grant.session_id,
                        provider = %t.provider_id,
                        account = %lease.account_id,
                        error = %e.without_url(),
                        "pooled upstream request failed"
                    );
                    router.report(&lease, Outcome::transport());
                    if !is_connect {
                        maybe_ran = true;
                    }
                    if lease.strict {
                        if !maybe_ran {
                            settle_rejected(charge).await;
                        } else {
                            drop(charge);
                        }
                        return error(StatusCode::BAD_GATEWAY, "upstream request failed");
                    }
                    continue 'accounts;
                }
            };
            let status = resp.status().as_u16();
            if status == 401
                && !oauth_refreshed_on_401
                && matches!(
                    lease.kind,
                    om_core::subscription_pool::PoolAccountKind::ClaudeOauth
                        | om_core::subscription_pool::PoolAccountKind::CodexOauth
                )
                && active_secret.refresh_token.is_some()
            {
                oauth_refreshed_on_401 = true;
                if let Ok(fresh) = router
                    .ensure_fresh_oauth_secret(&lease, &client, true)
                    .await
                {
                    active_secret = fresh;
                    headers = t.headers.clone();
                    if apply_account_headers(
                        &mut headers,
                        t.provider.config.kind,
                        lease.kind,
                        &active_secret,
                    ) {
                        continue;
                    }
                }
            }
            let mut reply = credit_meter::UpstreamReply::from(resp);
            let html = (200..300).contains(&status)
                && reply
                    .headers
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.to_ascii_lowercase().starts_with("text/html"));
            // Error bodies are small and say why (out of credit, a quota, when it
            // resets); they are read before anything reaches the client, so a failover
            // stays unseen.
            let body = if status >= 400 || html {
                peek_body(&mut reply, failover::ERROR_BODY_LIMIT).await
            } else {
                bytes::Bytes::new()
            };
            let outcome = Outcome::classify(status, &reply.headers, &body);
            if kept_retry
                && matches!(
                    outcome,
                    Outcome::Failed {
                        failure: failover::Failure::Server | failover::Failure::Overloaded,
                        ..
                    }
                )
            {
                kept_retry = false;
                tracing::info!(
                    session = %grant.session_id,
                    account = %lease.account_id,
                    status,
                    "kept conversation's account failed briefly; asking it once more"
                );
                tokio::time::sleep(KEPT_RETRY_PAUSE).await;
                continue;
            }
            // Strict affinity never moves a conversation: the failure goes to the agent.
            let retry = outcome.retry_elsewhere() && !lease.strict;
            if retry {
                tracing::info!(
                    session = %grant.session_id,
                    provider = %t.provider_id,
                    account = %lease.account_id,
                    status,
                    "pooled upstream failed; trying the next account"
                );
            }
            router.report(&lease, outcome);
            if !retry {
                return stream_back(reply, (guard, lease), charge).await;
            }
            break reply;
        };
        grant.upstream_errors.fetch_add(1, Ordering::Relaxed);
        // Keep the latest failure to pass through if no account is left.
        last = Some((reply, lease));
    }
    match last {
        Some((reply, lease)) => stream_back(reply, (guard, lease), charge).await,
        None => {
            if !maybe_ran {
                settle_rejected(charge).await;
            } else {
                // Only non-connect transport failures: a model may have run, so the hold stays unverified.
                drop(charge);
            }
            error(StatusCode::BAD_GATEWAY, "upstream request failed")
        }
    }
}

fn router_attempts(router: &pool::PoolRouter) -> usize {
    router.max_attempts()
}

/// Wraps a sandbox so the agent gets the proxy environment instead of real keys, and a
/// network namespace that can reach the host loopback proxy.
pub struct ProxyEnvSandbox {
    inner: Arc<dyn Sandbox>,
    env: BTreeMap<String, String>,
    live: Option<(KeyProxy, Option<SpaceId>, String)>,
}

impl ProxyEnvSandbox {
    pub fn new(inner: Arc<dyn Sandbox>, grant: &SessionGrant) -> Self {
        Self {
            inner,
            env: grant.env.clone(),
            live: None,
        }
    }

    /// Recomputes active provider env vars on each turn so newly imported subscription pools
    /// take effect immediately on existing sessions.
    pub fn live(
        inner: Arc<dyn Sandbox>,
        proxy: KeyProxy,
        space: Option<SpaceId>,
        grant: &SessionGrant,
    ) -> Self {
        Self {
            inner,
            env: grant.env.clone(),
            live: Some((proxy, space, grant.token.clone())),
        }
    }
}

impl Sandbox for ProxyEnvSandbox {
    fn mode(&self) -> SandboxMode {
        self.inner.mode()
    }

    fn wrap(&self, spec: &SandboxSpec, mut cmd: CommandSpec) -> CoreResult<CommandSpec> {
        let mut spec = spec.clone();
        let env = match &self.live {
            Some((proxy, space, token)) => proxy.env_for_space(space.as_ref(), token),
            None => self.env.clone(),
        };
        if !env.is_empty() {
            spec.network = true;
            // The proxy's values win over anything the harness set for the same variable.
            cmd.env.extend(env);
        }
        self.inner.wrap(&spec, cmd)
    }
}
