//! Subscription pools end to end: database, router and proxy failover.

use super::crypto::CredentialCipher;
use super::pool::{AcquireError, PoolRouter, PoolRouterConfig};
use super::*;
use crate::db::{Authorize, Db};
use om_core::auth::{MemberRecord, Role};
use om_core::ids::{MemberId, PoolId};
use om_core::subscription_pool::{
    AddPoolAccountRequest, CreatePoolRequest, PoolAccountKind, PoolAccountState, PoolStrategy,
    ReorderPoolAccountsRequest, SubscriptionPoolDetail, UpdatePoolAccountRequest,
    UpdatePoolRequest,
};
use std::collections::HashSet;
use std::sync::Mutex as StdMutex;

const KEY_HEX: &str = "8f1e2d3c4b5a69788796a5b4c3d2e1f00112233445566778899aabbccddeeff0";

/// `key -> (status, headers)`.
type Answers = HashMap<String, (u16, Vec<(String, String)>)>;

/// Per-key canned answers: `key -> (status, headers)`; unknown keys get 200.
#[derive(Clone, Default)]
struct Upstream {
    answers: Arc<StdMutex<Answers>>,
    /// Keys in the order they were used.
    seen: Arc<StdMutex<Vec<String>>>,
    paths: Arc<StdMutex<Vec<String>>>,
    /// Per-key error bodies (otherwise "answered by <key>").
    bodies: Arc<StdMutex<HashMap<String, String>>>,
    /// Per-key statuses answered once, before the canned answer.
    once: Arc<StdMutex<HashMap<String, u16>>>,
}

impl Upstream {
    fn answer(&self, key: &str, status: u16, headers: &[(&str, &str)]) {
        self.answers.lock().unwrap().insert(
            key.into(),
            (
                status,
                headers
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            ),
        );
    }

    fn answer_with(&self, key: &str, status: u16, headers: &[(&str, &str)], body: &str) {
        self.answer(key, status, headers);
        self.bodies.lock().unwrap().insert(key.into(), body.into());
    }

    fn fail_once(&self, key: &str, status: u16) {
        self.once.lock().unwrap().insert(key.into(), status);
    }

    fn take_seen(&self) -> Vec<String> {
        std::mem::take(&mut *self.seen.lock().unwrap())
    }
}

async fn upstream() -> (String, Upstream) {
    let up = Upstream::default();
    let state = up.clone();
    let app = Router::new().fallback(any(move |req: Request| {
        let state = state.clone();
        async move {
            let key = req
                .headers()
                .get("x-api-key")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
            state.seen.lock().unwrap().push(key.clone());
            state.paths.lock().unwrap().push(req.uri().to_string());
            let (status, headers) = match state.once.lock().unwrap().remove(&key) {
                Some(status) => (status, Vec::new()),
                None => state
                    .answers
                    .lock()
                    .unwrap()
                    .get(&key)
                    .cloned()
                    .unwrap_or((200, Vec::new())),
            };
            let mut resp = Response::builder().status(status);
            for (k, v) in headers {
                resp = resp.header(k, v);
            }
            let body = state
                .bodies
                .lock()
                .unwrap()
                .get(&key)
                .cloned()
                .filter(|_| status != 200)
                .unwrap_or_else(|| format!("answered by {key}"));
            resp.body(Body::from(body)).unwrap()
        }
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), up)
}

struct Fx {
    _dir: tempfile::TempDir,
    db: Db,
    space: SpaceId,
    owner: MemberRecord,
    router: Arc<PoolRouter>,
    proxy: KeyProxy,
    up: Upstream,
    up_url: String,
    http: reqwest::Client,
    _task: JoinHandle<()>,
}

fn owner_auth(m: &MemberRecord) -> Authorize {
    Authorize::new(m.id.clone(), |_, _| Ok(()))
}

async fn setup() -> Fx {
    setup_with(PoolRouterConfig::default()).await
}

async fn setup_with(config: PoolRouterConfig) -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("om.db")).unwrap();
    let space = db.ensure_space("team").await.unwrap();
    let (owner, _) = db
        .bootstrap_owner(&space, "owner", "h-owner".into(), "t")
        .await
        .unwrap()
        .unwrap();
    let (up_url, up) = upstream().await;
    let cipher = CredentialCipher::from_hex(KEY_HEX).unwrap();
    let router = PoolRouter::load(db.clone(), cipher, config, ["anthropic".to_string()])
        .await
        .unwrap();
    let (proxy, task) = KeyProxy::start_with_pools(
        ProxyConfig {
            providers: vec![ProviderConfig::pooled(
                "anthropic",
                ProviderKind::Anthropic,
                &up_url,
            )],
            use_system_proxy: false,
            ..ProxyConfig::default()
        },
        "127.0.0.1:0".parse().unwrap(),
        Some(router.clone()),
    )
    .await
    .unwrap();
    Fx {
        _dir: dir,
        db,
        space,
        owner,
        router,
        proxy,
        up,
        up_url,
        http: reqwest::Client::builder().no_proxy().build().unwrap(),
        _task: task,
    }
}

fn add_req(label: &str, key: &str) -> AddPoolAccountRequest {
    AddPoolAccountRequest {
        label: label.into(),
        kind: PoolAccountKind::ApiKey,
        api_key: key.into(),
        priority: None,
        upstream_base_url: None,
        auth_mode: None,
        refresh_token: None,
        expires_at: None,
        account_id: None,
        egress_proxy_url: None,
        max_concurrency: None,
        soft_limit_requests_5h: None,
    }
}

