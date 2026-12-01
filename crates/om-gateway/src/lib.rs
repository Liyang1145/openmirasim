//! `om-gateway`: a private relay node for OpenMirasim (RFC: client connectivity, phase 3).
//!
//! Servers dial out to it, so they need no open port; clients reach a server through it by
//! its host id. It forwards WebSocket frames between the two and nothing else: each stream
//! is end-to-end encrypted with Noise between client and server ([`om_tunnel`]), so the
//! gateway never holds a key, a token or a byte of plaintext.
//!
//! - `GET /_om/host/control?host=<id>` (Bearer registration secret): a server registers
//!   and waits for `{"open": "<stream>"}` messages. A newer registration replaces an
//!   older one for the same id (a reconnect).
//! - `GET /_om/host/data/<stream>` (Bearer registration secret): the server's half of a
//!   stream it was asked to open.
//! - `GET /_om/h/<id>`: a client's half. The gateway asks the server to open a stream and
//!   pipes the two together; if the server does not answer within 10 seconds the client
//!   is refused.
//! - `GET /healthz`.
//!
//! Abuse limits on the client side: each address may open `client_streams_per_minute`
//! new streams (a token bucket) and hold `client_streams_per_ip` at once; beyond that it
//! gets `429`. With `client_ticket_digests` set, a client must also present one of those
//! tickets (it rides in the connection code), so a scanner that only knows a host id is
//! turned away at the gateway. Behind a reverse proxy set `trust_forwarded_for` so the
//! limits apply to the real client address (`X-Forwarded-For`, rightmost entry).
//!
//! Registration secrets are configured by their SHA-256 ([`om_tunnel::secret_digest`]).
//! Run it on plain HTTP behind a TLS terminator (Caddy, nginx) on 443, or with `wss`
//! through a CDN: it is ordinary WebSocket traffic.

use axum::extract::ConnectInfo;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use futures::{SinkExt, StreamExt};
use om_tunnel::{CLIENT_PATH, HOST_CONTROL_PATH, HOST_DATA_PATH, Open};
use serde::Deserialize;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::sync::{mpsc, oneshot};

/// How long a server has to open a stream a client asked for.
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
/// Keeps idle connections alive through proxies that drop them after a minute.
const PING_EVERY: Duration = Duration::from_secs(25);
/// The largest frame relayed (a Noise message is at most 64 KiB).
const MAX_FRAME: usize = 64 * 1024 + 64;

/// Gateway limits and registration secrets.
#[derive(Debug, Clone)]
pub struct GatewayConfig {
    /// SHA-256 hex digests of the registration secrets servers may use.
    pub host_secret_digests: Vec<String>,
    /// Streams one server may have open or pending at once.
    pub max_streams_per_host: usize,
    /// SHA-256 hex digests of client tickets; empty means clients need none.
    pub client_ticket_digests: Vec<String>,
    /// New client streams one address may open per minute (burst of the same size).
    pub client_streams_per_minute: u32,
    /// Client streams one address may hold open at once.
    pub client_streams_per_ip: usize,
    /// Take the client address from `X-Forwarded-For` (only behind a proxy that sets it).
    pub trust_forwarded_for: bool,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            host_secret_digests: Vec::new(),
            max_streams_per_host: 256,
            client_ticket_digests: Vec::new(),
            client_streams_per_minute: 120,
            client_streams_per_ip: 64,
            trust_forwarded_for: false,
        }
    }
}

/// One client address's budget.
struct Bucket {
    tokens: f64,
    last: Instant,
    active: usize,
}

/// Addresses tracked before idle full buckets are swept.
const MAX_TRACKED_ADDRESSES: usize = 10_000;
/// Minimum interval between full rate-limiter table sweeps.
const SWEEP_INTERVAL: Duration = Duration::from_secs(10);

struct Host {
    generation: u64,
    control: mpsc::Sender<String>,
    streams: usize,
}

#[derive(Default)]
struct Inner {
    hosts: HashMap<String, Host>,
    /// stream id -> (host id, where the server's half goes)
    pending: HashMap<String, (String, oneshot::Sender<WebSocket>)>,
    next_generation: u64,
    clients: HashMap<IpAddr, Bucket>,
    last_sweep: Option<Instant>,
}

