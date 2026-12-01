//! OpenMirasim Tauri v2 shell (desktop and Android).
//!
//! Provides native notifications, token storage (OS keychain on desktops, app-private
//! storage on phones), multi-server profiles and gateway tunnels around the shared
//! `apps/web` workbench. Desktops also get the system tray, window chrome integration,
//! and the local server.

pub mod local_server;
pub mod profiles;
pub mod window_chrome;

use local_server::{
    LocalServer, LocalServerConfigPublic, LocalServerInfo, LocalServerLaunchOptions,
    SaveLocalServerConfigInput,
};
use profiles::{
    ServerProfile, delete_token_from_keychain, load_profiles, load_token_from_keychain,
    remove_profile, save_token_in_keychain, upsert_profile,
};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, WebviewWindow};
use tauri_plugin_notification::NotificationExt;
use window_chrome::{DesktopCapabilities, WindowChromeState};

#[cfg(desktop)]
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
#[cfg(desktop)]
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
#[cfg(desktop)]
use tauri::{Emitter, UserAttentionType, WindowEvent};

#[cfg(desktop)]
const TRAY_ID: &str = "openmirasim-tray";
const MAX_NOTIFICATION_TITLE_CHARS: usize = 120;
const MAX_NOTIFICATION_BODY_CHARS: usize = 512;
#[cfg(any(desktop, test))]
const MAX_NOTIFICATION_ROUTE_CHARS: usize = 512;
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

fn local_server_config_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|e| format!("failed to resolve app config dir: {e}"))?;
    Ok(dir.join("local-server-config.json"))
}

fn build_launch_options(app: &AppHandle, config_path: &Path) -> LocalServerLaunchOptions {
    let config = local_server::load_config(config_path);
    let gateway_secret = load_token_from_keychain(local_server::GATEWAY_SECRET_KEYCHAIN_ID)
        .ok()
        .flatten();
    let res_dir = app.path().resource_dir().ok();
    let static_dir = local_server::resolve_bundled_web_dir(res_dir.as_deref());
    LocalServerLaunchOptions {
        config,
        gateway_secret,
        static_dir,
    }
}

fn sanitize_notification_text(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(any(desktop, test))]
fn sanitize_notification_route(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_NOTIFICATION_ROUTE_CHARS {
        return None;
    }
    Some(trimmed.to_string())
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

fn upsert_local_profile(profiles: &Path, info: &LocalServerInfo) -> Result<(), String> {
    // The port changes between launches; the profile always points at the live one.
    let (_, evicted) = upsert_profile(
        profiles,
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
    Ok(())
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
    if profile_id == local_server::LOCAL_PROFILE_ID
        || profile_id == local_server::GATEWAY_SECRET_KEYCHAIN_ID
    {
        return Err("cannot delete the local server managed secret".into());
    }
    tauri::async_runtime::spawn_blocking(move || delete_token_from_keychain(&profile_id))
        .await
        .map_err(|e| format!("delete token task failed: {e}"))?
}

#[tauri::command]
async fn get_local_server_config(app: AppHandle) -> Result<LocalServerConfigPublic, String> {
    let cfg_path = local_server_config_path(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = local_server::load_config(&cfg_path);
        let has_secret = load_token_from_keychain(local_server::GATEWAY_SECRET_KEYCHAIN_ID)
            .ok()
            .flatten()
            .is_some_and(|s| !s.trim().is_empty());
        cfg.to_public(has_secret)
    })
    .await
    .map_err(|e| format!("load local server config task failed: {e}"))
}

#[tauri::command]
async fn save_local_server_config(
    app: AppHandle,
    input: SaveLocalServerConfigInput,
) -> Result<LocalServerConfigPublic, String> {
    if cfg!(mobile) {
        return Err("本机服务端设置仅在桌面端支持".into());
    }
    let cfg_path = local_server_config_path(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let (cfg, secret, clear_secret) = input.into_config()?;
        local_server::save_config(&cfg_path, &cfg)?;
        if clear_secret {
            let _ = delete_token_from_keychain(local_server::GATEWAY_SECRET_KEYCHAIN_ID);
        } else if let Some(sec) = secret {
            save_token_in_keychain(local_server::GATEWAY_SECRET_KEYCHAIN_ID, &sec)?;
        }
        let has_secret = load_token_from_keychain(local_server::GATEWAY_SECRET_KEYCHAIN_ID)
            .ok()
            .flatten()
            .is_some_and(|s| !s.trim().is_empty());
        Ok(cfg.to_public(has_secret))
    })
    .await
    .map_err(|e| format!("save local server config task failed: {e}"))?
}