fn pool_req(name: &str) -> CreatePoolRequest {
    CreatePoolRequest {
        name: name.into(),
        provider: "anthropic".into(),
        strategy: None,
        drain_threshold_pct: None,
        sticky_ttl_secs: None,
        rate_limit_placement: None,
        session_affinity: None,
        fallback_pool_id: None,
        make_default: None,
    }
}

impl Fx {
    fn auth(&self) -> Authorize {
        owner_auth(&self.owner)
    }

    /// A pool named `name` with one account per key, in order.
    async fn pool(&self, name: &str, keys: &[&str]) -> PoolId {
        let d = self
            .router
            .create_pool(&self.space, pool_req(name), self.auth())
            .await
            .unwrap();
        for k in keys {
            self.router
                .add_account(&d.pool.id, add_req(k, k), self.auth())
                .await
                .unwrap();
        }
        d.pool.id
    }

    fn detail(&self, id: &PoolId) -> SubscriptionPoolDetail {
        self.router.detail(&self.space, id).unwrap()
    }

    fn state_of(&self, id: &PoolId, label: &str) -> PoolAccountState {
        self.detail(id)
            .accounts
            .into_iter()
            .find(|a| a.account.label == label)
            .unwrap()
            .state
    }

    fn account_id(&self, id: &PoolId, label: &str) -> PoolAccountId {
        self.detail(id)
            .accounts
            .into_iter()
            .find(|a| a.account.label == label)
            .unwrap()
            .account
            .id
    }

    /// One request as a session of this space; returns (status, body).
    async fn call(&self, session: &SessionId) -> (u16, String, HeaderMap) {
        let grant = self.proxy.grant_in_space(session, &self.space).unwrap();
        self.call_with(&grant).await
    }

    async fn call_with(&self, grant: &SessionGrant) -> (u16, String, HeaderMap) {
        self.send(grant, "{}").await
    }

    /// A request that sends the agent's tool result back (the same turn goes on).
    async fn tool_round(&self, session: &SessionId) -> u16 {
        let grant = self.proxy.grant_in_space(session, &self.space).unwrap();
        self.send(
            &grant,
            r#"{"messages":[{"role":"user","content":[{"type":"tool_result","tool_use_id":"t"}]}]}"#,
        )
        .await
        .0
    }

    async fn send(&self, grant: &SessionGrant, body: &'static str) -> (u16, String, HeaderMap) {
        let resp = self
            .http
            .post(format!(
                "http://{}/p/anthropic/v1/messages",
                self.proxy.addr()
            ))
            .header("x-api-key", &grant.token)
            .body(body)
            .send()
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        (status, resp.text().await.unwrap(), headers)
    }
}

#[tokio::test]
async fn rate_limited_account_fails_over_and_comes_back() {
    let fx = setup().await;
    let pool = fx.pool("team", &["key-a", "key-b"]).await;
    let mut events = fx.router.subscribe();
    let s = SessionId::new();

    let (status, body, _) = fx.call(&s).await;
    assert_eq!((status, body.as_str()), (200, "answered by key-a"));
    assert_eq!(fx.up.take_seen(), ["key-a"]);

    fx.up.answer("key-a", 429, &[("retry-after", "1")]);
    let (status, body, _) = fx.call(&s).await;
    // Same request replayed on B before anything reached the agent.
    assert_eq!((status, body.as_str()), (200, "answered by key-b"));
    assert_eq!(fx.up.take_seen(), ["key-a", "key-b"]);
    assert!(matches!(
        fx.state_of(&pool, "key-a"),
        PoolAccountState::Exhausted { .. }
    ));
    let ev = events.recv().await.unwrap();
    assert_eq!(ev.reason, "rate_limited");
    assert_eq!(ev.to_account_id, Some(fx.account_id(&pool, "key-b")));

    // A stays out while cooling down.
    fx.call(&s).await;
    assert_eq!(fx.up.take_seen(), ["key-b"]);
    let d = fx.detail(&pool);
    assert!(d.accounts[1].active && !d.accounts[0].active);

    // ... and is used again once its reset time passes.
    fx.up.answer("key-a", 200, &[]);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    fx.call(&s).await;
    assert_eq!(fx.up.take_seen(), ["key-a"]);
    assert_eq!(fx.state_of(&pool, "key-a"), PoolAccountState::Ready);
}

#[tokio::test]
async fn usage_over_threshold_drains_after_answering() {
    let fx = setup().await;
    let pool = fx.pool("team", &["key-a", "key-b"]).await;
    let s = SessionId::new();
    fx.up.answer(
        "key-a",
        200,
        &[
            ("anthropic-ratelimit-tokens-limit", "1000"),
            ("anthropic-ratelimit-tokens-remaining", "30"),
        ],
    );
    let (status, body, _) = fx.call(&s).await;
    assert_eq!((status, body.as_str()), (200, "answered by key-a"));
    match fx.state_of(&pool, "key-a") {
        PoolAccountState::Draining { until, .. } => assert!(until > om_core::now_ms()),
        other => panic!("{other:?}"),
    }
    fx.call(&s).await;
    assert_eq!(fx.up.take_seen(), ["key-a", "key-b"]);
    let d = fx.detail(&pool);
    assert_eq!(d.accounts[0].window_used_pct, Some(97.0));
}