/// Shared gateway state.
#[derive(Clone)]
pub struct Gateway {
    config: Arc<GatewayConfig>,
    inner: Arc<Mutex<Inner>>,
}

/// Collapses IPv6 clients to their `/64` prefix so a single consumer allocation cannot
/// obtain unbounded independent per-`/128` buckets.
fn rate_limit_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                IpAddr::V4(mapped)
            } else {
                IpAddr::V6(Ipv6Addr::from(
                    u128::from(v6) & 0xffff_ffff_ffff_ffff_0000_0000_0000_0000,
                ))
            }
        }
    }
}

/// Parses an address entry from `X-Forwarded-For`, tolerating optional `:port` or `[v6]:port`.
fn parse_forwarded_ip(raw: &str) -> Option<IpAddr> {
    let entry = raw.trim();
    if let Ok(ip) = entry.parse::<IpAddr>() {
        return Some(ip);
    }
    entry.parse::<SocketAddr>().ok().map(|sa| sa.ip())
}

impl Gateway {
    pub fn new(mut config: GatewayConfig) -> Self {
        config.host_secret_digests = config
            .host_secret_digests
            .into_iter()
            .map(|d| d.trim().to_ascii_lowercase())
            .filter(|d| !d.is_empty())
            .collect();
        config.client_ticket_digests = config
            .client_ticket_digests
            .into_iter()
            .map(|d| d.trim().to_ascii_lowercase())
            .filter(|d| !d.is_empty())
            .collect();
        Self {
            config: Arc::new(config),
            inner: Arc::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn authorized(&self, headers: &HeaderMap) -> bool {
        bearer_matches(headers, &self.config.host_secret_digests)
    }

    fn ticket_ok(&self, headers: &HeaderMap) -> bool {
        self.config.client_ticket_digests.is_empty()
            || bearer_matches(headers, &self.config.client_ticket_digests)
    }

    /// The client's address: the socket's, or the proxy's `X-Forwarded-For` when trusted.
    /// Returns `Err` when `trust_forwarded_for` is enabled and the proxy header is malformed,
    /// avoiding fallback to the reverse proxy's shared loopback bucket.
    fn client_ip(
        &self,
        headers: &HeaderMap,
        peer: Option<SocketAddr>,
    ) -> Result<Option<IpAddr>, &'static str> {
        if self.config.trust_forwarded_for
            && let Some(last_header) = headers.get_all("x-forwarded-for").iter().next_back()
        {
            let value = last_header
                .to_str()
                .map_err(|_| "malformed X-Forwarded-For header")?;
            let last_entry = value
                .rsplit(',')
                .next()
                .ok_or("malformed X-Forwarded-For header")?;
            let ip = parse_forwarded_ip(last_entry).ok_or("malformed X-Forwarded-For header")?;
            return Ok(Some(ip));
        }
        Ok(peer.map(|p| p.ip()))
    }

    /// Takes one stream from `ip`'s budget, or says why not.
    fn admit(&self, ip: IpAddr) -> Result<ClientSlot, &'static str> {
        let key = rate_limit_key(ip);
        let now = Instant::now();
        let per_minute = f64::from(self.config.client_streams_per_minute.max(1));
        let mut inner = self.lock();
        if inner.clients.len() >= MAX_TRACKED_ADDRESSES
            && !inner.clients.contains_key(&key)
            && inner
                .last_sweep
                .is_none_or(|last| now.duration_since(last) >= SWEEP_INTERVAL)
        {
            inner.clients.retain(|_, b| {
                b.active > 0 || now.duration_since(b.last) < Duration::from_secs(60)
            });
            inner.last_sweep = Some(now);
        }
        if inner.clients.len() >= MAX_TRACKED_ADDRESSES && !inner.clients.contains_key(&key) {
            return Err("too many distinct client addresses; retry shortly");
        }
        let b = inner.clients.entry(key).or_insert(Bucket {
            tokens: per_minute,
            last: now,
            active: 0,
        });
        let refill = now.duration_since(b.last).as_secs_f64() * per_minute / 60.0;
        b.tokens = (b.tokens + refill).min(per_minute);
        b.last = now;
        if b.active >= self.config.client_streams_per_ip {
            return Err("too many open streams from this address");
        }
        if b.tokens < 1.0 {
            return Err("too many new streams from this address; slow down");
        }
        b.tokens -= 1.0;
        b.active += 1;
        Ok(ClientSlot {
            gw: self.clone(),
            ip: key,
        })
    }

