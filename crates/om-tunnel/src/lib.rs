//! An end-to-end encrypted tunnel from OpenMirasim clients to a server through a private
//! gateway (RFC: client connectivity, phases 2–3).
//!
//! ```text
//! client ── TCP ─▶ om-tunnel client ── wss ─▶ om-gateway ◀─ wss ── om-tunnel host ── TCP ─▶ om-server
//! ```
//!
//! - The server never takes inbound connections: its host agent keeps a control
//!   WebSocket to the gateway and, for each client, dials a fresh data WebSocket (like
//!   frp's work connections), so streams never share a TCP connection.
//! - Every data stream runs Noise `NK` between the client and the server: the client
//!   knows the server's static key from the connection code, so the gateway (or anyone
//!   on the path) only ever sees ciphertext, and a scanner without the code cannot get a
//!   single byte to the server.
//! - Inside the tunnel is plain HTTP to the server's loopback listener, so every client
//!   (the web UI in the desktop shell, the CLI) talks to a local port as it would to a
//!   local server.
//!
//! The connection code (`omc1.…`) carries the gateway URL, the host id and the server's
//! public key; it is not a secret, and grants nothing without a device token.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use snow::{Builder, StatelessTransportState};
use std::io;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderValue, Uri};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

/// The Noise pattern: the initiator (client) knows the responder's (server's) static key.
pub const NOISE_PATTERN: &str = "Noise_NK_25519_ChaChaPoly_BLAKE2s";
/// Prefix of a connection code.
pub const CODE_PREFIX: &str = "omc1.";
const PROLOGUE: &[u8] = b"openmirasim-tunnel/1 ";
/// Plaintext bytes per Noise message (well under Noise's 65535-byte limit).
const CHUNK: usize = 16 * 1024;
const TAG: usize = 16;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
/// If the gateway stops sending pings or opens for this long, reconnect the control socket.
const CONTROL_IDLE_TIMEOUT: Duration = Duration::from_secs(75);
/// Maximum concurrent tunneled data streams per client listener or host agent.
const MAX_CONCURRENT_STREAMS: usize = 256;
/// Paths on the gateway.
pub const HOST_CONTROL_PATH: &str = "/_om/host/control";
pub const HOST_DATA_PATH: &str = "/_om/host/data";
pub const CLIENT_PATH: &str = "/_om/h";

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// The server's static Noise key pair.
#[derive(Clone)]
pub struct HostKey {
    private: [u8; 32],
    public: [u8; 32],
}

impl std::fmt::Debug for HostKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostKey")
            .field("host_id", &self.host_id())
            .finish_non_exhaustive()
    }
}

impl HostKey {
    /// A new key pair.
    pub fn generate() -> io::Result<Self> {
        let kp = Builder::new(NOISE_PATTERN.parse().map_err(other)?)
            .generate_keypair()
            .map_err(other)?;
        let mut key = Self {
            private: [0; 32],
            public: [0; 32],
        };
        key.private.copy_from_slice(&kp.private);
        key.public.copy_from_slice(&kp.public);
        Ok(key)
    }

    /// Reads the key pair at `path`, or creates it there (`0600`, never overwritten).
    pub fn load_or_create(path: &Path) -> io::Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) if bytes.len() == 64 => {
                let mut key = Self {
                    private: [0; 32],
                    public: [0; 32],
                };
                key.private.copy_from_slice(&bytes[..32]);
                key.public.copy_from_slice(&bytes[32..]);
                Ok(key)
            }
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is not a host key", path.display()),
            )),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let key = Self::generate()?;
                let mut opts = std::fs::OpenOptions::new();
                opts.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    opts.mode(0o600);
                }
                let mut f = opts.open(path)?;
                use std::io::Write as _;
                f.write_all(&key.private)?;
                f.write_all(&key.public)?;
                f.sync_all()?;
                Ok(key)
            }
            Err(e) => Err(e),
        }
    }

    pub fn public(&self) -> &[u8; 32] {
        &self.public
    }

    /// The id the gateway routes this server by.
    pub fn host_id(&self) -> String {
        host_id_of(&self.public)
    }

    /// The connection code for reaching this server through `gateway`.
    pub fn connect_code(&self, gateway: &str) -> String {
        self.connect_code_with_ticket(gateway, None)
    }

    /// [`HostKey::connect_code`] for a gateway that asks clients for a ticket.
    pub fn connect_code_with_ticket(&self, gateway: &str, ticket: Option<&str>) -> String {
        ConnectCode {
            gateway: gateway.trim_end_matches('/').to_string(),
            host: self.host_id(),
            key: self.public,
            invite: None,
            ticket: ticket.map(str::to_owned),
        }
        .encode()
    }
}