#[tokio::test]
async fn rejected_key_fails_over_until_reset_or_replaced() {
    let fx = setup().await;
    let pool = fx.pool("team", &["key-a", "key-b"]).await;
    let s = SessionId::new();
    fx.up.answer("key-a", 401, &[]);
    let (status, _, _) = fx.call(&s).await;
    assert_eq!(status, 200);
    assert!(matches!(
        fx.state_of(&pool, "key-a"),
        PoolAccountState::AuthFailed { .. }
    ));
    fx.up.take_seen();

    // Replacing the key clears the state and uses the new key.
    let a = fx.account_id(&pool, "key-a");
    fx.router
        .update_account(
            &a,
            UpdatePoolAccountRequest {
                api_key: Some("key-a2".into()),
                ..Default::default()
            },
            fx.auth(),
        )
        .await
        .unwrap();
    assert_eq!(fx.state_of(&pool, "key-a"), PoolAccountState::Ready);
    fx.call(&s).await;
    assert_eq!(fx.up.take_seen(), ["key-a2"]);

    // An admin reset also brings an account back.
    fx.up.answer("key-a2", 403, &[]);
    fx.call(&s).await;
    fx.up.answer("key-a2", 200, &[]);
    fx.router.reset_account(&pool, &a, fx.auth()).await.unwrap();
    fx.up.take_seen();
    fx.call(&s).await;
    assert_eq!(fx.up.take_seen(), ["key-a2"]);
}