    /// Ids of the servers registered now.
    pub fn hosts(&self) -> Vec<String> {
        let mut v: Vec<_> = self.lock().hosts.keys().cloned().collect();
        v.sort();
        v
    }

    /// The gateway's routes.
    pub fn router(&self) -> Router {
        Router::new()
            .route("/healthz", get(healthz))
            .route(HOST_CONTROL_PATH, get(host_control))
            .route(&format!("{HOST_DATA_PATH}/{{stream}}"), get(host_data))
            .route(&format!("{CLIENT_PATH}/{{host}}"), get(client))
            .with_state(self.clone())
    }
}

fn bearer_matches(headers: &HeaderMap, digests: &[String]) -> bool {
    let Some(secret) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    else {
        return false;
    };
    let digest = om_tunnel::secret_digest(secret.trim());
    digests
        .iter()
        .any(|d| bool::from(d.as_bytes().ct_eq(digest.as_bytes())))
}

/// One admitted client stream; gives its place back when dropped.
struct ClientSlot {
    gw: Gateway,
    ip: IpAddr,
}

impl Drop for ClientSlot {
    fn drop(&mut self) {
        if let Some(b) = self.gw.lock().clients.get_mut(&self.ip) {
            b.active = b.active.saturating_sub(1);
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

async fn healthz(State(gw): State<Gateway>) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "status": "ok", "hosts": gw.lock().hosts.len() }))
}

#[derive(Deserialize)]
struct HostQuery {
    host: String,
}

async fn host_control(
    State(gw): State<Gateway>,
    headers: HeaderMap,
    Query(q): Query<HostQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    if !gw.authorized(&headers) {
        return (StatusCode::UNAUTHORIZED, "registration secret refused").into_response();
    }
    if !valid_id(&q.host) {
        return (StatusCode::BAD_REQUEST, "invalid host id").into_response();
    }
    ws.max_frame_size(4096)
        .max_message_size(4096)
        .on_upgrade(move |socket| run_control(gw, q.host, socket))
}

