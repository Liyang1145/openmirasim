//! Subscription pools (Phase 5A): several upstream accounts behind one provider.
//!
//! A space owner puts API keys, OpenAI/Anthropic-compatible external relays, or imported
//! Claude Code (`cc`) / Codex (`codex`) OAuth subscriptions for one key-proxy provider
//! into an ordered pool. The host key proxy drains the accounts in order: it keeps using
//! the first healthy account until the upstream rate-limits it (`429`/`529`), rejects
//! its credential (`401`/`403`), or reports usage above the pool's drain threshold, then
//! moves on to the next one before any response byte reaches the agent. Exhausted and
//! draining accounts come back on their own once their reset time passes. When every
//! account is out, the pool's optional fallback pool (same space, same provider) takes
//! over.
//!
//! Secrets never appear in response summaries: requests carry them in, summaries never
//! carry them out.

use crate::ids::{PoolAccountId, PoolId, SpaceId};
use crate::proxy::ProviderInfo;
use crate::{CoreError, CoreResult};
use serde::{Deserialize, Serialize};
use std::fmt;
use ts_rs::TS;

/// Accounts one pool may hold.
pub const MAX_ACCOUNTS_PER_POOL: usize = 32;
/// Pools one space may hold.
pub const MAX_POOLS_PER_SPACE: usize = 32;
/// Default soft threshold (percent of the upstream window used) that starts draining.
pub const DEFAULT_DRAIN_THRESHOLD_PCT: u8 = 95;
/// Default time a session stays pinned to its account under `StickyThenDrain`.
pub const DEFAULT_STICKY_TTL_SECS: u32 = 2700;
/// Default concurrent requests per account.
pub const DEFAULT_MAX_CONCURRENCY: u32 = 4;
/// Upper bound for an account's concurrency.
pub const MAX_ACCOUNT_CONCURRENCY: u32 = 256;
/// Longest accepted name / label.
pub const MAX_NAME_LEN: usize = 64;

/// How a pool picks the account for the next request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PoolStrategy {
    /// Always the first healthy account in priority order. Keeps prompt caches warm and
    /// starts the accounts' rolling windows one after another.
    #[default]
    SequentialDrain,
    /// Keeps each session on the account it last used (for `sticky_ttl_secs`), otherwise
    /// like `SequentialDrain`.
    StickyThenDrain,
    /// The healthy account with the lowest reported window usage, then fewest requests
    /// in flight.
    LeastUsedWindow,
}

/// Where a rate-limited account (one with quota left) goes once its rest is over.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RateLimitPlacement {
    /// Back to its own place in the order.
    #[default]
    KeepPlace,
    /// Behind every account that was not rate-limited, so the load rotates instead of
    /// always returning to the first account.
    ToBack,
}

/// Whether a conversation stays on the account that answered it (prompt caches are
/// per account, so moving one re-reads its whole history uncached).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum SessionAffinity {
    /// Within a turn (the agent sending tool results back) it always stays; across
    /// turns it stays while its cache is likely still warm (answered in the last five
    /// minutes).
    #[default]
    Auto,
    /// The whole session stays, for `sticky_ttl_secs` after its last answer, as long as
    /// that account can answer.
    Session,
    /// Only the agent's tool rounds stay; each new user message is routed afresh.
    Turn,
    /// Every request is routed afresh.
    Off,
    /// Never moves, even when its account is rate-limited or out of quota: the error
    /// goes to the agent. New sessions are routed as usual.
    Strict,
}

/// What kind of upstream credential an account holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PoolAccountKind {
    /// A provider API key, sent to the provider's own upstream.
    ApiKey,
    /// An OpenAI- or Anthropic-compatible relay gateway with its own base URL and key.
    ExternalRelay,
    /// A Claude Code (`cc`) OAuth subscription (`Bearer` + `anthropic-beta: oauth-2025-04-20`,
    /// with optional automatic `refresh_token` rotation). Anthropic providers only.
    ClaudeOauth,
    /// A Codex (`codex`) ChatGPT OAuth subscription routed to
    /// `https://chatgpt.com/backend-api/codex` (`Bearer` + `chatgpt-account-id`, with
    /// optional automatic `refresh_token` rotation). OpenAI providers only.
    CodexOauth,
}

/// How an `ExternalRelay` account sends its credential upstream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RelayAuthMode {
    /// Follow the provider's native header (`x-api-key` for Anthropic, `Authorization: Bearer` for OpenAI).
    #[default]
    Default,
    /// Send `Authorization: Bearer <key>` (for Anthropic-compatible relays using `ANTHROPIC_AUTH_TOKEN`).
    Bearer,
    /// Send `x-api-key: <key>`.
    XApiKey,
}

