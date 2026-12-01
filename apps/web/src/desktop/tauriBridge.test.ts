import { afterEach, describe, expect, it, vi } from "vitest";
import {
  getDesktopCapabilities,
  getLocalServerConfig,
  getLocalServerLanUrls,
  getLocalServerStatus,
  openLocalDataDir,
  quitApp,
  readLocalServerLogs,
  restartLocalServer,
  saveLocalServerConfig,
  sendNativeDesktopNotification,
  setCloseBehavior,
  setWindowTheme,
  stopLocalServer,
  windowCloseOrHide,
  windowIsMaximized,
  windowMinimize,
  windowStartDragging,
  windowToggleMaximize,
} from "./tauriBridge";

describe("tauriBridge desktop shell commands", () => {
  const originalWindow = globalThis.window;

  afterEach(() => {
    if (originalWindow === undefined) {
      delete (globalThis as Record<string, unknown>).window;
    } else {
      (globalThis as Record<string, unknown>).window = originalWindow;
    }
  });

  it("returns safe fallbacks outside Tauri", async () => {
    delete (globalThis as Record<string, unknown>).window;
    expect(await getDesktopCapabilities()).toBeNull();
    expect(await windowToggleMaximize()).toBe(false);
    expect(await windowIsMaximized()).toBe(false);
    expect(await getLocalServerStatus()).toBeNull();
    expect(await getLocalServerConfig()).toBeNull();
    expect(await getLocalServerLanUrls(4939)).toEqual([]);
    expect(await readLocalServerLogs()).toEqual([]);
    expect(await sendNativeDesktopNotification("Title", "Body", "#/chat/s1")).toBe(false);
  });

  it("invokes exact Tauri Rust command names and argument shapes", async () => {
    const invoke = vi.fn(async (cmd: string) => {
      switch (cmd) {
        case "get_desktop_capabilities":
          return {
            platform: "windows",
            customTitlebar: true,
            backdrop: "mica",
            closeToTray: true,
          };
        case "window_toggle_maximize":
        case "window_is_maximized":
          return true;
        case "local_server_status":
        case "restart_local_server":
          return {
            profileId: "local",
            serverUrl: "http://127.0.0.1:4939",
            listenAddr: "0.0.0.0:4939",
            bindMode: "lan",
            port: 4939,
            lanUrls: ["http://192.168.1.42:4939"],
            connectCode: null,
            webUiEnabled: true,
            version: "0.1.0",
            api: 1,
            needsUpgrade: false,
          };
        case "get_local_server_config":
        case "save_local_server_config":
          return {
            bindMode: "lan",
            port: 4939,
            spaceName: "default",
            autoStart: true,
            allowWebUi: true,
            gatewayUrl: null,
            gatewayClientTicket: null,
            hasGatewaySecret: false,
            hasBundledBinary: true,
          };
        case "get_local_server_lan_urls":
          return ["http://192.168.1.42:4939"];
        case "read_local_server_logs":
          return ["started"];
        default:
          return undefined;
      }
    });

    (globalThis as Record<string, unknown>).window = {
      __TAURI_INTERNALS__: { invoke },
    };

    const caps = await getDesktopCapabilities();
    expect(caps).toEqual({
      platform: "windows",
      customTitlebar: true,
      backdrop: "mica",
      closeToTray: true,
    });
    await windowMinimize();
    expect(await windowToggleMaximize()).toBe(true);
    expect(await windowIsMaximized()).toBe(true);
    await windowCloseOrHide();
    await windowStartDragging();
    await setWindowTheme("dark");
    await setCloseBehavior(false);
    await quitApp();
    expect(await getLocalServerStatus()).toMatchObject({ profileId: "local", bindMode: "lan" });
    expect(await getLocalServerConfig()).toMatchObject({ bindMode: "lan", port: 4939 });
    expect(
      await saveLocalServerConfig({
        bindMode: "lan",
        port: 4939,
        spaceName: "default",
        autoStart: true,
        allowWebUi: true,
      })
    ).toMatchObject({ bindMode: "lan" });
    expect(await getLocalServerLanUrls(4939)).toEqual(["http://192.168.1.42:4939"]);
    await stopLocalServer();
    expect(await restartLocalServer()).toMatchObject({ serverUrl: "http://127.0.0.1:4939" });
    expect(await readLocalServerLogs(50)).toEqual(["started"]);
    await openLocalDataDir();
    expect(await sendNativeDesktopNotification("T", "B", "#/chat/s1?approval=a1")).toBe(true);
    expect(await sendNativeDesktopNotification("T2", "B2")).toBe(true);

    expect(invoke.mock.calls).toEqual([
      ["get_desktop_capabilities"],
      ["window_minimize"],
      ["window_toggle_maximize"],
      ["window_is_maximized"],
      ["window_close_or_hide"],
      ["window_start_dragging"],
      ["set_window_theme", { theme: "dark" }],
      ["set_close_behavior", { hideToTray: false }],
      ["quit_app"],
      ["local_server_status"],
      ["get_local_server_config"],
      [
        "save_local_server_config",
        {
          input: {
            bindMode: "lan",
            port: 4939,
            spaceName: "default",
            autoStart: true,
            allowWebUi: true,
          },
        },
      ],
      ["get_local_server_lan_urls", { port: 4939 }],
      ["stop_local_server"],
      ["restart_local_server"],
      ["read_local_server_logs", { limit: 50 }],
      ["open_local_data_dir"],
      ["send_native_notification", { title: "T", body: "B", route: "#/chat/s1?approval=a1" }],
      ["send_native_notification", { title: "T2", body: "B2" }],
    ]);
  });
});