#[tokio::test]
async fn all_accounts_out_passes_the_last_answer_then_answers_429() {
    let fx = setup().await;
    let pool = fx.pool("team", &["key-a", "key-b"]).await;
    let s = SessionId::new();
    fx.up.answer("key-a", 429, &[("retry-after", "30")]);
    fx.up.answer("key-b", 529, &[("retry-after", "60")]);
    let (status, body, _) = fx.call(&s).await;
    assert_eq!((status, body.as_str()), (529, "answered by key-b"));
    let (status, body, headers) = fx.call(&s).await;
    assert_eq!(status, 429);
    assert!(body.contains("om_proxy_error"), "{body}");
    let retry: i64 = headers["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((25..=31).contains(&retry), "{retry}");
    assert!(fx.detail(&pool).next_recovery_at.is_some());
    assert_eq!(fx.up.take_seen(), ["key-a", "key-b"]);
}

#[tokio::test]
async fn fallback_pool_takes_over_when_primary_is_out() {
    let fx = setup().await;
    let backup = fx.pool("backup", &["key-c"]).await;
    let primary = fx.pool("primary", &["key-a"]).await;
    // `backup` was first, so it is the default; make `primary` the default with a fallback.
    fx.router
        .update_pool(
            &primary,
            UpdatePoolRequest {
                fallback_pool_id: Some(backup.clone()),
                make_default: Some(true),
                ..Default::default()
            },
            fx.auth(),
        )
        .await
        .unwrap();
    assert!(!fx.detail(&backup).pool.is_default);
    let s = SessionId::new();
    fx.up.answer("key-a", 429, &[]);
    let (status, body, _) = fx.call(&s).await;
    assert_eq!((status, body.as_str()), (200, "answered by key-c"));

    // Cycles and cross-provider / self fallbacks are refused.
    let err = fx
        .router
        .update_pool(
            &backup,
            UpdatePoolRequest {
                fallback_pool_id: Some(primary.clone()),
                ..Default::default()
            },
            fx.auth(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::InvalidInput(_)), "{err:?}");
}

#[tokio::test]
async fn relay_accounts_use_their_own_base_url() {
    let fx = setup_with(PoolRouterConfig {
        allow_loopback_targets: true,
        ..PoolRouterConfig::default()
    })
    .await;
    let (relay_url, relay) = upstream().await;
    let d = fx
        .router
        .create_pool(&fx.space, pool_req("relay"), fx.auth())
        .await
        .unwrap();
    let mut req = add_req("relay", "relay-key");
    req.kind = PoolAccountKind::ExternalRelay;
    req.upstream_base_url = Some(format!("{relay_url}/gw/"));
    fx.router
        .add_account(&d.pool.id, req, fx.auth())
        .await
        .unwrap();
    fx.call(&SessionId::new()).await;
    assert_eq!(relay.take_seen(), ["relay-key"]);
    assert_eq!(*relay.paths.lock().unwrap(), ["/gw/v1/messages"]);
    assert!(fx.up.take_seen().is_empty());
    assert_eq!(
        fx.detail(&d.pool.id).accounts[0].account.upstream_base_url,
        Some(format!("{relay_url}/gw"))
    );

    // Relay URLs with credentials, api_key accounts with URLs and bad egress proxies
    // are refused.
    let mut bad = add_req("x", "k");
    bad.kind = PoolAccountKind::ExternalRelay;
    bad.upstream_base_url = Some("http://user:pw@relay.test".into());
    assert!(
        fx.router
            .add_account(&d.pool.id, bad, fx.auth())
            .await
            .is_err()
    );
    let mut bad = add_req("x", "k");
    bad.upstream_base_url = Some("http://relay.test".into());
    assert!(
        fx.router
            .add_account(&d.pool.id, bad, fx.auth())
            .await
            .is_err()
    );
    let mut bad = add_req("x", "k");
    bad.egress_proxy_url = Some("ftp://proxy.test".into());
    assert!(
        fx.router
            .add_account(&d.pool.id, bad, fx.auth())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn sessions_without_a_pool_get_503_for_pool_only_providers() {
    let fx = setup().await;
    // No pool in this space yet.
    let (status, _, _) = fx.call(&SessionId::new()).await;
    assert_eq!(status, 503);
    fx.pool("team", &["key-a"]).await;
    // A grant without a space never uses pools.
    let grant = fx.proxy.grant(&SessionId::new()).unwrap();
    let (status, _, _) = fx.call_with(&grant).await;
    assert_eq!(status, 503);
    // Another space does not see this space's pool.
    let other = fx.db.ensure_space("other").await.unwrap();
    let grant = fx.proxy.grant_in_space(&SessionId::new(), &other).unwrap();
    let (status, _, _) = fx.call_with(&grant).await;
    assert_eq!(status, 503);
    assert!(fx.up.take_seen().is_empty());
}

#[tokio::test]
async fn sticky_sessions_keep_their_account_and_busy_accounts_are_skipped() {
    let fx = setup().await;
    let pool = fx.pool("team", &["key-a", "key-b"]).await;
    fx.router
        .update_pool(
            &pool,
            UpdatePoolRequest {
                strategy: Some(PoolStrategy::StickyThenDrain),
                ..Default::default()
            },
            fx.auth(),
        )
        .await
        .unwrap();
    for label in ["key-a", "key-b"] {
        let id = fx.account_id(&pool, label);
        fx.router
            .update_account(
                &id,
                UpdatePoolAccountRequest {
                    max_concurrency: Some(1),
                    ..Default::default()
                },
                fx.auth(),
            )
            .await
            .unwrap();
    }
    let none = HashSet::new();
    let (s1, s2) = (SessionId::new(), SessionId::new());
    let l1 = fx.router.acquire(&pool, &s1, &none).unwrap();
    assert_eq!(l1.account_id, fx.account_id(&pool, "key-a"));
    // A is busy: s2 goes to B and sticks there.
    let l2 = fx.router.acquire(&pool, &s2, &none).unwrap();
    assert_eq!(l2.account_id, fx.account_id(&pool, "key-b"));
    // Both busy.
    assert_eq!(
        fx.router
            .acquire(&pool, &SessionId::new(), &none)
            .unwrap_err(),
        AcquireError::Busy
    );
    drop((l1, l2));
    let l2 = fx.router.acquire(&pool, &s2, &none).unwrap();
    assert_eq!(l2.account_id, fx.account_id(&pool, "key-b"));
    assert_eq!(fx.detail(&pool).accounts[1].in_flight, 1);
    drop(l2);
    assert_eq!(fx.detail(&pool).accounts[1].in_flight, 0);
}

#[tokio::test]
async fn local_request_cap_exhausts_until_window_end() {
    let fx = setup().await;
    let pool = fx.pool("team", &["key-a", "key-b"]).await;
    let a = fx.account_id(&pool, "key-a");
    fx.router
        .update_account(
            &a,
            UpdatePoolAccountRequest {
                soft_limit_requests_5h: Some(2),
                ..Default::default()
            },
            fx.auth(),
        )
        .await
        .unwrap();
    let s = SessionId::new();
    for _ in 0..3 {
        fx.call(&s).await;
    }
    assert_eq!(fx.up.take_seen(), ["key-a", "key-a", "key-b"]);
    match fx.state_of(&pool, "key-a") {
        PoolAccountState::Exhausted { until, .. } => {
            assert!(until > om_core::now_ms() + pool::WINDOW_MS - 60_000)
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn state_and_secrets_survive_a_restart_encrypted() {
    let fx = setup().await;
    let pool = fx.pool("team", &[]).await;
    // Labels must not be the key, or the plaintext check below is meaningless.
    for (label, key) in [("first", "sk-very-secret-a"), ("second", "key-b")] {
        fx.router
            .add_account(&pool, add_req(label, key), fx.auth())
            .await
            .unwrap();
    }
    fx.up
        .answer("sk-very-secret-a", 429, &[("retry-after", "600")]);
    fx.call(&SessionId::new()).await;
    // Let the background state save land.
    tokio::time::sleep(Duration::from_millis(200)).await;

    // The key is only stored encrypted.
    let raw = std::fs::read(fx.db.path()).unwrap();
    let wal = std::fs::read(fx.db.path().with_extension("db-wal")).unwrap_or_default();
    for bytes in [&raw, &wal] {
        assert!(
            !bytes
                .windows(b"sk-very-secret-a".len())
                .any(|w| w == b"sk-very-secret-a")
        );
    }

    let cipher = CredentialCipher::from_hex(KEY_HEX).unwrap();
    let again = PoolRouter::load(
        fx.db.clone(),
        cipher,
        PoolRouterConfig::default(),
        ["anthropic".to_string()],
    )
    .await
    .unwrap();
    let d = again.detail(&fx.space, &pool).unwrap();
    assert!(matches!(
        d.accounts[0].state,
        PoolAccountState::Exhausted { .. }
    ));
    assert!(d.accounts[1].active);

    // With the wrong key nothing decrypts: accounts load as AuthFailed, startup works.
    let wrong = CredentialCipher::from_hex(&KEY_HEX.replace("8f", "9f")).unwrap();
    let broken = PoolRouter::load(
        fx.db.clone(),
        wrong,
        PoolRouterConfig::default(),
        ["anthropic".to_string()],
    )
    .await
    .unwrap();
    let d = broken.detail(&fx.space, &pool).unwrap();
    assert!(
        d.accounts
            .iter()
            .all(|a| matches!(a.state, PoolAccountState::AuthFailed { .. }))
    );
    assert_eq!(
        broken
            .acquire(&pool, &SessionId::new(), &HashSet::new())
            .unwrap_err(),
        AcquireError::Exhausted { retry_at: None }
    );
}

#[tokio::test]
async fn only_owners_of_the_space_manage_pools() {
    let fx = setup().await;
    let pool = fx.pool("team", &["key-a"]).await;
    let admin = fx
        .db
        .create_member(&fx.space, "admin", Role::Admin, None)
        .await
        .unwrap();
    let as_admin = || Authorize::new(admin.id.clone(), |_, _| Ok(()));
    let err = fx
        .router
        .create_pool(&fx.space, pool_req("x"), as_admin())
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Forbidden(_)), "{err:?}");
    let err = fx
        .router
        .add_account(&pool, add_req("x", "k"), as_admin())
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Forbidden(_)), "{err:?}");
    let a = fx.account_id(&pool, "key-a");
    assert!(
        fx.router
            .reset_account(&pool, &a, as_admin())
            .await
            .is_err()
    );

    // An owner of another space sees nothing here.
    let other = fx.db.ensure_space("other").await.unwrap();
    let (stranger, _) = fx
        .db
        .bootstrap_owner(&other, "o", "h-other".into(), "t")
        .await
        .unwrap()
        .unwrap();
    let err = fx
        .router
        .delete_pool(&pool, owner_auth(&stranger))
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::NotFound(_)), "{err:?}");
    assert!(fx.router.detail(&other, &pool).is_err());
    // ... and cannot point its pools at this one.
    let mut req = pool_req("theirs");
    req.fallback_pool_id = Some(pool.clone());
    let err = fx
        .router
        .create_pool(&other, req, owner_auth(&stranger))
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::NotFound(_)), "{err:?}");

    // A disabled owner can no longer act.
    let unknown = Authorize::new(MemberId::new(), |_, _| Ok(()));
    assert!(fx.router.delete_pool(&pool, unknown).await.is_err());

    // Unknown providers are refused.
    let mut req = pool_req("y");
    req.provider = "nope".into();
    assert!(
        fx.router
            .create_pool(&fx.space, req, fx.auth())
            .await
            .is_err()
    );

    // Every change is audited in the space.
    let audit = fx.db.list_audit(&fx.space, None, 50).await.unwrap();
    for action in ["pool.created", "pool.account_added"] {
        assert!(audit.iter().any(|e| e.action == action), "{action}");
    }
    assert!(
        fx.db
            .list_audit(&other, None, 50)
            .await
            .unwrap()
            .iter()
            .all(|e| !e.action.starts_with("pool.") || e.target.as_deref() != Some(pool.as_str()))
    );
}

