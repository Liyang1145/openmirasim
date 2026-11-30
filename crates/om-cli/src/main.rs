//! OpenMirasim CLI / scriptable `ctl` control plane / Ratatui `tui` client.

mod acp_bridge;
mod ctl;
mod tui;

use clap::{Parser, Subcommand};
use serde_json::json;
use std::process::ExitCode;

#[derive(Debug, Parser)]
#[command(
    name = "om-cli",
    version = om_core::crate_version(),
    about = "OpenMirasim control plane, terminal dashboard, and shared assistant ACP bridge"
)]
struct Cli {
    #[command(subcommand)]
    command: TopCommand,
}

#[derive(Debug, Subcommand)]
enum TopCommand {
    /// Scriptable pure-JSON control plane for `om-server`.
    Ctl(Box<ctl::CtlArgs>),
    /// Use a shared OpenMirasim assistant over ACP v1 stdio (OM_AGENT_SHARE_TOKEN).
    Acp(acp_bridge::AcpArgs),
    /// Interactive Ratatui multi-session dashboard with direct `/ws/pty` terminal attach.
    Tui(tui::TuiArgs),
    /// Reach a server through its private gateway: opens a local port that tunnels to it
    /// (end-to-end encrypted), for `om ctl`, `om tui` or a browser on this machine.
    Tunnel(TunnelArgs),
}

#[derive(Debug, clap::Args)]
struct TunnelArgs {
    /// The server's connection code (`omc1.…`).
    #[arg(env = "OM_CONNECT_CODE")]
    code: String,
    /// Local address to listen on.
    #[arg(long, default_value = "127.0.0.1:4941")]
    listen: std::net::SocketAddr,
}

async fn tunnel(args: TunnelArgs) -> Result<(), String> {
    let code = om_tunnel::ConnectCode::decode(&args.code)?;
    if !args.listen.ip().is_loopback() {
        return Err("--listen must be a loopback address: the tunnel carries your session".into());
    }
    // Fail early if the server is not reachable.
    om_tunnel::dial(&code)
        .await
        .map_err(|e| format!("cannot reach {} through {}: {e}", code.host, code.gateway))?;
    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .map_err(|e| format!("cannot listen on {}: {e}", args.listen))?;
    eprintln!(
        "tunnel to {} open: http://{}  (Ctrl-C to close)",
        code.host,
        listener.local_addr().map_err(|e| e.to_string())?
    );
    tokio::select! {
        r = om_tunnel::serve_client(code, listener) => r.map_err(|e| e.to_string()),
        _ = tokio::signal::ctrl_c() => Ok(()),
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        TopCommand::Acp(args) => match acp_bridge::run(args).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("om-cli acp: {err}");
                ExitCode::FAILURE
            }
        },
        TopCommand::Ctl(args) => {
            let pretty = args.pretty;
            match ctl::run(*args).await {
                Ok(val) => {
                    let rendered = if pretty {
                        serde_json::to_string_pretty(&val)
                    } else {
                        serde_json::to_string(&val)
                    };
                    match rendered {
                        Ok(s) => {
                            println!("{s}");
                            ExitCode::SUCCESS
                        }
                        Err(e) => {
                            eprintln!("{}", json!({ "error": e.to_string() }));
                            ExitCode::FAILURE
                        }
                    }
                }
                Err(err) => {
                    let out = json!({
                        "error": err.message,
                        "status": err.status,
                        "detail": err.body,
                    });
                    eprintln!("{out}");
                    ExitCode::FAILURE
                }
            }
        }
        TopCommand::Tunnel(args) => match tunnel(args).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("om-cli tunnel: {err}");
                ExitCode::FAILURE
            }
        },
        TopCommand::Tui(args) => match tui::run(args).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("om-cli tui error: {err}");
                ExitCode::FAILURE
            }
        },
    }
}
