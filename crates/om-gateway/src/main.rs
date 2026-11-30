//! `om-gateway` binary.
//!
//! Environment:
//! - `OM_GATEWAY_BIND`: listen address (default `127.0.0.1:4950`; put a TLS terminator
//!   in front, or bind publicly only for testing)
//! - `OM_GATEWAY_HOST_SECRETS`: comma-separated SHA-256 hex digests of the registration
//!   secrets servers may use (`om-gateway digest <secret>` prints one)
//! - `OM_GATEWAY_MAX_STREAMS`: streams per server at once (default 256)
//!
//! `om-gateway new-secret` prints a fresh secret and its digest.

use om_gateway::{Gateway, GatewayConfig};
use std::net::SocketAddr;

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
    let gateway = Gateway::new(config);
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!(addr = %listener.local_addr()?, "om-gateway listening");
    axum::serve(listener, gateway.router())
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