async fn run_control(gw: Gateway, host: String, socket: WebSocket) {
    let (tx, mut rx) = mpsc::channel::<String>(64);
    let generation = {
        let mut inner = gw.lock();
        inner.next_generation += 1;
        let generation = inner.next_generation;
        inner.hosts.insert(
            host.clone(),
            Host {
                generation,
                control: tx,
                streams: 0,
            },
        );
        generation
    };
    tracing::info!(host = %host, "server registered");
    let (mut sink, mut stream) = socket.split();
    let mut ping = tokio::time::interval(PING_EVERY);
    loop {
        tokio::select! {
            open = rx.recv() => match open {
                Some(text) => {
                    if sink.send(Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                None => break,
            },
            msg = stream.next() => match msg {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => {}
            },
            _ = ping.tick() => {
                if sink.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
        }
    }
    let mut inner = gw.lock();
    if inner
        .hosts
        .get(&host)
        .is_some_and(|h| h.generation == generation)
    {
        inner.hosts.remove(&host);
        tracing::info!(host = %host, "server left");
    }
}

async fn host_data(
    State(gw): State<Gateway>,
    headers: HeaderMap,
    Path(stream): Path<String>,
    ws: WebSocketUpgrade,
) -> Response {
    if !gw.authorized(&headers) {
        return (StatusCode::UNAUTHORIZED, "registration secret refused").into_response();
    }
    let Some((_, deliver)) = gw.lock().pending.remove(&stream) else {
        return (StatusCode::NOT_FOUND, "no such stream").into_response();
    };
    ws.max_frame_size(MAX_FRAME)
        .max_message_size(MAX_FRAME)
        .on_upgrade(move |socket| async move {
            let _ = deliver.send(socket);
        })
}

/// One reserved host stream; releases its `pending` entry and decrements `Host.streams`
/// (only if the host generation still matches) on drop — including if the client aborts
/// the HTTP upgrade while waiting for the host to dial back.
struct StreamSlot {
    gw: Gateway,
    host: String,
    generation: u64,
    stream: String,
}

impl Drop for StreamSlot {
    fn drop(&mut self) {
        let mut inner = self.gw.lock();
        inner.pending.remove(&self.stream);
        if let Some(h) = inner.hosts.get_mut(&self.host)
            && h.generation == self.generation
        {
            h.streams = h.streams.saturating_sub(1);
        }
    }
}

async fn client(
    State(gw): State<Gateway>,
    Path(host): Path<String>,
    peer: Option<axum::Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let ip = match gw.client_ip(&headers, peer.map(|p| (p.0).0)) {
        Ok(ip) => ip,
        Err(why) => return (StatusCode::BAD_REQUEST, why).into_response(),
    };
    // Rate-limit before ticket validation so an attacker cannot brute-force tickets unthrottled.
    // An address we cannot tell (no connect info) shares one budget.
    let slot = match gw.admit(ip.unwrap_or(IpAddr::from([0, 0, 0, 0]))) {
        Ok(slot) => slot,
        Err(why) => return (StatusCode::TOO_MANY_REQUESTS, why).into_response(),
    };
    if !gw.ticket_ok(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            "this gateway needs a client ticket",
        )
            .into_response();
    }
    // Refuse before upgrading so a client learns at once that its server is away.
    let (control, stream_slot, rx) = {
        let mut inner = gw.lock();
        let max = gw.config.max_streams_per_host;
        let Some(h) = inner.hosts.get_mut(&host) else {
            return (
                StatusCode::NOT_FOUND,
                "that server is not connected to this gateway",
            )
                .into_response();
        };
        if h.streams >= max {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                "too many streams to that server",
            )
                .into_response();
        }
        h.streams += 1;
        let generation = h.generation;
        let control = h.control.clone();
        let stream_id = uuid::Uuid::now_v7().simple().to_string();
        let (tx, rx) = oneshot::channel();
        inner.pending.insert(stream_id.clone(), (host.clone(), tx));
        let stream_slot = StreamSlot {
            gw: gw.clone(),
            host: host.clone(),
            generation,
            stream: stream_id,
        };
        (control, stream_slot, rx)
    };
    let open = serde_json::to_string(&Open {
        open: stream_slot.stream.clone(),
    })
    .expect("serializable");
    match tokio::time::timeout(OPEN_TIMEOUT, control.send(open)).await {
        Ok(Ok(())) => {}
        Ok(Err(_)) => {
            return (
                StatusCode::NOT_FOUND,
                "that server is not connected to this gateway",
            )
                .into_response();
        }
        Err(_) => {
            return (
                StatusCode::GATEWAY_TIMEOUT,
                "the server control channel is congested",
            )
                .into_response();
        }
    }
    let server = match tokio::time::timeout(OPEN_TIMEOUT, rx).await {
        Ok(Ok(socket)) => socket,
        _ => {
            return (
                StatusCode::GATEWAY_TIMEOUT,
                "the server did not open the stream",
            )
                .into_response();
        }
    };
    ws.max_frame_size(MAX_FRAME)
        .max_message_size(MAX_FRAME)
        .on_upgrade(move |client| async move {
            let _slot = slot;
            let _stream_slot = stream_slot;
            relay(client, server).await;
        })
}

/// Pipes binary frames both ways until either side closes, pinging both so proxies keep
/// an idle stream open. Never looks inside.
async fn relay(a: WebSocket, b: WebSocket) {
    let (mut a_tx, mut a_rx) = a.split();
    let (mut b_tx, mut b_rx) = b.split();
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.tick().await;
    loop {
        tokio::select! {
            m = a_rx.next() => match m {
                Some(Ok(Message::Binary(bytes))) => {
                    if b_tx.send(Message::Binary(bytes)).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Text(_))) => {}
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
            },
            m = b_rx.next() => match m {
                Some(Ok(Message::Binary(bytes))) => {
                    if a_tx.send(Message::Binary(bytes)).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Text(_))) => {}
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
            },
            _ = ping.tick() => {
                let a_ok = a_tx.send(Message::Ping(Vec::new().into())).await.is_ok();
                let b_ok = b_tx.send(Message::Ping(Vec::new().into())).await.is_ok();
                if !(a_ok && b_ok) {
                    break;
                }
            }
        }
    }
    let _ = a_tx.send(Message::Close(None)).await;
    let _ = b_tx.send(Message::Close(None)).await;
}