/// The host id of a public key: the first 10 bytes of its SHA-256, in hex.
pub fn host_id_of(public: &[u8; 32]) -> String {
    let digest = Sha256::digest(public);
    digest[..10].iter().map(|b| format!("{b:02x}")).collect()
}

/// Where a server is and how to know it is that server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectCode {
    /// `ws://` or `wss://` base URL of the gateway.
    pub gateway: String,
    pub host: String,
    pub key: [u8; 32],
    /// A team invite code (`omi_…`) riding along, so one paste both reaches the server
    /// and asks to join it. The invite keeps its own expiry, use limit and approval.
    pub invite: Option<String>,
    /// The gateway's client ticket, when it asks for one: it keeps scanners off the
    /// gateway, not out of the server (the Noise key does that).
    pub ticket: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct CodeJson {
    v: u8,
    gw: String,
    host: String,
    pk: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inv: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tk: Option<String>,
}

impl ConnectCode {
    pub fn encode(&self) -> String {
        let json = serde_json::to_vec(&CodeJson {
            v: 1,
            gw: self.gateway.clone(),
            host: self.host.clone(),
            pk: B64.encode(self.key),
            inv: self.invite.clone(),
            tk: self.ticket.clone(),
        })
        .expect("serializable");
        format!("{CODE_PREFIX}{}", B64.encode(json))
    }

    /// Reads a code, checking that its host id belongs to its key.
    pub fn decode(code: &str) -> Result<Self, String> {
        let body = code
            .trim()
            .strip_prefix(CODE_PREFIX)
            .ok_or("not an OpenMirasim connection code")?;
        let json = B64
            .decode(body)
            .map_err(|_| "connection code is damaged".to_string())?;
        let c: CodeJson =
            serde_json::from_slice(&json).map_err(|_| "connection code is damaged".to_string())?;
        if c.v != 1 {
            return Err("connection code from a newer version".into());
        }
        let uri: Uri = c
            .gw
            .parse()
            .map_err(|_| "connection code has an invalid gateway URL".to_string())?;
        let scheme = uri.scheme_str().unwrap_or_default();
        if scheme != "wss" && scheme != "ws" {
            return Err("connection code has no ws:// or wss:// gateway".into());
        }
        let Some(authority) = uri.authority() else {
            return Err("connection code gateway URL has no host".into());
        };
        if authority.as_str().contains('@')
            || uri.query().is_some()
            || c.gw.contains('?')
            || c.gw.contains('#')
        {
            return Err(
                "connection code gateway URL must not include credentials, query or fragment"
                    .into(),
            );
        }
        let host_raw = authority
            .host()
            .trim_start_matches('[')
            .trim_end_matches(']');
        let is_loopback = host_raw.eq_ignore_ascii_case("localhost")
            || host_raw
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        if scheme == "ws" && !is_loopback {
            return Err("plaintext ws:// gateways are only permitted on loopback addresses".into());
        }
        let pk = B64
            .decode(&c.pk)
            .ok()
            .and_then(|k| <[u8; 32]>::try_from(k).ok())
            .ok_or("connection code has no valid key")?;
        if host_id_of(&pk) != c.host {
            return Err("connection code's host id does not match its key".into());
        }
        if c.inv
            .as_ref()
            .is_some_and(|i| i.is_empty() || i.len() > 256)
        {
            return Err("connection code carries an invalid invite".into());
        }
        if c.tk
            .as_ref()
            .is_some_and(|t| t.is_empty() || t.len() > 256 || !t.is_ascii())
        {
            return Err("connection code carries an invalid gateway ticket".into());
        }
        Ok(Self {
            gateway: c.gw.trim_end_matches('/').to_string(),
            host: c.host,
            key: pk,
            invite: c.inv,
            ticket: c.tk,
        })
    }