#[tauri::command]
fn get_local_server_lan_urls(port: u16) -> Vec<String> {
    local_server::format_lan_urls(port)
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
    let cfg_path = local_server_config_path(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let opts = build_launch_options(&app, &cfg_path);
        let server = app.state::<LocalServer>();
        let info = server.start_with_options(&root, &opts, |token| {
            save_token_in_keychain(local_server::LOCAL_PROFILE_ID, token)
        })?;
        upsert_local_profile(&profiles, &info)?;
        #[cfg(desktop)]
        let _ = app.emit("om://local-server-changed", &info);
        Ok(info)
    })
    .await
    .map_err(|e| format!("start local server task failed: {e}"))?
}

/// Stops any running local om-server and starts a fresh instance with the saved config.
#[tauri::command]
async fn restart_local_server(app: AppHandle) -> Result<LocalServerInfo, String> {
    if cfg!(mobile) {
        return Err("本机服务端只在桌面端提供；手机请用连接码经网关连接".into());
    }
    let root = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("failed to resolve app data dir: {e}"))?;
    let profiles = profiles_path(&app)?;
    let cfg_path = local_server_config_path(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let opts = build_launch_options(&app, &cfg_path);
        let server = app.state::<LocalServer>();
        let info = server.restart_with_options(&root, &opts, |token| {
            save_token_in_keychain(local_server::LOCAL_PROFILE_ID, token)
        })?;
        upsert_local_profile(&profiles, &info)?;
        #[cfg(desktop)]
        let _ = app.emit("om://local-server-changed", &info);
        Ok(info)
    })
    .await
    .map_err(|e| format!("restart local server task failed: {e}"))?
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
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<LocalServer>().stop();
        #[cfg(desktop)]
        let _ = app.emit("om://local-server-changed", Option::<LocalServerInfo>::None);
    })
    .await
    .map_err(|e| format!("stop local server task failed: {e}"))
}

#[tauri::command]
fn read_local_server_logs(app: AppHandle, limit: Option<usize>) -> Result<Vec<String>, String> {
    let count = limit.unwrap_or(local_server::MAX_LOG_LINES);
    Ok(app.state::<LocalServer>().read_logs(count))
}

#[tauri::command]
fn open_local_data_dir(app: AppHandle) -> Result<(), String> {
    #[cfg(desktop)]
    {
        let root = app
            .path()
            .app_data_dir()
            .map_err(|e| format!("failed to resolve app data dir: {e}"))?;
        let dir = local_server::ensure_server_data_dir(&root)?;
        open_directory_in_shell(&dir)
    }
    #[cfg(mobile)]
    {
        let _ = app;
        Err("本机数据目录仅在桌面端支持打开".into())
    }
}

