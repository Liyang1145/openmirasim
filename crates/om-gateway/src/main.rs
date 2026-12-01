//! `om-gateway` binary.
//!
//! Environment:
//! - `OM_GATEWAY_BIND`: listen address (default `127.0.0.1:4950`; put a TLS terminator
//!   in front, or bind publicly only for testing)
//! - `OM_GATEWAY_HOST_SECRETS`: comma-separated SHA-256 hex digests of the registration
//!   secrets servers may use (`om-gateway digest <secret>` prints one)
//! - `OM_GATEWAY_MAX_STREAMS`: streams per server at once (default 256)
//! - `OM_GATEWAY_CLIENT_TICKETS`: comma-separated SHA-256 digests of client tickets; when set, clients must present one (it rides in the connection code, from the server's `OM_GATEWAY_CLIENT_TICKET`)
//! - `OM_GATEWAY_CLIENT_RATE`: new client streams per address per minute (default 120)
//! - `OM_GATEWAY_CLIENT_CONCURRENT`: client streams per address at once (default 64)
//! - `OM_GATEWAY_TRUST_FORWARDED_FOR`: `1` behind a proxy that sets `X-Forwarded-For`
//!
//! `om-gateway new-secret` prints a fresh secret and its digest.

use om_gateway::{Gateway, GatewayConfig};
use std::net::SocketAddr;

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sigterm) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sigterm.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("digest") => {
            let secret = args.get(1).ok_or("usage: om-gateway digest <secret>")?;
            println!("{}", om_tunnel::secret_digest(secret));
            return Ok(());
        }
        Some("new-secret") => {
            let mut raw = [0u8; 32];
            getrandom::fill(&mut raw).map_err(|e| format!("no system randomness: {e}"))?;
            let secret: String = raw.iter().map(|b| format!("{b:02x}")).collect();
            println!("secret: {secret}");
            println!("digest: {}", om_tunnel::secret_digest(&secret));
            return Ok(());
        }
        Some(other) => return Err(format!("unknown command `{other}`").into()),
        None => {}
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let bind: SocketAddr = std::env::var("OM_GATEWAY_BIND")
        .unwrap_or_else(|_| "127.0.0.1:4950".into())
        .parse()?;
    let digests: Vec<String> = std::env::var("OM_GATEWAY_HOST_SECRETS")
        .unwrap_or_default()
        .split(',')
        .map(|d| d.trim().to_ascii_lowercase())
        .filter(|d| !d.is_empty())
        .collect();
    if digests.is_empty() {
        return Err("OM_GATEWAY_HOST_SECRETS is empty: no server could register".into());
    }
    if digests
        .iter()
        .any(|d| d.len() != 64 || !d.chars().all(|c| c.is_ascii_hexdigit()))
    {
        return Err("OM_GATEWAY_HOST_SECRETS holds digests (64 hex), not secrets".into());
    }
    let mut config = GatewayConfig {
        host_secret_digests: digests,
        ..GatewayConfig::default()
    };
    if let Ok(n) = std::env::var("OM_GATEWAY_MAX_STREAMS") {
        config.max_streams_per_host = n.parse()?;
    }
    config.client_ticket_digests = std::env::var("OM_GATEWAY_CLIENT_TICKETS")
        .unwrap_or_default()
        .split(',')
        .map(|d| d.trim().to_ascii_lowercase())
        .filter(|d| !d.is_empty())
        .collect();
    if config
        .client_ticket_digests
        .iter()
        .any(|d| d.len() != 64 || !d.chars().all(|c| c.is_ascii_hexdigit()))
    {
        return Err("OM_GATEWAY_CLIENT_TICKETS holds digests (64 hex), not raw tickets".into());
    }
    if let Ok(n) = std::env::var("OM_GATEWAY_CLIENT_RATE") {
        config.client_streams_per_minute = n.parse()?;
    }
    if let Ok(n) = std::env::var("OM_GATEWAY_CLIENT_CONCURRENT") {
        config.client_streams_per_ip = n.parse()?;
    }
    config.trust_forwarded_for = matches!(
        std::env::var("OM_GATEWAY_TRUST_FORWARDED_FOR").as_deref(),
        Ok("1" | "true")
    );
    let gateway = Gateway::new(config);
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!(addr = %listener.local_addr()?, "om-gateway listening");
    axum::serve(
        listener,
        gateway
            .router()
            .into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    Ok(())
}