/// Routing state of an account. Times are unix milliseconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "status", rename_all = "snake_case")]
#[ts(export)]
pub enum PoolAccountState {
    /// Takes traffic.
    Ready,
    /// Usage crossed the drain threshold (or an admin switched away from it): no new
    /// requests until `until`, then it is `Ready` again.
    Draining {
        #[ts(type = "number")]
        until: i64,
        reason: String,
    },
    /// The upstream rate-limited it (or its local request cap was reached): no requests
    /// until `until`, then it is `Ready` again.
    Exhausted {
        #[ts(type = "number")]
        until: i64,
        reason: String,
    },
    /// The upstream rejected its key. Stays out until an admin resets it or replaces
    /// the key.
    AuthFailed { message: String },
}

impl PoolAccountState {
    /// When a timed state ends, if it is one.
    pub fn until(&self) -> Option<i64> {
        match self {
            Self::Draining { until, .. } | Self::Exhausted { until, .. } => Some(*until),
            _ => None,
        }
    }
}

/// A pool as stored and shown to admins.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SubscriptionPool {
    pub id: PoolId,
    pub space_id: SpaceId,
    pub name: String,
    /// Key-proxy provider id this pool serves (`anthropic`, `deepseek`, ...).
    pub provider: String,
    pub strategy: PoolStrategy,
    /// Reported window usage (percent) at which an account starts draining.
    pub drain_threshold_pct: u8,
    pub sticky_ttl_secs: u32,
    /// Where a rate-limited account goes once its rest is over.
    #[serde(default)]
    pub rate_limit_placement: RateLimitPlacement,
    /// Whether a conversation stays on the account that answered it.
    #[serde(default)]
    pub session_affinity: SessionAffinity,
    /// Pool (same space and provider) used once every account here is out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fallback_pool_id: Option<PoolId>,
    /// Whether sessions of this space use this pool for `provider`. At most one pool per
    /// space and provider is the default; other pools only serve as fallbacks.
    pub is_default: bool,
    pub enabled: bool,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
}

/// An account as shown to admins. Never carries the key or the egress proxy URL (which
/// may embed credentials).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolAccountSummary {
    pub id: PoolAccountId,
    pub pool_id: PoolId,
    pub label: String,
    /// Lower drains first.
    pub priority: u32,
    pub kind: PoolAccountKind,
    /// Relay base URL (`ExternalRelay` only; never contains credentials).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub upstream_base_url: Option<String>,
    /// Whether requests leave through a dedicated egress proxy.
    pub has_egress_proxy: bool,
    pub max_concurrency: u32,
    /// Local cap on requests per 5-hour window, for upstreams that send no usage headers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub soft_limit_requests_5h: Option<u32>,
    pub enabled: bool,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
}

/// An account plus its live routing state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolAccountStatus {
    pub account: PoolAccountSummary,
    pub state: PoolAccountState,
    /// Whether this is the account the next request would go to.
    pub active: bool,
    /// Last usage of the upstream window the account reported, in percent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub window_used_pct: Option<f32>,
    /// Successful requests in the current local 5-hour window.
    pub requests_in_window: u32,
    pub in_flight: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub last_used_at: Option<i64>,
    /// Whether this OAuth account has a stored refresh token for automatic renewal.
    #[serde(default)]
    pub has_refresh_token: bool,
    /// Access token expiry timestamp (unix milliseconds) for OAuth accounts, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub token_expires_at: Option<i64>,
    /// Non-secret workspace/account UUID associated with a Codex OAuth subscription.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oauth_account_id: Option<String>,
    /// Effective auth header mode for `ExternalRelay` accounts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auth_mode: Option<RelayAuthMode>,
}

/// A pool with its accounts, in priority order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SubscriptionPoolDetail {
    pub pool: SubscriptionPool,
    pub accounts: Vec<PoolAccountStatus>,
    /// When no account can take traffic: the earliest time one comes back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub next_recovery_at: Option<i64>,
}

/// `POST /pools`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CreatePoolRequest {
    pub name: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub strategy: Option<PoolStrategy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub drain_threshold_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sticky_ttl_secs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rate_limit_placement: Option<RateLimitPlacement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_affinity: Option<SessionAffinity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fallback_pool_id: Option<PoolId>,
    /// Make it the space's default pool for `provider`. The first pool for a provider
    /// becomes the default regardless.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub make_default: Option<bool>,
}

