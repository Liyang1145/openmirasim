//! OpenMirasim Tauri v2 shell (desktop and Android).
//!
//! Provides native notifications, token storage (OS keychain on desktops, app-private
//! storage on phones), multi-server profiles and gateway tunnels around the shared
//! `apps/web` workbench. Desktops also get the system tray and the local server.

pub mod local_server;
pub mod profiles;

use local_server::{LocalServer, LocalServerInfo};
use profiles::{
    ServerProfile, delete_token_from_keychain, load_profiles, load_token_from_keychain,
    remove_profile, save_token_in_keychain, upsert_profile,
};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};
#[cfg(desktop)]
use tauri::WindowEvent;
#[cfg(desktop)]
use tauri::menu::{Menu, MenuItem};
#[cfg(desktop)]
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};
use tauri_plugin_notification::NotificationExt;

#[cfg(desktop)]
const TRAY_ID: &str = "openmirasim-tray";
const MAX_NOTIFICATION_TITLE_CHARS: usize = 120;
const MAX_NOTIFICATION_BODY_CHARS: usize = 512;
const NOTIFY_WINDOW: Duration = Duration::from_secs(10);
const MAX_NOTIFICATIONS_PER_WINDOW: usize = 10;

static NOTIFY_TIMESTAMPS: Mutex<VecDeque<Instant>> = Mutex::new(VecDeque::new());

fn profiles_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|e| format!("failed to resolve app config dir: {e}"))?;
    Ok(dir.join("profiles.json"))
}

fn sanitize_notification_text(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_string()
}

fn allow_notification_now() -> bool {
    let now = Instant::now();
    let mut queue = NOTIFY_TIMESTAMPS.lock().unwrap_or_else(|e| e.into_inner());
    while let Some(&front) = queue.front() {
        if now.duration_since(front) >= NOTIFY_WINDOW {
            queue.pop_front();
        } else {
            break;
        }
    }
    if queue.len() >= MAX_NOTIFICATIONS_PER_WINDOW {
        return false;
    }
    queue.push_back(now);
    true
}

#[tauri::command]
async fn list_server_profiles(app: AppHandle) -> Result<Vec<ServerProfile>, String> {
    let path = profiles_path(&app)?;
    tauri::async_runtime::spawn_blocking(move || load_profiles(&path))
        .await
        .map_err(|e| format!("load profiles task failed: {e}"))
}

#[tauri::command]
async fn save_server_profile(
    app: AppHandle,
    profile: ServerProfile,
) -> Result<Vec<ServerProfile>, String> {
    let path = profiles_path(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let (list, evicted) = upsert_profile(&path, profile)?;
        for old_id in evicted {
            if old_id != local_server::LOCAL_PROFILE_ID {
                let _ = delete_token_from_keychain(&old_id);
            }
        }
        Ok::<_, String>(list)
    })
    .await
    .map_err(|e| format!("save profile task failed: {e}"))?
}

#[tauri::command]
async fn delete_server_profile(
    app: AppHandle,
    profile_id: String,
) -> Result<Vec<ServerProfile>, String> {
    let path = profiles_path(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        // The local server's Owner token is only ever shown once: removing its entry from
        // the list keeps the token, and the next start lists it again.
        if profile_id != local_server::LOCAL_PROFILE_ID {
            delete_token_from_keychain(&profile_id)?;
        }
        remove_profile(&path, &profile_id)
    })
    .await
    .map_err(|e| format!("delete profile task failed: {e}"))?
}

#[tauri::command]
async fn save_profile_token(profile_id: String, token: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || save_token_in_keychain(&profile_id, &token))
        .await
        .map_err(|e| format!("save token task failed: {e}"))?
}

#[tauri::command]
async fn load_profile_token(profile_id: String) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || load_token_from_keychain(&profile_id))
        .await
        .map_err(|e| format!("load token task failed: {e}"))?
}

#[tauri::command]
async fn delete_profile_token(profile_id: String) -> Result<(), String> {
    if profile_id == local_server::LOCAL_PROFILE_ID {
        return Err("cannot delete the local server owner token".into());
    }
    tauri::async_runtime::spawn_blocking(move || delete_token_from_keychain(&profile_id))
        .await
        .map_err(|e| format!("delete token task failed: {e}"))?
}

/// Starts (or returns) the local om-server this shell supervises. On its first start the
/// Owner token goes straight into the keychain under the `local` profile.
#[tauri::command]
async fn start_local_server(app: AppHandle) -> Result<LocalServerInfo, String> {
    if cfg!(mobile) {
        return Err("本机服务端只在桌面端提供；手机请用连接码经网关连接".into());
    }
    let root = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("failed to resolve app data dir: {e}"))?;
    let profiles = profiles_path(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let server = app.state::<LocalServer>();
        let info = server.start(&root, |token| {
            save_token_in_keychain(local_server::LOCAL_PROFILE_ID, token)
        })?;
        // The port changes between launches; the profile always points at the live one.
        let (_, evicted) = upsert_profile(
            &profiles,
            ServerProfile {
                id: info.profile_id.clone(),
                name: "本机".into(),
                server_url: info.server_url.clone(),
                last_used_at: now_ms(),
            },
        )?;
        for old_id in evicted {
            if old_id != local_server::LOCAL_PROFILE_ID {
                let _ = delete_token_from_keychain(&old_id);
            }
        }
        Ok(info)
    })
    .await
    .map_err(|e| format!("start local server task failed: {e}"))?
}