    /// The same code without its invite: what a saved profile keeps.
    pub fn without_invite(&self) -> Self {
        Self {
            invite: None,
            ..self.clone()
        }
    }
}

fn prologue(host: &str) -> Vec<u8> {
    let mut p = PROLOGUE.to_vec();
    p.extend_from_slice(host.as_bytes());
    p
}

async fn connect(url: &str, bearer: Option<&str>) -> io::Result<Ws> {
    let mut req = url.into_client_request().map_err(other)?;
    if let Some(token) = bearer {
        req.headers_mut().insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {token}")).map_err(other)?,
        );
    }
    let ws_cfg = WebSocketConfig::default()
        .max_frame_size(Some(CHUNK + TAG + 64))
        .max_message_size(Some(CHUNK + TAG + 64));
    let (ws, _) = tokio_tungstenite::connect_async_with_config(req, Some(ws_cfg), false)
        .await
        .map_err(other)?;
    Ok(ws)
}

async fn next_binary(ws: &mut Ws) -> io::Result<Vec<u8>> {
    loop {
        match ws.next().await {
            Some(Ok(Message::Binary(b))) => return Ok(b.to_vec()),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            Some(Ok(_)) | None => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "tunnel closed during handshake",
                ));
            }
            Some(Err(e)) => return Err(other(e)),
        }
    }
}

async fn handshake_initiator(
    ws: &mut Ws,
    code: &ConnectCode,
) -> io::Result<StatelessTransportState> {
    let mut hs = Builder::new(NOISE_PATTERN.parse().map_err(other)?)
        .prologue(&prologue(&code.host))
        .remote_public_key(&code.key)
        .build_initiator()
        .map_err(other)?;
    let mut buf = vec![0u8; 1024];
    let n = hs.write_message(&[], &mut buf).map_err(other)?;
    ws.send(Message::Binary(buf[..n].to_vec().into()))
        .await
        .map_err(other)?;
    let reply = next_binary(ws).await?;
    hs.read_message(&reply, &mut buf).map_err(|_| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the server did not prove it holds the connection code's key",
        )
    })?;
    hs.into_stateless_transport_mode().map_err(other)
}

async fn handshake_responder(ws: &mut Ws, key: &HostKey) -> io::Result<StatelessTransportState> {
    let mut hs = Builder::new(NOISE_PATTERN.parse().map_err(other)?)
        .prologue(&prologue(&key.host_id()))
        .local_private_key(&key.private)
        .build_responder()
        .map_err(other)?;
    let mut buf = vec![0u8; 1024];
    let first = next_binary(ws).await?;
    hs.read_message(&first, &mut buf).map_err(|_| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "client handshake does not match this server's key",
        )
    })?;
    let n = hs.write_message(&[], &mut buf).map_err(other)?;
    ws.send(Message::Binary(buf[..n].to_vec().into()))
        .await
        .map_err(other)?;
    hs.into_stateless_transport_mode().map_err(other)
}