/// `PATCH /pools/{id}`: only the fields present change.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdatePoolRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub strategy: Option<PoolStrategy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub drain_threshold_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sticky_ttl_secs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rate_limit_placement: Option<RateLimitPlacement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_affinity: Option<SessionAffinity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fallback_pool_id: Option<PoolId>,
    /// Removes the fallback (wins over `fallback_pool_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub clear_fallback: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub enabled: Option<bool>,
    /// `true` makes this the space's default pool for its provider (the previous
    /// default stops being one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub make_default: Option<bool>,
}

/// `POST /pools/{id}/accounts`.
#[derive(Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AddPoolAccountRequest {
    pub label: String,
    pub kind: PoolAccountKind,
    /// The upstream API key or OAuth access token. Encrypted before it is stored; never returned.
    pub api_key: String,
    /// Defaults to after the last account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub priority: Option<u32>,
    /// Required for `ExternalRelay`, refused for other account kinds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub upstream_base_url: Option<String>,
    /// Optional auth header override for `ExternalRelay` accounts (`default`, `bearer`, `x_api_key`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auth_mode: Option<RelayAuthMode>,
    /// Optional OAuth refresh token for `ClaudeOauth` / `CodexOauth`. Stored encrypted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub refresh_token: Option<String>,
    /// Optional OAuth access token expiry (unix milliseconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub expires_at: Option<i64>,
    /// Optional ChatGPT/Codex workspace account UUID (`chatgpt-account-id` header).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub account_id: Option<String>,
    /// `http://`, `https://` or `socks5h://` proxy for this account's requests. Stored
    /// encrypted (it may hold proxy credentials).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub egress_proxy_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_concurrency: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub soft_limit_requests_5h: Option<u32>,
}

impl fmt::Debug for AddPoolAccountRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AddPoolAccountRequest")
            .field("label", &self.label)
            .field("kind", &self.kind)
            .field("api_key", &"<redacted>")
            .field("priority", &self.priority)
            .field("upstream_base_url", &self.upstream_base_url)
            .field("auth_mode", &self.auth_mode)
            .field("has_refresh_token", &self.refresh_token.is_some())
            .field("expires_at", &self.expires_at)
            .field("account_id", &self.account_id)
            .field("has_egress_proxy", &self.egress_proxy_url.is_some())
            .field("max_concurrency", &self.max_concurrency)
            .field("soft_limit_requests_5h", &self.soft_limit_requests_5h)
            .finish()
    }
}

/// `PATCH /pools/{id}/accounts/{account}`: only the fields present change.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdatePoolAccountRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_concurrency: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub soft_limit_requests_5h: Option<u32>,
    /// Removes the local request cap (wins over `soft_limit_requests_5h`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub clear_soft_limit: Option<bool>,
    /// Replaces the API key or OAuth access token (and clears an `AuthFailed` state).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub api_key: Option<String>,
    /// Replaces the OAuth refresh token; an empty string removes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub refresh_token: Option<String>,
    /// Replaces the OAuth token expiry timestamp (unix milliseconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub expires_at: Option<i64>,
    /// Replaces the ChatGPT/Codex account UUID; an empty string removes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub account_id: Option<String>,
    /// Replaces the auth header mode for `ExternalRelay` accounts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auth_mode: Option<RelayAuthMode>,
    /// Replaces the egress proxy; an empty string removes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub egress_proxy_url: Option<String>,
}

impl fmt::Debug for UpdatePoolAccountRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdatePoolAccountRequest")
            .field("label", &self.label)
            .field("enabled", &self.enabled)
            .field("max_concurrency", &self.max_concurrency)
            .field("soft_limit_requests_5h", &self.soft_limit_requests_5h)
            .field("clear_soft_limit", &self.clear_soft_limit)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("expires_at", &self.expires_at)
            .field("account_id", &self.account_id)
            .field("auth_mode", &self.auth_mode)
            .field(
                "egress_proxy_url",
                &self.egress_proxy_url.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

/// Source format when importing subscriptions via `POST /api/v1/pools/import`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum SubscriptionImportSource {
    /// Detect format automatically from JSON/env/token syntax.
    #[default]
    Auto,
    /// Claude Code (`cc`): `~/.claude/.credentials.json`, `~/.claude/settings.json`, OAuth token, or Anthropic API key.
    Cc,
    /// Codex CLI (`codex`): `~/.codex/auth.json`, `~/.codex/config.toml`, ChatGPT OAuth token, or OpenAI API key.
    Codex,
    /// OpenAI-compatible API endpoint (`base_url` + `api_key`, single or batch).
    OpenaiCompatible,
    /// Anthropic-compatible API endpoint (`base_url` + `api_key` / `auth_token`, single or batch).
    AnthropicCompatible,
}