#[tokio::test]
async fn reorder_switch_and_delete() {
    let fx = setup().await;
    let pool = fx.pool("team", &["key-a", "key-b", "key-c"]).await;
    let (a, b, c) = (
        fx.account_id(&pool, "key-a"),
        fx.account_id(&pool, "key-b"),
        fx.account_id(&pool, "key-c"),
    );
    // Must list every account exactly once.
    for ids in [
        vec![a.clone(), b.clone()],
        vec![a.clone(), a.clone(), b.clone()],
    ] {
        assert!(
            fx.router
                .reorder(
                    &pool,
                    ReorderPoolAccountsRequest { account_ids: ids },
                    fx.auth()
                )
                .await
                .is_err()
        );
    }
    fx.router
        .reorder(
            &pool,
            ReorderPoolAccountsRequest {
                account_ids: vec![c.clone(), a.clone(), b.clone()],
            },
            fx.auth(),
        )
        .await
        .unwrap();
    let s = SessionId::new();
    fx.call(&s).await;
    assert_eq!(fx.up.take_seen(), ["key-c"]);

    fx.router.switch_away(&pool, &c, fx.auth()).await.unwrap();
    fx.call(&s).await;
    assert_eq!(fx.up.take_seen(), ["key-a"]);
    assert!(matches!(
        fx.state_of(&pool, "key-c"),
        PoolAccountState::Draining { .. }
    ));

    fx.router.delete_account(&a, fx.auth()).await.unwrap();
    fx.call(&s).await;
    assert_eq!(fx.up.take_seen(), ["key-b"]);

    // Deleting the default pool makes the next one the default.
    let second = fx.pool("second", &["key-d"]).await;
    assert!(!fx.detail(&second).pool.is_default);
    fx.router.delete_pool(&pool, fx.auth()).await.unwrap();
    assert!(fx.detail(&second).pool.is_default);
    fx.call(&s).await;
    assert_eq!(fx.up.take_seen(), ["key-d"]);
    assert_eq!(fx.router.list(&fx.space).len(), 1);
    let _ = &fx.up_url;
}

#[tokio::test]
async fn disabled_accounts_and_pools_take_no_traffic() {
    let fx = setup().await;
    let pool = fx.pool("team", &["key-a", "key-b"]).await;
    let a = fx.account_id(&pool, "key-a");
    fx.router
        .update_account(
            &a,
            UpdatePoolAccountRequest {
                enabled: Some(false),
                ..Default::default()
            },
            fx.auth(),
        )
        .await
        .unwrap();
    let s = SessionId::new();
    fx.call(&s).await;
    assert_eq!(fx.up.take_seen(), ["key-b"]);
    fx.router
        .update_pool(
            &pool,
            UpdatePoolRequest {
                enabled: Some(false),
                ..Default::default()
            },
            fx.auth(),
        )
        .await
        .unwrap();
    let (status, _, _) = fx.call(&s).await;
    assert_eq!(status, 503);
}

