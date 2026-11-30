//! A client reaches a server that only dials out, through the gateway, end to end.

use axum::Router;
use axum::routing::get;
use om_gateway::{Gateway, GatewayConfig};
use om_tunnel::{ConnectCode, HostConfig, HostKey};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SECRET: &str = "team-registration-secret";

async fn serve(router: Router) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    addr
}

/// The "om-server": answers on loopback only.
async fn target() -> SocketAddr {
    serve(Router::new().route("/hello", get(|| async { "hello through the tunnel" }))).await
}

async fn gateway() -> (Gateway, SocketAddr) {
    gateway_with(GatewayConfig::default()).await
}

async fn gateway_with(config: GatewayConfig) -> (Gateway, SocketAddr) {
    let gw = Gateway::new(GatewayConfig {
        host_secret_digests: vec![om_tunnel::secret_digest(SECRET)],
        ..config
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = gw
        .router()
        .into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (gw, addr)
}

/// A registered server behind `gw`, and its key.
async fn hosted(gw: &Gateway, gw_addr: SocketAddr) -> HostKey {
    let target = target().await;
    let key = HostKey::generate().unwrap();
    tokio::spawn(om_tunnel::serve_host(HostConfig {
        gateway: format!("ws://{gw_addr}"),
        secret: SECRET.into(),
        key: key.clone(),
        target,
    }));
    assert!(wait_registered(gw, &key.host_id()).await);
    key
}

async fn wait_registered(gw: &Gateway, host: &str) -> bool {
    for _ in 0..100 {
        if gw.hosts().iter().any(|h| h == host) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    false
}

/// Opens a local port that tunnels to the server the code names.
async fn client_port(code: ConnectCode) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(om_tunnel::serve_client(code, listener));
    addr
}

async fn get_hello(port: SocketAddr) -> std::io::Result<String> {
    let mut tcp = TcpStream::connect(port).await?;
    tcp.write_all(b"GET /hello HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .await?;
    let mut out = String::new();
    tokio::time::timeout(Duration::from_secs(10), tcp.read_to_string(&mut out))
        .await
        .map_err(|_| std::io::Error::other("timed out"))??;
    Ok(out)
}

#[tokio::test]
async fn a_client_reaches_a_server_that_only_dials_out() {
    let target = target().await;
    let (gw, gw_addr) = gateway().await;
    let key = HostKey::generate().unwrap();
    let gateway_url = format!("ws://{gw_addr}");
    tokio::spawn(om_tunnel::serve_host(HostConfig {
        gateway: gateway_url.clone(),
        secret: SECRET.into(),
        key: key.clone(),
        target,
    }));
    assert!(wait_registered(&gw, &key.host_id()).await);

    let code = ConnectCode::decode(&key.connect_code(&gateway_url)).unwrap();
    let port = client_port(code).await;
    // Several requests, some at once: each gets its own stream.
    let (a, b) = tokio::join!(get_hello(port), get_hello(port));
    for reply in [a.unwrap(), b.unwrap(), get_hello(port).await.unwrap()] {
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        assert!(reply.ends_with("hello through the tunnel"), "{reply}");
    }
}

#[tokio::test]
async fn a_code_with_the_wrong_key_never_reaches_the_server() {
    let target = target().await;
    let (gw, gw_addr) = gateway().await;
    let key = HostKey::generate().unwrap();
    let gateway_url = format!("ws://{gw_addr}");
    tokio::spawn(om_tunnel::serve_host(HostConfig {
        gateway: gateway_url.clone(),
        secret: SECRET.into(),
        key: key.clone(),
        target,
    }));
    assert!(wait_registered(&gw, &key.host_id()).await);

    // Someone routes to this host id but holds another key: the server refuses the
    // handshake, so no request reaches it.
    let impostor = HostKey::generate().unwrap();
    let code = ConnectCode {
        gateway: gateway_url,
        host: key.host_id(),
        key: *impostor.public(),
        invite: None,
        ticket: None,
    };
    let Err(err) = om_tunnel::dial(&code).await else {
        panic!("handshake must fail");
    };
    assert!(
        matches!(
            err.kind(),
            std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::UnexpectedEof
        ) || err.to_string().contains("closed"),
        "{err}"
    );
}

#[tokio::test]
async fn unknown_hosts_and_wrong_secrets_are_refused() {
    let target = target().await;
    let (gw, gw_addr) = gateway().await;
    let gateway_url = format!("ws://{gw_addr}");

    // A server with the wrong secret never registers.
    let key = HostKey::generate().unwrap();
    tokio::spawn(om_tunnel::serve_host(HostConfig {
        gateway: gateway_url.clone(),
        secret: "wrong".into(),
        key: key.clone(),
        target,
    }));
    assert!(!wait_registered(&gw, &key.host_id()).await);

    // A client asking for a server that is not there is refused at once.
    let code = ConnectCode::decode(&key.connect_code(&gateway_url)).unwrap();
    assert!(om_tunnel::dial(&code).await.is_err());
}

#[tokio::test]
async fn a_gateway_with_tickets_turns_away_clients_without_one() {
    let (gw, gw_addr) = gateway_with(GatewayConfig {
        client_ticket_digests: vec![om_tunnel::secret_digest("team-ticket")],
        ..GatewayConfig::default()
    })
    .await;
    let key = hosted(&gw, gw_addr).await;
    let url = format!("ws://{gw_addr}");
    let bare = ConnectCode::decode(&key.connect_code(&url)).unwrap();
    assert!(om_tunnel::dial(&bare).await.is_err());
    let wrong = ConnectCode::decode(&key.connect_code_with_ticket(&url, Some("guess"))).unwrap();
    assert!(om_tunnel::dial(&wrong).await.is_err());
    let good =
        ConnectCode::decode(&key.connect_code_with_ticket(&url, Some("team-ticket"))).unwrap();
    let port = client_port(good).await;
    assert!(
        get_hello(port)
            .await
            .unwrap()
            .ends_with("hello through the tunnel")
    );
}

#[tokio::test]
async fn one_address_cannot_open_streams_without_limit() {
    let (gw, gw_addr) = gateway_with(GatewayConfig {
        client_streams_per_minute: 3,
        client_streams_per_ip: 2,
        ..GatewayConfig::default()
    })
    .await;
    let key = hosted(&gw, gw_addr).await;
    let code = ConnectCode::decode(&key.connect_code(&format!("ws://{gw_addr}"))).unwrap();
    // Two held open at once is the most; a third waits for one to close.
    let a = om_tunnel::dial(&code).await.unwrap();
    let b = om_tunnel::dial(&code).await.unwrap();
    assert!(om_tunnel::dial(&code).await.is_err(), "concurrency cap");
    drop((a, b));
    tokio::time::sleep(Duration::from_millis(200)).await;
    // The bucket held three; two were spent above and one on the refused try is not.
    let c = om_tunnel::dial(&code).await.unwrap();
    drop(c);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(om_tunnel::dial(&code).await.is_err(), "rate limit");
}