/// Non-secret summary of a locally detected CLI subscription on the server host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HostSubscriptionCandidate {
    pub source: SubscriptionImportSource,
    pub provider: String,
    pub kind: PoolAccountKind,
    pub label: String,
    pub origin_path: String,
    pub masked_credential: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub upstream_base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auth_mode: Option<RelayAuthMode>,
    pub has_refresh_token: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub plan_hint: Option<String>,
}

/// `GET /api/v1/pools/detect-local`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DetectHostSubscriptionsResponse {
    pub candidates: Vec<HostSubscriptionCandidate>,
}

/// `POST /api/v1/pools/import`: imports one or more subscriptions from host CLI files,
/// pasted JSON/env/batch text, or structured form fields, auto-creating the target pool
/// when `pool_id` is omitted.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ImportSubscriptionsRequest {
    #[serde(default)]
    pub source: SubscriptionImportSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pool_id: Option<PoolId>,
    /// Target key-proxy provider (`anthropic`, `openai`, `deepseek`, `openrouter`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub provider: Option<String>,
    /// Name used if a new pool is automatically created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pool_name: Option<String>,
    /// Optional label override (or prefix for batch imports).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub label: Option<String>,
    /// Import directly from the server host's local `~/.claude` or `~/.codex` files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub from_host_cli: Option<bool>,
    /// Raw pasted JSON (`.credentials.json`, `settings.json`, `auth.json`, JSON array),
    /// `.env` lines, or newline-delimited credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub payload: Option<String>,
    /// Structured single-account API key or OAuth access token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub upstream_base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auth_mode: Option<RelayAuthMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub egress_proxy_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_concurrency: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub soft_limit_requests_5h: Option<u32>,
}

impl fmt::Debug for ImportSubscriptionsRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImportSubscriptionsRequest")
            .field("source", &self.source)
            .field("pool_id", &self.pool_id)
            .field("provider", &self.provider)
            .field("pool_name", &self.pool_name)
            .field("label", &self.label)
            .field("from_host_cli", &self.from_host_cli)
            .field("has_payload", &self.payload.is_some())
            .field("has_api_key", &self.api_key.is_some())
            .field("has_refresh_token", &self.refresh_token.is_some())
            .field("expires_at", &self.expires_at)
            .field("account_id", &self.account_id)
            .field("upstream_base_url", &self.upstream_base_url)
            .field("auth_mode", &self.auth_mode)
            .field("has_egress_proxy", &self.egress_proxy_url.is_some())
            .finish()
    }
}

/// Response from `POST /api/v1/pools/import`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ImportSubscriptionsResponse {
    pub pool: SubscriptionPoolDetail,
    pub created_pool: bool,
    pub imported_count: usize,
    pub imported_account_ids: Vec<PoolAccountId>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// `GET /api/v1/pools`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ListPoolsResponse {
    pub pools: Vec<SubscriptionPoolDetail>,
    pub providers: Vec<ProviderInfo>,
    pub pools_enabled: bool,
    pub allow_private_upstreams: bool,
}

/// `PUT /pools/{id}/order`: every account of the pool, first to drain first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ReorderPoolAccountsRequest {
    pub account_ids: Vec<PoolAccountId>,
}

/// The pool moved traffic from one account to another (or ran out). Sent to
/// subscribers of the pool router so consoles can show it live.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolFailoverEvent {
    pub space_id: SpaceId,
    pub pool_id: PoolId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub from_account_id: Option<PoolAccountId>,
    /// `None` when no account of the pool can take traffic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub to_account_id: Option<PoolAccountId>,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub until: Option<i64>,
    #[ts(type = "number")]
    pub ts: i64,
}

/// Checks a pool / account name: 1..=64 chars, no control characters.
pub fn validate_name(what: &str, name: &str) -> CoreResult<()> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_NAME_LEN
        || name.chars().any(char::is_control)
    {
        return Err(CoreError::InvalidInput(format!(
            "{what} must be 1-{MAX_NAME_LEN} characters without control characters"
        )));
    }
    Ok(())
}

/// Checks a drain threshold (1..=100).
pub fn validate_drain_threshold(pct: u8) -> CoreResult<()> {
    if !(1..=100).contains(&pct) {
        return Err(CoreError::InvalidInput(
            "drain_threshold_pct must be between 1 and 100".into(),
        ));
    }
    Ok(())
}