#[cfg(desktop)]
fn open_directory_in_shell(dir: &Path) -> Result<(), String> {
    let program = if cfg!(target_os = "windows") {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(program)
        .arg(dir)
        .spawn()
        .map_err(|e| format!("failed to open {}: {e}", dir.display()))?;
    Ok(())
}

#[tauri::command]
fn window_minimize(window: WebviewWindow) -> Result<(), String> {
    #[cfg(desktop)]
    {
        window
            .minimize()
            .map_err(|e| format!("failed to minimize window: {e}"))
    }
    #[cfg(mobile)]
    {
        let _ = window;
        Ok(())
    }
}

#[tauri::command]
fn window_toggle_maximize(window: WebviewWindow) -> Result<bool, String> {
    #[cfg(desktop)]
    {
        let maximized = window
            .is_maximized()
            .map_err(|e| format!("failed to query maximized state: {e}"))?;
        if maximized {
            window
                .unmaximize()
                .map_err(|e| format!("failed to unmaximize window: {e}"))?;
            Ok(false)
        } else {
            window
                .maximize()
                .map_err(|e| format!("failed to maximize window: {e}"))?;
            Ok(true)
        }
    }
    #[cfg(mobile)]
    {
        let _ = window;
        Ok(false)
    }
}

#[tauri::command]
fn window_is_maximized(window: WebviewWindow) -> Result<bool, String> {
    #[cfg(desktop)]
    {
        window
            .is_maximized()
            .map_err(|e| format!("failed to query maximized state: {e}"))
    }
    #[cfg(mobile)]
    {
        let _ = window;
        Ok(false)
    }
}

#[tauri::command]
fn window_close_or_hide(app: AppHandle, window: WebviewWindow) -> Result<(), String> {
    #[cfg(desktop)]
    {
        let hide = app.state::<WindowChromeState>().close_to_tray();
        if hide {
            window
                .hide()
                .map_err(|e| format!("failed to hide window to tray: {e}"))
        } else {
            app.state::<LocalServer>().stop();
            app.exit(0);
            Ok(())
        }
    }
    #[cfg(mobile)]
    {
        let _ = (app, window);
        Ok(())
    }
}

#[tauri::command]
fn window_start_dragging(window: WebviewWindow) -> Result<(), String> {
    #[cfg(desktop)]
    {
        window
            .start_dragging()
            .map_err(|e| format!("failed to start window dragging: {e}"))
    }
    #[cfg(mobile)]
    {
        let _ = window;
        Ok(())
    }
}

#[tauri::command]
fn set_window_theme(window: WebviewWindow, theme: String) -> Result<(), String> {
    window_chrome::apply_theme(&window, &theme)
}

#[tauri::command]
fn get_desktop_capabilities(app: AppHandle) -> Result<DesktopCapabilities, String> {
    Ok(app.state::<WindowChromeState>().capabilities())
}

#[tauri::command]
fn set_close_behavior(app: AppHandle, hide_to_tray: bool) -> Result<(), String> {
    let chrome = app.state::<WindowChromeState>();
    chrome.set_close_to_tray(hide_to_tray);
    Ok(())
}

#[tauri::command]
fn quit_app(app: AppHandle) -> Result<(), String> {
    app.state::<LocalServer>().stop();
    app.exit(0);
    Ok(())
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[tauri::command]
fn send_native_notification(
    app: AppHandle,
    title: String,
    body: String,
    route: Option<String>,
) -> Result<(), String> {
    if !allow_notification_now() {
        return Ok(());
    }
    let clean_title = sanitize_notification_text(&title, MAX_NOTIFICATION_TITLE_CHARS);
    let clean_body = sanitize_notification_text(&body, MAX_NOTIFICATION_BODY_CHARS);
    if clean_title.is_empty() && clean_body.is_empty() {
        return Ok(());
    }
    #[cfg(desktop)]
    if let Some(clean_route) = sanitize_notification_route(route.as_deref()) {
        let chrome = app.state::<WindowChromeState>();
        chrome.set_last_notification_route(Some(clean_route));
    }
    #[cfg(mobile)]
    let _ = route;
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
    {
        if let Some(tray) = app.tray_by_id(TRAY_ID) {
            let tooltip = if pending_approvals > 0 {
                format!("OpenMirasim Workbench — {pending_approvals} 项待审批")
            } else {
                "OpenMirasim Workbench".to_string()
            };
            let _ = tray.set_tooltip(Some(&tooltip));
            if let Ok(menu) = build_tray_menu(&app, pending_approvals) {
                let _ = tray.set_menu(Some(menu));
            }
        }
        if pending_approvals > 0 {
            notify_unfocused_window(&app);
        }
    }
    Ok(())
}

#[cfg(desktop)]
fn notify_unfocused_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    if !window.is_focused().unwrap_or(true) {
        let _ = window.request_user_attention(Some(UserAttentionType::Informational));
    }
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
fn open_pending_approvals(app: &AppHandle) {
    show_main_window(app);
    let chrome = app.state::<WindowChromeState>();
    let route = chrome
        .take_last_notification_route()
        .unwrap_or_else(|| "/home?filter=actionable".to_string());
    let _ = app.emit("om://navigate", route);
}

#[cfg(desktop)]
fn build_tray_menu(app: &AppHandle, pending_approvals: u32) -> tauri::Result<Menu<tauri::Wry>> {
    let label = if pending_approvals > 0 {
        format!("查看待审批 ({pending_approvals})")
    } else {
        "查看待审批".to_string()
    };
    let approvals_i = MenuItem::with_id(app, "approvals", label, true, None::<&str>)?;
    let show_i = MenuItem::with_id(app, "show", "打开 OpenMirasim", true, None::<&str>)?;
    let hide_i = MenuItem::with_id(app, "hide", "隐藏到系统托盘", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let quit_i = MenuItem::with_id(app, "quit", "退出 OpenMirasim", true, None::<&str>)?;
    Menu::with_items(app, &[&approvals_i, &show_i, &hide_i, &sep, &quit_i])
}

#[cfg(desktop)]
fn build_tray(app: &mut tauri::App) -> tauri::Result<()> {
    let menu = build_tray_menu(app.handle(), 0)?;

    let mut tray = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("OpenMirasim Workbench")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "approvals" => open_pending_approvals(app),
            "show" => show_main_window(app),
            "hide" => {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.hide();
                }
            }
            "quit" => {
                app.state::<LocalServer>().stop();
                app.exit(0);
            }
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
        .manage(WindowChromeState::default())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            if let Ok(dir) = app.path().app_data_dir() {
                profiles::init_secret_store(&dir);
            }
            #[cfg(desktop)]
            {
                if let Some(window) = app.get_webview_window("main") {
                    let caps = window_chrome::configure_window(&window);
                    let chrome = app.state::<WindowChromeState>();
                    chrome.record_window_setup(&caps);
                }
                build_tray(app)?;
                if local_server::server_binary().is_some()
                    && let Ok(cfg_path) = local_server_config_path(app.handle())
                    && local_server::load_config(&cfg_path).auto_start
                    && let Ok(root) = app.path().app_data_dir()
                    && let Ok(profiles) = profiles_path(app.handle())
                {
                    let handle = app.handle().clone();
                    std::thread::spawn(move || {
                        let opts = build_launch_options(&handle, &cfg_path);
                        let server = handle.state::<LocalServer>();
                        match server.start_with_options(&root, &opts, |token| {
                            save_token_in_keychain(local_server::LOCAL_PROFILE_ID, token)
                        }) {
                            Ok(info) => {
                                let _ = upsert_local_profile(&profiles, &info);
                                let _ = handle.emit("om://local-server-changed", &info);
                            }
                            Err(err) => {
                                eprintln!("[om-server] auto-start failed: {err}");
                            }
                        }
                    });
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // Respect close-to-tray on desktop so approval notifications keep arriving.
            #[cfg(desktop)]
            if let WindowEvent::CloseRequested { api, .. } = event {
                let hide = window.state::<WindowChromeState>().close_to_tray();
                if hide {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
            #[cfg(mobile)]
            let _ = (window, event);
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
            get_local_server_config,
            save_local_server_config,
            get_local_server_lan_urls,
            start_local_server,
            restart_local_server,
            local_server_status,
            stop_local_server,
            read_local_server_logs,
            open_local_data_dir,
            open_gateway,
            window_minimize,
            window_toggle_maximize,
            window_is_maximized,
            window_close_or_hide,
            window_start_dragging,
            set_window_theme,
            get_desktop_capabilities,
            set_close_behavior,
            quit_app,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_notification_routes() {
        assert_eq!(sanitize_notification_route(None), None);
        assert_eq!(sanitize_notification_route(Some("   ")), None);
        assert_eq!(sanitize_notification_route(Some("/chat/1\n")), None);
        let ok = sanitize_notification_route(Some("  /chat/s1?approval=a1  "));
        assert_eq!(ok.as_deref(), Some("/chat/s1?approval=a1"));
    }
}
