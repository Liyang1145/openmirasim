//! A local `om-server` the desktop shell starts and watches (RFC: client connectivity,
//! phase 1).
//!
//! The server runs as a child process, not inside the shell: a crash does not take the
//! window down, it upgrades on its own, and the same binary runs headless servers.
//!
//! - It binds `127.0.0.1:0` and prints one `OM_READY {json}` line with the address the
//!   system gave it (`OM_ANNOUNCE_READY=1`).
//! - On a new database it writes the first Owner's device token to a `0600` file
//!   (`OM_BOOTSTRAP_TOKEN_FILE`); the shell moves it into the OS keychain and deletes the
//!   file, so nobody ever types or sees the token.
//! - Its data lives under the app's data directory.
//! - On exit the shell asks it to stop (SIGTERM on Unix) and kills it if it lingers.

use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Profile id (and keychain entry) of the local server.
pub const LOCAL_PROFILE_ID: &str = "local";
/// The client-facing API version this shell speaks (`/healthz` `api`).
pub const SUPPORTED_API: u32 = 1;
const READY_TIMEOUT: Duration = Duration::from_secs(45);
const STOP_GRACE: Duration = Duration::from_secs(5);

/// The `OM_READY` line's payload.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Ready {
    pub addr: String,
    pub version: String,
    pub api: u32,
}

/// What the web UI gets back.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalServerInfo {
    pub profile_id: String,
    pub server_url: String,
    pub version: String,
    pub api: u32,
    /// The server speaks an API version this shell does not.
    pub needs_upgrade: bool,
}

/// Reads an `OM_READY {json}` line; anything else is a log line.
pub fn parse_ready_line(line: &str) -> Option<Ready> {
    let json = line.trim().strip_prefix("OM_READY ")?;
    serde_json::from_str(json).ok()
}

/// The `om-server` next to the shell's own executable (where Tauri puts an `externalBin`),
/// or `OM_SERVER_BIN` during development.
pub fn server_binary() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("OM_SERVER_BIN").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let exe = std::env::current_exe().ok()?;
    let candidate = exe
        .parent()?
        .join(format!("om-server{}", std::env::consts::EXE_SUFFIX));
    candidate.is_file().then_some(candidate)
}

struct Running {
    child: Child,
    info: LocalServerInfo,
}

/// The local server's process, if it runs.
#[derive(Default)]
pub struct LocalServer {
    running: Mutex<Option<Running>>,
}

impl LocalServer {
    /// Starts the server (or returns the one already running) and, on its first start,
    /// moves its Owner token into the keychain under [`LOCAL_PROFILE_ID`].
    pub fn start(
        &self,
        data_root: &Path,
        save_token: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<LocalServerInfo, String> {
        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = running.as_mut() {
            match r.child.try_wait() {
                Ok(None) => return Ok(r.info.clone()),
                // It exited: start a new one below.
                _ => *running = None,
            }
        }
        let binary = server_binary().ok_or_else(|| {
            "this build has no bundled om-server (set OM_SERVER_BIN during development)".to_string()
        })?;
        let data_dir = data_root.join("server");
        create_private_dir(&data_dir)?;
        let token_file = data_root.join("owner.token");
        // Clear any leftover bootstrap token file before a brand-new database initializes
        // so `om-server`'s exclusive `create_new` write cannot fail.
        if !data_dir.join("openmirasim.db").exists() {
            let _ = std::fs::remove_file(&token_file);
        }

        let mut cmd = Command::new(&binary);
        cmd.env("OM_BIND", "127.0.0.1:0")
            .env("OM_ANNOUNCE_READY", "1")
            .env("OM_DATA_DIR", &data_dir)
            .env("OM_BOOTSTRAP_TOKEN_FILE", &token_file)
            // A loopback server may run agents without bubblewrap (macOS, Windows, or a
            // Linux without it); sessions still pick bwrap where it works.
            .env("OM_ALLOW_DIRECT_SANDBOX", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        #[cfg(debug_assertions)]
        if std::env::var_os("OM_CORS_ORIGIN").is_none() {
            cmd.env("OM_CORS_ORIGIN", "http://127.0.0.1:5173");
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to start {}: {e}", binary.display()))?;

        // Drain stdout for the life of the process (a full pipe would stall the server),
        // handing the OM_READY line over once.
        let stdout = child.stdout.take().expect("stdout is piped");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut tx = Some(tx);
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Some(ready) = parse_ready_line(&line) {
                    if let Some(tx) = tx.take() {
                        let _ = tx.send(ready);
                    }
                } else {
                    println!("[om-server] {line}");
                }
            }
        });
        let ready = match wait_ready(&rx, &mut child) {
            Ok(r) => r,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };

        if let Ok(token) = std::fs::read_to_string(&token_file) {
            // Only remove the 0600 bootstrap token file AFTER the keychain write succeeds;
            // deleting it on transient keychain failure would permanently lock out the owner.
            save_token(token.trim())?;
            let _ = std::fs::remove_file(&token_file);
        }

        let info = LocalServerInfo {
            profile_id: LOCAL_PROFILE_ID.into(),
            server_url: format!("http://{}", ready.addr),
            version: ready.version,
            api: ready.api,
            needs_upgrade: ready.api != SUPPORTED_API,
        };
        *running = Some(Running {
            child,
            info: info.clone(),
        });
        Ok(info)
    }