/// Checks an account's concurrency (1..=256).
pub fn validate_concurrency(n: u32) -> CoreResult<()> {
    if !(1..=MAX_ACCOUNT_CONCURRENCY).contains(&n) {
        return Err(CoreError::InvalidInput(format!(
            "max_concurrency must be between 1 and {MAX_ACCOUNT_CONCURRENCY}"
        )));
    }
    Ok(())
}

/// Checks an upstream key or OAuth token: non-empty, printable ASCII without spaces
/// (so it is always a valid header value).
pub fn validate_api_key(key: &str) -> CoreResult<()> {
    if key.is_empty() || key.len() > 8192 || !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(CoreError::InvalidInput(
            "api_key must be 1-8192 printable ASCII characters without spaces".into(),
        ));
    }
    Ok(())
}

/// Checks an optional OAuth refresh token: non-empty, printable ASCII without spaces.
pub fn validate_refresh_token(token: &str) -> CoreResult<()> {
    if token.is_empty() || token.len() > 8192 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(CoreError::InvalidInput(
            "refresh_token must be 1-8192 printable ASCII characters without spaces".into(),
        ));
    }
    Ok(())
}

/// Checks an optional ChatGPT/Codex workspace account identifier (header-safe ASCII).
pub fn validate_account_id(id: &str) -> CoreResult<()> {
    if id.is_empty() || id.len() > 128 || !id.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(CoreError::InvalidInput(
            "account_id must be 1-128 printable ASCII characters without spaces".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_wire_format() {
        let s = PoolAccountState::Exhausted {
            until: 5,
            reason: "upstream_429".into(),
        };
        assert_eq!(
            serde_json::to_value(&s).unwrap(),
            serde_json::json!({"status": "exhausted", "until": 5, "reason": "upstream_429"})
        );
        assert_eq!(s.until(), Some(5));
        assert_eq!(
            serde_json::to_value(PoolStrategy::default()).unwrap(),
            "sequential_drain"
        );
        assert_eq!(
            serde_json::to_value(PoolAccountKind::ClaudeOauth).unwrap(),
            "claude_oauth"
        );
        assert_eq!(
            serde_json::to_value(PoolAccountKind::CodexOauth).unwrap(),
            "codex_oauth"
        );
        assert_eq!(
            serde_json::to_value(RelayAuthMode::Bearer).unwrap(),
            "bearer"
        );
    }

    #[test]
    fn requests_never_print_secrets() {
        let add = AddPoolAccountRequest {
            label: "a".into(),
            kind: PoolAccountKind::ApiKey,
            api_key: "sk-secret".into(),
            priority: None,
            upstream_base_url: None,
            auth_mode: None,
            refresh_token: Some("rt-secret".into()),
            expires_at: None,
            account_id: Some("acct_1".into()),
            egress_proxy_url: Some("http://u:pw@proxy:3128".into()),
            max_concurrency: None,
            soft_limit_requests_5h: None,
        };
        let dbg = format!("{add:?}");
        assert!(
            !dbg.contains("sk-secret") && !dbg.contains("rt-secret") && !dbg.contains("pw@"),
            "{dbg}"
        );
        let upd = UpdatePoolAccountRequest {
            api_key: Some("sk-secret".into()),
            refresh_token: Some("rt-secret".into()),
            ..Default::default()
        };
        let udbg = format!("{upd:?}");
        assert!(!udbg.contains("sk-secret") && !udbg.contains("rt-secret"));
        let imp = ImportSubscriptionsRequest {
            payload: Some("sk-super-secret".into()),
            api_key: Some("sk-secret".into()),
            refresh_token: Some("rt-secret".into()),
            ..Default::default()
        };
        let idbg = format!("{imp:?}");
        assert!(
            !idbg.contains("sk-super-secret")
                && !idbg.contains("sk-secret")
                && !idbg.contains("rt-secret")
        );
    }

    #[test]
    fn optional_request_fields() {
        let req: CreatePoolRequest =
            serde_json::from_str(r#"{"name":"team","provider":"anthropic"}"#).unwrap();
        assert_eq!(req.strategy, None);
        let req: UpdatePoolRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(req, UpdatePoolRequest::default());
    }

    #[test]
    fn validators() {
        assert!(validate_name("name", "Team pool").is_ok());
        assert!(validate_name("name", " ").is_err());
        assert!(validate_name("name", "a\nb").is_err());
        assert!(validate_drain_threshold(0).is_err());
        assert!(validate_drain_threshold(100).is_ok());
        assert!(validate_concurrency(0).is_err());
        assert!(validate_api_key("sk-ok_123").is_ok());
        assert!(validate_api_key("sk bad").is_err());
        assert!(validate_api_key("").is_err());
    }
}