/// A metered request served through a pool reserves once, replays on the next account
/// with the same reservation, and settles from the final answer only.
#[tokio::test]
async fn metered_requests_reserve_once_across_pool_failover() {
    use om_core::credits::{AddCreditBatch, CreditCallState};
    use om_core::ids::TurnId;

    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("om.db")).unwrap();
    let space = db.ensure_space("team").await.unwrap();
    let (owner, token) = db
        .bootstrap_owner(&space, "owner", "h-owner".into(), "t")
        .await
        .unwrap()
        .unwrap();
    let principal = om_core::auth::Principal {
        member_id: owner.id.clone(),
        space_id: space.clone(),
        display_name: owner.display_name.clone(),
        role: Role::Owner,
        token_id: token.id.clone(),
    };
    db.add_credit_batch(
        principal.clone(),
        AddCreditBatch {
            reference: "seed".into(),
            units: 1_000,
            expires_at: None,
        },
    )
    .await
    .unwrap();
    let (up_url, up) = upstream().await;
    let cipher = CredentialCipher::from_hex(KEY_HEX).unwrap();
    let router = PoolRouter::load(
        db.clone(),
        cipher,
        PoolRouterConfig::default(),
        ["anthropic".to_string()],
    )
    .await
    .unwrap();
    let rates: CreditRates = serde_json::from_value(serde_json::json!({
        "anthropic": {"m": {"input_per_token": 1, "output_per_token": 1, "reserve": 10}}
    }))
    .unwrap();
    let (proxy, _task) = KeyProxy::start_full(
        ProxyConfig {
            providers: vec![ProviderConfig::pooled(
                "anthropic",
                ProviderKind::Anthropic,
                &up_url,
            )],
            use_system_proxy: false,
            ..ProxyConfig::default()
        },
        "127.0.0.1:0".parse().unwrap(),
        Some(router.clone()),
        Some((db.clone(), rates)),
    )
    .await
    .unwrap();
    let d = router
        .create_pool(&space, pool_req("team"), owner_auth(&owner))
        .await
        .unwrap();
    for k in ["key-a", "key-b"] {
        router
            .add_account(&d.pool.id, add_req(k, k), owner_auth(&owner))
            .await
            .unwrap();
    }
    let config = om_core::session::SessionConfig {
        harness_id: "mock".into(),
        cwd: ".".into(),
        workspace_id: None,
        model: None,
        sandbox: Default::default(),
        title: None,
    };
    let (session, _) = db
        .create_session(space.clone(), config, Some(owner.id.clone()))
        .await
        .unwrap();
    let grant = proxy.grant_in_space(&session.id, &space).unwrap();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let call = || async {
        http.post(format!("http://{}/p/anthropic/v1/messages", proxy.addr()))
            .header("x-api-key", &grant.token)
            .header("content-type", "application/json")
            .body(r#"{"model":"m","max_tokens":8}"#)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    };

    // No member turn: the shared line refuses before any upstream call.
    assert_eq!(call().await, 403);
    assert!(up.take_seen().is_empty());

    proxy
        .credit_turn(&grant)
        .unwrap()
        .begin(Some(&owner.id), &TurnId::new());
    up.answer("key-a", 429, &[("retry-after", "30")]);
    assert_eq!(call().await, 200);
    assert_eq!(up.take_seen(), ["key-a", "key-b"]);
    // Let the streamed body's settlement land.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let calls = db.list_credit_calls(principal.clone(), 10).await.unwrap();
    assert_eq!(calls.len(), 1, "one reservation for one request");
    // The canned upstream body carries no usage, so the hold stays unverified.
    assert_eq!(calls[0].state, CreditCallState::Unverified);
    assert_eq!(calls[0].reserved, 10);

    // Every account out: the last 429 passes through and the hold is released.
    up.answer("key-b", 429, &[("retry-after", "30")]);
    assert_eq!(call().await, 429);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let calls = db.list_credit_calls(principal, 10).await.unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].state, CreditCallState::Rejected);
}

fn rest_reason(state: &PoolAccountState) -> Option<(String, i64)> {
    match state {
        PoolAccountState::Exhausted { until, reason } => Some((reason.clone(), *until)),
        _ => None,
    }
}