/// Moves bytes between a TCP stream and an encrypted WebSocket until both halves reach
/// authenticated EOF (a 0-byte encrypted Noise frame) or either side errors.
async fn pump(ws: Ws, tcp: TcpStream, noise: StatelessTransportState) -> io::Result<()> {
    let noise = Arc::new(noise);
    let (mut sink, mut stream) = ws.split();
    let (mut rd, mut wr) = tcp.into_split();
    let up_noise = Arc::clone(&noise);
    let up = async move {
        let mut plain = vec![0u8; CHUNK];
        let mut cipher = vec![0u8; CHUNK + TAG];
        let mut nonce: u64 = 0;
        loop {
            let n = rd.read(&mut plain).await?;
            let len = up_noise
                .write_message(nonce, &plain[..n], &mut cipher)
                .map_err(other)?;
            nonce = nonce
                .checked_add(1)
                .ok_or_else(|| other("tunnel nonce exhausted"))?;
            sink.send(Message::Binary(cipher[..len].to_vec().into()))
                .await
                .map_err(other)?;
            if n == 0 {
                return Ok::<(), io::Error>(());
            }
        }
    };
    let down = async move {
        let mut plain = vec![0u8; CHUNK + TAG];
        let mut nonce: u64 = 0;
        let mut authenticated_eof = false;
        while let Some(msg) = stream.next().await {
            match msg.map_err(other)? {
                Message::Binary(b) => {
                    if b.len() > CHUNK + TAG {
                        return Err(other("oversized tunnel frame"));
                    }
                    let n = noise
                        .read_message(nonce, &b, &mut plain)
                        .map_err(|_| other("tunnel frame failed to decrypt"))?;
                    nonce = nonce
                        .checked_add(1)
                        .ok_or_else(|| other("tunnel nonce exhausted"))?;
                    if n == 0 {
                        authenticated_eof = true;
                        break;
                    }
                    wr.write_all(&plain[..n]).await?;
                }
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
                Message::Text(_) => return Err(other("unexpected text frame in tunnel")),
            }
        }
        if !authenticated_eof {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "tunnel closed before authenticated EOF",
            ));
        }
        let _ = wr.shutdown().await;
        Ok(())
    };
    tokio::try_join!(up, down)?;
    Ok(())
}

/// Opens one tunnel stream to the server the code names.
pub async fn dial(code: &ConnectCode) -> io::Result<(Ws, StatelessTransportState)> {
    let url = format!("{}{CLIENT_PATH}/{}", code.gateway, code.host);
    let mut ws = connect(&url, code.ticket.as_deref()).await?;
    let noise = tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake_initiator(&mut ws, code))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "tunnel handshake timed out"))??;
    Ok((ws, noise))
}

/// Serves `listener`: every TCP connection to it is carried to the server through the
/// gateway. Runs until the listener fails.
pub async fn serve_client(code: ConnectCode, listener: TcpListener) -> io::Result<()> {
    let code = Arc::new(code);
    let slots = Arc::new(Semaphore::new(MAX_CONCURRENT_STREAMS));
    loop {
        let (tcp, _) = listener.accept().await?;
        let Ok(permit) = Arc::clone(&slots).try_acquire_owned() else {
            tracing::warn!(host = %code.host, "client tunnel concurrency limit reached");
            continue;
        };
        let code = Arc::clone(&code);
        tokio::spawn(async move {
            let _permit = permit;
            match dial(&code).await {
                Ok((ws, noise)) => {
                    if let Err(e) = pump(ws, tcp, noise).await {
                        tracing::debug!(error = %e, "tunnel stream ended");
                    }
                }
                Err(e) => tracing::warn!(host = %code.host, error = %e, "tunnel dial failed"),
            }
        });
    }
}

/// How a server reaches its gateway.
#[derive(Clone)]
pub struct HostConfig {
    /// `ws://` or `wss://` base URL of the gateway.
    pub gateway: String,
    /// Registration secret the gateway knows (by its hash).
    pub secret: String,
    pub key: HostKey,
    /// The server's own loopback listener.
    pub target: SocketAddr,
}

impl std::fmt::Debug for HostConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostConfig")
            .field("gateway", &self.gateway)
            .field("key", &self.key)
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

/// A control message from the gateway.
#[derive(Debug, Serialize, Deserialize)]
pub struct Open {
    pub open: String,
}

/// Keeps the server registered at its gateway and carries each client stream to the
/// server's own listener. Reconnects with backoff; never returns.
pub async fn serve_host(cfg: HostConfig) {
    let mut backoff = Duration::from_secs(1);
    loop {
        let started = Instant::now();
        match control_session(&cfg).await {
            Ok(()) => tracing::info!(gateway = %cfg.gateway, "gateway closed the control channel"),
            Err(e) => {
                tracing::warn!(gateway = %cfg.gateway, error = %e, "gateway control channel failed")
            }
        }
        if started.elapsed() > Duration::from_secs(60) {
            backoff = Duration::from_secs(1);
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(60));
    }
}