/// Gateway tunnels opened in this run: connection code -> local URL.
#[derive(Default)]
struct Tunnels(Mutex<std::collections::HashMap<String, String>>);

/// Opens (or reuses) a local port that tunnels, end-to-end encrypted, to the server a
/// gateway connection code names, and returns its `http://127.0.0.1:…` URL.
#[tauri::command]
async fn open_gateway(app: AppHandle, code: String) -> Result<String, String> {
    let code = code.trim().to_string();
    let existing = {
        let tunnels = app.state::<Tunnels>();
        let map = tunnels.0.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&code).cloned()
    };
    if let Some(url) = existing {
        return Ok(url);
    }
    let parsed = om_tunnel::ConnectCode::decode(&code)?;
    // Fail now, with a clear message, if the server cannot be reached.
    om_tunnel::dial(&parsed)
        .await
        .map_err(|e| format!("无法经网关连接到服务器：{e}"))?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("cannot open a local tunnel port: {e}"))?;
    let url = format!(
        "http://{}",
        listener.local_addr().map_err(|e| e.to_string())?
    );
    tauri::async_runtime::spawn(async move {
        if let Err(e) = om_tunnel::serve_client(parsed, listener).await {
            eprintln!("gateway tunnel stopped: {e}");
        }
    });
    app.state::<Tunnels>()
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(code, url.clone());
    Ok(url)
}

#[tauri::command]
fn local_server_status(app: AppHandle) -> Option<LocalServerInfo> {
    app.state::<LocalServer>().status()
}

#[tauri::command]
async fn stop_local_server(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || app.state::<LocalServer>().stop())
        .await
        .map_err(|e| format!("stop local server task failed: {e}"))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[tauri::command]
fn send_native_notification(app: AppHandle, title: String, body: String) -> Result<(), String> {
    if !allow_notification_now() {
        return Ok(());
    }
    let clean_title = sanitize_notification_text(&title, MAX_NOTIFICATION_TITLE_CHARS);
    let clean_body = sanitize_notification_text(&body, MAX_NOTIFICATION_BODY_CHARS);
    if clean_title.is_empty() && clean_body.is_empty() {
        return Ok(());
    }
    app.notification()
        .builder()
        .title(&clean_title)
        .body(&clean_body)
        .show()
        .map_err(|e| format!("failed to send native notification: {e}"))
}

#[tauri::command]
fn update_tray_badge(app: AppHandle, pending_approvals: u32) -> Result<(), String> {
    // Phones have no tray; the count shows in the app itself.
    #[cfg(mobile)]
    let _ = (app, pending_approvals);
    #[cfg(desktop)]
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let tooltip = if pending_approvals > 0 {
            format!("OpenMirasim Workbench — {pending_approvals} 项待审批")
        } else {
            "OpenMirasim Workbench".to_string()
        };
        let _ = tray.set_tooltip(Some(&tooltip));
    }
    Ok(())
}

#[cfg(desktop)]
fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

#[cfg(desktop)]
fn build_tray(app: &mut tauri::App) -> tauri::Result<()> {
    let show_i = MenuItem::with_id(app, "show", "打开工作台", true, None::<&str>)?;
    let hide_i = MenuItem::with_id(app, "hide", "隐藏到系统托盘", true, None::<&str>)?;
    let quit_i = MenuItem::with_id(app, "quit", "退出 OpenMirasim", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show_i, &hide_i, &quit_i])?;

    let mut tray = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("OpenMirasim Workbench")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_main_window(app),
            "hide" => {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.hide();
                }
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    let _ = tray.build(app)?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(LocalServer::default())
        .manage(Tunnels::default())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            if let Ok(dir) = app.path().app_data_dir() {
                profiles::init_secret_store(&dir);
            }
            #[cfg(desktop)]
            build_tray(app)?;
            Ok(())
        })
        .on_window_event(|_window, _event| {
            // Keep app resident in system tray on close request so approval notifications keep arriving.
            #[cfg(desktop)]
            if let WindowEvent::CloseRequested { api, .. } = _event {
                api.prevent_close();
                let _ = _window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            list_server_profiles,
            save_server_profile,
            delete_server_profile,
            save_profile_token,
            load_profile_token,
            delete_profile_token,
            send_native_notification,
            update_tray_badge,
            start_local_server,
            local_server_status,
            stop_local_server,
            open_gateway,
        ])
        .build(tauri::generate_context!())
        .expect("error while building OpenMirasim desktop shell")
        .run(|app, event| {
            // Quitting the shell stops the server it started.
            if let tauri::RunEvent::Exit = event {
                app.state::<LocalServer>().stop();
            }
        });
}