#[tokio::test]
async fn failures_are_told_apart_and_rest_for_their_own_length() {
    let fx = setup_with(PoolRouterConfig {
        max_attempts: 6,
        ..PoolRouterConfig::default()
    })
    .await;
    let pool = fx
        .pool("team", &["key-a", "key-b", "key-c", "key-d", "key-e"])
        .await;
    let s = SessionId::new();
    let now = om_core::now_ms();
    // A server error, a spent balance, a written reset, a request refused for its
    // content: each moves the request on before the agent sees anything.
    fx.up.answer_with("key-a", 502, &[], "bad gateway");
    fx.up.answer_with(
        "key-b",
        402,
        &[],
        r#"{"error":{"message":"Insufficient balance"}}"#,
    );
    fx.up.answer_with(
        "key-c",
        429,
        &[],
        r#"{"error":{"type":"usage_limit_reached","resets_in_seconds":7200}}"#,
    );
    fx.up
        .answer_with("key-d", 451, &[], "unavailable for legal reasons");
    let (status, body, _) = fx.call(&s).await;
    assert_eq!((status, body.as_str()), (200, "answered by key-e"));
    assert_eq!(
        fx.up.take_seen(),
        ["key-a", "key-b", "key-c", "key-d", "key-e"]
    );

    let (why, until) = rest_reason(&fx.state_of(&pool, "key-a")).unwrap();
    assert!(why.starts_with("upstream_error"), "{why}");
    assert!((until - now - 60_000).abs() < 5_000, "{}", until - now);
    let (why, until) = rest_reason(&fx.state_of(&pool, "key-b")).unwrap();
    assert!(why.starts_with("out_of_credit"), "{why}");
    assert!((until - now - 30 * 60_000).abs() < 5_000);
    let (why, until) = rest_reason(&fx.state_of(&pool, "key-c")).unwrap();
    assert!(why.starts_with("quota_exhausted"), "{why}");
    assert!((until - now - 7_200_000).abs() < 5_000);
    // A refusal of the request rests nobody.
    assert_eq!(fx.state_of(&pool, "key-d"), PoolAccountState::Ready);
}

#[tokio::test]
async fn a_request_error_goes_back_to_the_agent_unchanged() {
    let fx = setup().await;
    let pool = fx.pool("team", &["key-a", "key-b"]).await;
    fx.up.answer_with(
        "key-a",
        400,
        &[],
        r#"{"error":{"message":"bad tool schema"}}"#,
    );
    let (status, body, _) = fx.call(&SessionId::new()).await;
    assert_eq!(status, 400);
    assert!(body.contains("bad tool schema"), "{body}");
    assert_eq!(fx.up.take_seen(), ["key-a"]);
    assert_eq!(fx.state_of(&pool, "key-a"), PoolAccountState::Ready);
}

#[tokio::test]
async fn a_lone_guessed_rest_is_probed_instead_of_answering_429() {
    let fx = setup().await;
    let pool = fx.pool("team", &["key-a"]).await;
    let s = SessionId::new();
    fx.up.answer_with("key-a", 500, &[], "internal error");
    let (status, _, _) = fx.call(&s).await;
    assert_eq!(status, 500);
    assert!(rest_reason(&fx.state_of(&pool, "key-a")).is_some());
    // Back up: the next request probes it rather than waiting out a guessed minute.
    fx.up.answer("key-a", 200, &[]);
    let (status, body, _) = fx.call(&s).await;
    assert_eq!((status, body.as_str()), (200, "answered by key-a"));
    assert_eq!(fx.state_of(&pool, "key-a"), PoolAccountState::Ready);

    // A rest the upstream named is kept.
    fx.up.answer("key-a", 429, &[("retry-after", "120")]);
    fx.call(&s).await;
    fx.up.answer("key-a", 200, &[]);
    let (status, _, _) = fx.call(&s).await;
    assert_eq!(status, 429);
    assert_eq!(fx.up.take_seen(), ["key-a", "key-a", "key-a"]);
}

#[tokio::test]
async fn to_back_rotates_a_rate_limited_account_behind_the_others() {
    let fx = setup().await;
    let pool = fx.pool("team", &["key-a", "key-b"]).await;
    fx.router
        .update_pool(
            &pool,
            UpdatePoolRequest {
                rate_limit_placement: Some(om_core::subscription_pool::RateLimitPlacement::ToBack),
                ..Default::default()
            },
            fx.auth(),
        )
        .await
        .unwrap();
    let s = SessionId::new();
    fx.up.answer("key-a", 429, &[("retry-after", "1")]);
    fx.call(&s).await;
    assert_eq!(fx.up.take_seen(), ["key-a", "key-b"]);
    fx.up.answer("key-a", 200, &[]);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    // A is ready again, but it waits behind B instead of taking the next request.
    fx.call(&s).await;
    assert_eq!(fx.up.take_seen(), ["key-b"]);
    assert_eq!(fx.state_of(&pool, "key-a"), PoolAccountState::Ready);
}