async fn control_session(cfg: &HostConfig) -> io::Result<()> {
    let url = format!(
        "{}{HOST_CONTROL_PATH}?host={}",
        cfg.gateway.trim_end_matches('/'),
        cfg.key.host_id()
    );
    let mut ws = connect(&url, Some(&cfg.secret)).await?;
    let slots = Arc::new(Semaphore::new(MAX_CONCURRENT_STREAMS));
    tracing::info!(gateway = %cfg.gateway, host = %cfg.key.host_id(), "registered at gateway");
    loop {
        let next = tokio::time::timeout(CONTROL_IDLE_TIMEOUT, ws.next())
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "gateway control channel idle timeout",
                )
            })?;
        let Some(msg) = next else { break };
        match msg.map_err(other)? {
            Message::Text(t) => {
                let Ok(open) = serde_json::from_str::<Open>(&t) else {
                    continue;
                };
                if open.open.is_empty()
                    || open.open.len() > 64
                    || !open
                        .open
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-')
                {
                    continue;
                }
                let Ok(permit) = Arc::clone(&slots).try_acquire_owned() else {
                    tracing::warn!(
                        host = %cfg.key.host_id(),
                        "host tunnel concurrency limit reached"
                    );
                    continue;
                };
                let cfg = cfg.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    if let Err(e) = data_stream(&cfg, &open.open).await {
                        tracing::debug!(error = %e, "host tunnel stream ended");
                    }
                });
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    Ok(())
}

async fn data_stream(cfg: &HostConfig, stream: &str) -> io::Result<()> {
    let url = format!(
        "{}{HOST_DATA_PATH}/{stream}",
        cfg.gateway.trim_end_matches('/')
    );
    let mut ws = connect(&url, Some(&cfg.secret)).await?;
    let noise = tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake_responder(&mut ws, &cfg.key))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "tunnel handshake timed out"))??;
    let tcp = TcpStream::connect(cfg.target).await?;
    pump(ws, tcp, noise).await
}

/// The SHA-256 of a registration secret in hex, as a gateway stores it.
pub fn secret_digest(secret: &str) -> String {
    Sha256::digest(secret.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip_and_bind_the_host_to_its_key() {
        let key = HostKey::generate().unwrap();
        let code = key.connect_code("wss://gw.example.com/");
        assert!(code.starts_with(CODE_PREFIX));
        let c = ConnectCode::decode(&code).unwrap();
        assert_eq!(c.gateway, "wss://gw.example.com");
        assert_eq!(c.host, key.host_id());
        assert_eq!(&c.key, key.public());

        // Another key under this host id is refused.
        let other = HostKey::generate().unwrap();
        let forged = ConnectCode {
            key: *other.public(),
            ..c.clone()
        };
        let json = String::from_utf8(
            B64.decode(forged.encode().strip_prefix(CODE_PREFIX).unwrap())
                .unwrap(),
        )
        .unwrap();
        assert!(json.contains(&key.host_id()));
        assert!(ConnectCode::decode(&forged.encode()).is_err());
        assert!(ConnectCode::decode("omc1.???").is_err());

        // An invite rides along and is dropped for saving.
        let with = ConnectCode {
            invite: Some("omi_abc".into()),
            ..c.clone()
        };
        let back = ConnectCode::decode(&with.encode()).unwrap();
        assert_eq!(back.invite.as_deref(), Some("omi_abc"));
        assert_eq!(back.without_invite(), c);
        let ticketed = key.connect_code_with_ticket("wss://gw.example.com", Some("tkt"));
        assert_eq!(
            ConnectCode::decode(&ticketed).unwrap().ticket.as_deref(),
            Some("tkt")
        );
        assert!(ConnectCode::decode("http://x").is_err());
    }

    #[test]
    fn host_keys_persist_with_owner_only_access() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("host.key");
        let a = HostKey::load_or_create(&path).unwrap();
        let b = HostKey::load_or_create(&path).unwrap();
        assert_eq!(a.public(), b.public());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(&path, b"short").unwrap();
        assert!(HostKey::load_or_create(&path).is_err());
    }
}