    /// The running server, if any.
    pub fn status(&self) -> Option<LocalServerInfo> {
        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        match running.as_mut().map(|r| r.child.try_wait()) {
            Some(Ok(None)) => running.as_ref().map(|r| r.info.clone()),
            Some(_) => {
                *running = None;
                None
            }
            None => None,
        }
    }

    /// Asks the server to shut down cleanly, then kills it after a grace period.
    pub fn stop(&self) {
        let Some(mut r) = self
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        else {
            return;
        };
        #[cfg(unix)]
        {
            let _ = Command::new("kill")
                .arg("-TERM")
                .arg(r.child.id().to_string())
                .status();
            let deadline = Instant::now() + STOP_GRACE;
            while Instant::now() < deadline {
                if matches!(r.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        let _ = r.child.kill();
        let _ = r.child.wait();
    }
}

fn wait_ready(rx: &mpsc::Receiver<Ready>, child: &mut Child) -> Result<Ready, String> {
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(ready) => return Ok(ready),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(Some(status)) = child.try_wait() {
                    return Err(format!("om-server exited before it was ready ({status})"));
                }
                if Instant::now() >= deadline {
                    return Err("om-server did not become ready in time".into());
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("om-server closed its output before it was ready".into());
            }
        }
    }
}

fn create_private_dir(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| format!("create {} failed: {e}", dir.display()))
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {} failed: {e}", dir.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_the_ready_line() {
        assert_eq!(
            parse_ready_line(r#"OM_READY {"addr":"127.0.0.1:38877","version":"0.1.0","api":1}"#),
            Some(Ready {
                addr: "127.0.0.1:38877".into(),
                version: "0.1.0".into(),
                api: 1,
            })
        );
        assert_eq!(
            parse_ready_line("2026-11-30 INFO om-server listening"),
            None
        );
        assert_eq!(parse_ready_line("OM_READY not json"), None);
    }

    /// Runs a stand-in server script: prints a log line, the ready line, writes the
    /// token file and stays up until stopped.
    #[cfg(unix)]
    #[test]
    fn starts_moves_the_token_and_stops() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-om-server");
        std::fs::write(
            &script,
            "#!/bin/sh\necho 'starting'\nprintf 'omt_secret\\n' > \"$OM_BOOTSTRAP_TOKEN_FILE\"\necho 'OM_READY {\"addr\":\"127.0.0.1:41234\",\"version\":\"9.9.9\",\"api\":1}'\nexec sleep 30\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: tests in this module are the only readers of OM_SERVER_BIN.
        unsafe { std::env::set_var("OM_SERVER_BIN", &script) };

        let server = LocalServer::default();
        let saved = Mutex::new(None);
        let info = server
            .start(dir.path(), |t| {
                *saved.lock().unwrap() = Some(t.to_string());
                Ok(())
            })
            .unwrap();
        assert_eq!(info.server_url, "http://127.0.0.1:41234");
        assert_eq!(info.profile_id, LOCAL_PROFILE_ID);
        assert!(!info.needs_upgrade);
        assert_eq!(saved.lock().unwrap().as_deref(), Some("omt_secret"));
        assert!(
            !dir.path().join("owner.token").exists(),
            "token file removed"
        );
        assert!(dir.path().join("server").is_dir());
        // A second start returns the running one.
        let again = server
            .start(dir.path(), |_| panic!("no new token"))
            .unwrap();
        assert_eq!(again.server_url, info.server_url);
        assert!(server.status().is_some());
        server.stop();
        assert!(server.status().is_none());
        unsafe { std::env::remove_var("OM_SERVER_BIN") };
    }
}