async fn with_affinity(fx: &Fx, pool: &PoolId, a: om_core::subscription_pool::SessionAffinity) {
    fx.router
        .update_pool(
            pool,
            UpdatePoolRequest {
                session_affinity: Some(a),
                ..Default::default()
            },
            fx.auth(),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn auto_affinity_keeps_a_turn_and_gives_a_stand_in_back_at_the_next() {
    let fx = setup().await;
    let _pool = fx.pool("team", &["key-a", "key-b"]).await;
    let s = SessionId::new();
    fx.up.answer("key-a", 429, &[("retry-after", "1")]);
    fx.call(&s).await;
    assert_eq!(fx.up.take_seen(), ["key-a", "key-b"]);
    fx.up.answer("key-a", 200, &[]);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    // A is ready again, but the agent's tool rounds stay where the turn began.
    assert_eq!(fx.tool_round(&s).await, 200);
    assert_eq!(fx.up.take_seen(), ["key-b"]);
    // B only stood in: the next turn goes back to A.
    fx.call(&s).await;
    assert_eq!(fx.up.take_seen(), ["key-a"]);
}

#[tokio::test]
async fn session_affinity_keeps_the_whole_session_and_off_keeps_nothing() {
    use om_core::subscription_pool::SessionAffinity;
    let fx = setup().await;
    let pool = fx.pool("team", &["key-a", "key-b"]).await;
    with_affinity(&fx, &pool, SessionAffinity::Session).await;
    let s = SessionId::new();
    fx.up.answer("key-a", 429, &[("retry-after", "1")]);
    fx.call(&s).await;
    fx.up.answer("key-a", 200, &[]);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    fx.up.take_seen();
    fx.call(&s).await;
    assert_eq!(fx.up.take_seen(), ["key-b"], "the session stays on B");

    with_affinity(&fx, &pool, SessionAffinity::Off).await;
    fx.up.answer("key-a", 429, &[("retry-after", "1")]);
    let s2 = SessionId::new();
    fx.call(&s2).await;
    fx.up.answer("key-a", 200, &[]);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    fx.up.take_seen();
    assert_eq!(fx.tool_round(&s2).await, 200);
    assert_eq!(
        fx.up.take_seen(),
        ["key-a"],
        "Off routes even a tool round afresh"
    );
}

#[tokio::test]
async fn strict_affinity_never_moves_a_conversation() {
    use om_core::subscription_pool::SessionAffinity;
    let fx = setup().await;
    let pool = fx.pool("team", &["key-a", "key-b"]).await;
    with_affinity(&fx, &pool, SessionAffinity::Strict).await;
    let s = SessionId::new();
    fx.call(&s).await;
    assert_eq!(fx.up.take_seen(), ["key-a"]);
    fx.up.answer("key-a", 429, &[("retry-after", "30")]);
    // Its account is rate-limited and resting: it is asked anyway, the 429 goes to the
    // agent, and nothing else is tried.
    let (status, body, _) = fx.call(&s).await;
    assert_eq!((status, body.as_str()), (429, "answered by key-a"));
    let (status, _, _) = fx.call(&s).await;
    assert_eq!(status, 429);
    assert_eq!(fx.up.take_seen(), ["key-a", "key-a"]);
    // A new conversation is routed as usual.
    let (status, body, _) = fx.call(&SessionId::new()).await;
    assert_eq!((status, body.as_str()), (200, "answered by key-b"));
}

#[tokio::test]
async fn a_kept_conversation_is_asked_again_after_a_blip() {
    let fx = setup().await;
    let pool = fx.pool("team", &["key-a", "key-b"]).await;
    let s = SessionId::new();
    fx.call(&s).await;
    fx.up.take_seen();
    // One overloaded answer: the kept account is asked once more, not left.
    fx.up.fail_once("key-a", 503);
    assert_eq!(fx.tool_round(&s).await, 200);
    assert_eq!(fx.up.take_seen(), ["key-a", "key-a"]);
    assert_eq!(fx.state_of(&pool, "key-a"), PoolAccountState::Ready);
    // A rate limit is not a blip: it moves on at once.
    fx.up.answer("key-a", 429, &[("retry-after", "30")]);
    assert_eq!(fx.tool_round(&s).await, 200);
    assert_eq!(fx.up.take_seen(), ["key-a", "key-b"]);
}

#[tokio::test]
async fn relay_and_egress_reject_ssrf_and_plaintext_by_default() {
    let fx = setup().await;
    let d = fx
        .router
        .create_pool(&fx.space, pool_req("relay-ssrf"), fx.auth())
        .await
        .unwrap();
    for bad_relay in [
        "http://127.0.0.1:8080",
        "https://127.0.0.1:8080",
        "https://169.254.169.254/latest",
        "https://10.0.0.1/v1",
        "https://[::1]/v1",
        "https://localhost/v1",
        "https://metadata.google.internal/v1",
        "http://relay.example.com/v1",
    ] {
        let mut req = add_req("bad", "k");
        req.kind = PoolAccountKind::ExternalRelay;
        req.upstream_base_url = Some(bad_relay.into());
        assert!(
            fx.router
                .add_account(&d.pool.id, req, fx.auth())
                .await
                .is_err(),
            "should reject relay URL {bad_relay}"
        );
    }
    for bad_egress in [
        "socks5://proxy.example.com:1080",
        "http://127.0.0.1:3128",
        "http://169.254.169.254:80",
        "socks5h://10.0.0.5:1080",
    ] {
        let mut req = add_req("bad-egress", "k");
        req.egress_proxy_url = Some(bad_egress.into());
        assert!(
            fx.router
                .add_account(&d.pool.id, req, fx.auth())
                .await
                .is_err(),
            "should reject egress URL {bad_egress}"
        );
    }
    let mut ok = add_req("good-relay", "k");
    ok.kind = PoolAccountKind::ExternalRelay;
    ok.upstream_base_url = Some("https://relay.example.com/v1".into());
    ok.egress_proxy_url = Some("socks5h://proxy.example.com:1080".into());
    assert!(
        fx.router
            .add_account(&d.pool.id, ok, fx.auth())
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn failed_probe_does_not_storm_resting_account() {
    let fx = setup().await;
    let _pool = fx.pool("team", &["key-a"]).await;
    let s = SessionId::new();
    fx.up.answer_with("key-a", 500, &[], "internal error");
    // 1st request enters guessed rest.
    assert_eq!(fx.call(&s).await.0, 500);
    // 2nd request performs the single early probe, which also fails.
    assert_eq!(fx.call(&s).await.0, 500);
    // 3rd request must not probe again while resting.
    assert_eq!(fx.call(&s).await.0, 429);
    assert_eq!(fx.up.take_seen(), ["key-a", "key-a"]);
}
