import {
  AlertCircle,
  BookmarkPlus,
  ClipboardPaste,
  Globe,
  KeyRound,
  Laptop,
  Moon,
  Play,
  Server,
  Sun,
  Trash2,
} from "lucide-react";
import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  computeProfileId,
  deleteServerProfile,
  errorText,
  getLocalServerConfig,
  getLocalServerLanUrls,
  isConnectCode,
  isPublicCleartextHttpUrl,
  isTauriDesktop,
  isTauriMobile,
  splitConnectCode,
  listServerProfiles,
  openGateway,
  LOCAL_PROFILE_ID,
  loadProfileTokenFromKeychain,
  normalizeServerUrl,
  saveLocalServerConfig,
  saveProfileTokenToKeychain,
  saveServerProfile,
  startLocalServer,
  type LocalServerBindMode,
  type LocalServerConfig,
} from "../desktop/tauriBridge";
import type { ServerProfile } from "../protocol/types";
import { clearJoin, hasJoinInProgress, JoinSpace, parseInviteUrl } from "./JoinSpace";

interface ConnectViewProps {
  initialServerUrl: string;
  initialToken: string;
  theme: "dark" | "light";
  connecting: boolean;
  error: string | null;
  onToggleTheme: () => void;
  onConnectServer: (serverUrl: string, token: string) => Promise<boolean>;
  onEnterDemo: () => Promise<void>;
}

export function ConnectView({
  initialServerUrl,
  initialToken,
  theme,
  connecting,
  error,
  onToggleTheme,
  onConnectServer,
  onEnterDemo,
}: ConnectViewProps) {
  const [serverUrl, setServerUrl] = useState(initialServerUrl);
  const [token, setToken] = useState(initialToken);
  const [profiles, setProfiles] = useState<ServerProfile[]>([]);
  const [profileName, setProfileName] = useState("");
  const [localError, setLocalError] = useState<string | null>(null);
  const selectReqRef = useRef(0);
  const desktopMode = isTauriDesktop();
  const mobileApp = isTauriMobile();
  const [joining, setJoining] = useState(hasJoinInProgress);
  const [startingLocal, setStartingLocal] = useState(false);
  const [localConfig, setLocalConfig] = useState<LocalServerConfig | null>(null);
  const [localBindMode, setLocalBindMode] = useState<LocalServerBindMode>("loopback");
  const [localPort, setLocalPort] = useState("4939");
  const [lanPreviewUrls, setLanPreviewUrls] = useState<string[]>([]);
  // A pasted connection code with an invite inside goes to the join form.
  const [joinSeed, setJoinSeed] = useState<string | null>(null);
  const [joinInviteSeed, setJoinInviteSeed] = useState<string | null>(null);
  const [pasteNotice, setPasteNotice] = useState<string | null>(null);

  const handleSmartPaste = async () => {
    setLocalError(null);
    setPasteNotice(null);
    if (!navigator.clipboard || typeof navigator.clipboard.readText !== "function") {
      setLocalError("当前环境不支持自动读取剪贴板，请直接粘贴到下方输入框");
      return;
    }
    try {
      const raw = (await navigator.clipboard.readText()).trim();
      if (!raw) {
        setPasteNotice("剪贴板为空，请先复制连接码或邀请链接");
        return;
      }
      if (parseInviteUrl(raw)) {
        setJoinInviteSeed(null);
        setJoinSeed(raw);
        setJoining(true);
        setPasteNotice("已识别邀请链接，已自动切换至加入表单");
        return;
      }
      if (isConnectCode(raw)) {
        try {
          const split = splitConnectCode(raw);
          if (split.invite) {
            setJoinInviteSeed(null);
            setJoinSeed(raw);
            setJoining(true);
            setPasteNotice("已识别含邀请的连接码，已自动切换至加入表单");
            return;
          }
          setServerUrl(raw);
          setJoining(false);
          setPasteNotice("已填入加密网关连接码");
          return;
        } catch (err) {
          setLocalError(errorText(err, "剪贴板中的连接码无效"));
          return;
        }
      }
      if (/^omi_/i.test(raw)) {
        setJoinInviteSeed(raw);
        setJoining(true);
        setPasteNotice("已识别邀请码，请确认服务器地址并填写显示名");
        return;
      }
      if (/^https?:\/\//i.test(raw)) {
        setServerUrl(raw);
        setJoining(false);
        setPasteNotice("已填入服务器地址");
        return;
      }
      setLocalError("未识别到有效的服务器地址、omc1. 连接码或邀请链接");
    } catch {
      setLocalError("读取剪贴板失败，请授予剪贴板权限或手动粘贴");
    }
  };

  const handleUseLocal = async () => {
    setLocalError(null);
    setStartingLocal(true);
    try {
      const parsedPort = Number.parseInt(localPort.trim() || "4939", 10);
      if (Number.isNaN(parsedPort) || parsedPort < 0 || parsedPort > 65535) {
        setLocalError("监听端口必须是 0–65535 之间的整数");
        return;
      }
      if (desktopMode && !mobileApp) {
        const updated = await saveLocalServerConfig({
          bindMode: localBindMode,
          port: parsedPort,
          spaceName: localConfig?.spaceName || "default",
          autoStart: localConfig?.autoStart ?? false,
          allowWebUi: localConfig?.allowWebUi ?? true,
          gatewayUrl: localConfig?.gatewayUrl ?? null,
          gatewayClientTicket: localConfig?.gatewayClientTicket ?? null,
        });
        setLocalConfig(updated);
      }
      const { info, token: localToken } = await startLocalServer();
      if (info.needsUpgrade) {
        setLocalError(`本机服务端版本（API ${info.api}）与桌面端不一致，请更新 OpenMirasim`);
        return;
      }
      setServerUrl(info.serverUrl);
      setToken("");
      clearJoin();
      await onConnectServer(info.serverUrl, localToken);
      setProfiles(await listServerProfiles());
    } catch (err) {
      setLocalError(errorText(err, "启动本机服务端失败"));
    } finally {
      setStartingLocal(false);
    }
  };

  useEffect(() => {
    void listServerProfiles()
      .then(setProfiles)
      .catch((err) => {
        setLocalError(errorText(err, "读取服务器配置失败"));
      });
  }, []);

  useEffect(() => {
    if (!desktopMode || mobileApp) return;
    void getLocalServerConfig().then((cfg) => {
      if (!cfg) return;
      setLocalConfig(cfg);
      setLocalBindMode(cfg.bindMode);
      setLocalPort(String(cfg.port));
    });
  }, [desktopMode, mobileApp]);

  useEffect(() => {
    if (!desktopMode || mobileApp || localBindMode !== "lan") {
      setLanPreviewUrls([]);
      return;
    }
    const parsedPort = Number.parseInt(localPort.trim() || "4939", 10);
    if (Number.isNaN(parsedPort) || parsedPort <= 0 || parsedPort > 65535) {
      setLanPreviewUrls([]);
      return;
    }
    void getLocalServerLanUrls(parsedPort).then(setLanPreviewUrls);
  }, [desktopMode, mobileApp, localBindMode, localPort]);

  const handleSelectProfile = async (profile: ServerProfile) => {
    // The local server's port changes between launches: start (or find) it instead.
    if (profile.id === LOCAL_PROFILE_ID && desktopMode) {
      await handleUseLocal();
      return;
    }
    const reqId = ++selectReqRef.current;
    setLocalError(null);
    setServerUrl(profile.serverUrl);
    setProfileName(profile.name);
    // Clear the previous server's token immediately so it can never be sent to another host.
    setToken("");
    const savedSecret = await loadProfileTokenFromKeychain(profile.id);
    if (reqId !== selectReqRef.current) return;
    if (savedSecret) {
      setToken(savedSecret);
    }
  };

  const handleSaveProfile = async () => {
    setLocalError(null);
    const rawUrl = serverUrl.trim();
    if (!rawUrl) return;
    try {
      const cleanUrl = normalizeServerUrl(rawUrl);
      const id = await computeProfileId(cleanUrl);
      const name =
        profileName.trim() ||
        cleanUrl.replace(/^https?:\/\//i, "").slice(0, 28);
      const updated = await saveServerProfile({ id, name, serverUrl: cleanUrl });
      setProfiles(updated);
      if (desktopMode && token.trim()) {
        await saveProfileTokenToKeychain(id, token.trim());
      }
    } catch (err) {
      setLocalError(errorText(err, "保存服务器配置失败"));
    }
  };

  const handleDeleteProfile = async (profileId: string) => {
    setLocalError(null);
    try {
      const updated = await deleteServerProfile(profileId);
      setProfiles(updated);
    } catch (err) {
      setLocalError(errorText(err, "删除服务器配置失败"));
    }
  };

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    setLocalError(null);
    const trimmedUrl = serverUrl.trim();
    if (!trimmedUrl) return;
    if (parseInviteUrl(trimmedUrl)) {
      setJoinSeed(trimmedUrl);
      setJoining(true);
      return;
    }
    if (!token.trim()) return;
    let cleanUrl: string;
    try {
      cleanUrl = normalizeServerUrl(trimmedUrl);
    } catch (err) {
      setLocalError(errorText(err, "服务器地址无效"));
      return;
    }
    const cleanToken = token.trim();
    // A connection code reaches the server through its gateway's tunnel; the profile
    // keeps the code (stable), the session uses the tunnel's local URL.
    let target = cleanUrl;
    if (isConnectCode(cleanUrl)) {
      try {
        if (splitConnectCode(cleanUrl).invite) {
          setJoinSeed(cleanUrl);
          setJoining(true);
          return;
        }
      } catch (err) {
        setLocalError(errorText(err, "连接失败"));
        return;
      }
      try {
        target = await openGateway(cleanUrl);
      } catch (err) {
        setLocalError(errorText(err, "连接失败"));
        return;
      }
    }
    clearJoin();
    const ok = await onConnectServer(target, cleanToken);
    if (ok && desktopMode) {
      const id = await computeProfileId(cleanUrl);
      await saveProfileTokenToKeychain(id, cleanToken);
    }
  };

  return (
    <main className="connect-shell">
      <section className="connect-card" aria-labelledby="connect-heading">
        <div className="connect-brand">
          <div className="connect-logo">
            <span className="logo-mark" aria-hidden="true">
              OM
            </span>
            <h1 id="connect-heading" className="connect-title">
              OpenMirasim
            </h1>
            {desktopMode && <span className="chip ok">{mobileApp ? "App" : "Desktop"}</span>}
          </div>
          <button
            type="button"
            id="connect-theme-toggle"
            className="icon-btn"
            onClick={onToggleTheme}
            aria-label={theme === "dark" ? "切换到浅色主题" : "切换到深色主题"}
            title={theme === "dark" ? "浅色主题" : "深色主题"}
          >
            {theme === "dark" ? <Sun size={16} /> : <Moon size={16} />}
          </button>
        </div>

        <p className="connect-subtitle">
          {joining ? "使用队友发来的邀请加入协作空间。" : "连接团队服务器，进入频道、助手和工作会话。"}
        </p>
        <div className="join-switch" aria-label="进入空间的方式">
          <button type="button" aria-pressed={!joining} onClick={() => setJoining(false)}>使用访问令牌</button>
          <button type="button" aria-pressed={joining} onClick={() => setJoining(true)}>使用邀请加入</button>
        </div>

        <div className="connect-smart-bar">
          <button
            type="button"
            className="btn btn-sm"
            onClick={() => void handleSmartPaste()}
          >
            <ClipboardPaste size={13} />
            <span>粘贴连接码或邀请链接</span>
          </button>
          {pasteNotice && <span className="connect-smart-note">{pasteNotice}</span>}
        </div>

        {!joining && desktopMode && !mobileApp && (
          <div className="local-host-card" id="local-server-row">
            <div className="local-host-head">
              <div className="local-host-title">
                <Server size={14} />
                <span>本机作为 OpenMirasim 服务端</span>
              </div>
              <div className="local-host-mode" role="group" aria-label="本机服务端监听范围">
                <button
                  type="button"
                  aria-pressed={localBindMode === "loopback"}
                  onClick={() => setLocalBindMode("loopback")}
                >
                  仅本机
                </button>
                <button
                  type="button"
                  aria-pressed={localBindMode === "lan"}
                  onClick={() => setLocalBindMode("lan")}
                >
                  局域网共享
                </button>
              </div>
            </div>

            {localBindMode === "lan" && (
              <div className="local-host-lan-row">
                <label className="local-host-port">
                  <span>端口</span>
                  <input
                    className="input input-mono"
                    type="number"
                    min={1}
                    max={65535}
                    value={localPort}
                    onChange={(e) => setLocalPort(e.target.value)}
                    aria-label="本机服务端监听端口"
                  />
                </label>
                <div className="local-host-lan-hint">
                  <Globe size={12} />
                  <span>
                    {lanPreviewUrls.length > 0
                      ? `局域网访问：${lanPreviewUrls[0]}（含内置 Web 前端）`
                      : `将监听 0.0.0.0:${localPort || "4939"}，同局域网设备可直接访问`}
                  </span>
                </div>
              </div>
            )}

            <button
              type="button"
              id="use-local-server-btn"
              className="btn btn-primary"
              disabled={startingLocal || connecting}
              onClick={() => void handleUseLocal()}
            >
              <Laptop size={15} />
              <span>
                {startingLocal
                  ? "正在启动本机服务端…"
                  : localBindMode === "lan"
                    ? "启动局域网服务端并进入"
                    : "启动本机服务端并进入"}
              </span>
            </button>
          </div>
        )}

        {!joining && profiles.length > 0 && (
          <div className="profile-bar" id="server-profiles-bar">
            <div className="profile-bar-label">已保存服务器 Profile</div>
            <div className="profile-chips">
              {profiles.map((p) => (
                <div key={p.id} className="profile-chip">
                  <button
                    type="button"
                    className="profile-chip-select"
                    onClick={() => void handleSelectProfile(p)}
                    title={p.serverUrl}
                  >
                    <Server size={11} />
                    <span>{p.name}</span>
                  </button>
                  {p.id !== LOCAL_PROFILE_ID && (
                    <button
                      type="button"
                      className="profile-chip-del"
                      aria-label={`删除配置 ${p.name}`}
                      onClick={() => void handleDeleteProfile(p.id)}
                    >
                      <Trash2 size={11} />
                    </button>
                  )}
                </div>
              ))}
            </div>
          </div>
        )}

        {(localError || error) && (
          <div className="error-banner" role="alert" id="connect-error">
            <AlertCircle size={15} style={{ flexShrink: 0, marginTop: 2 }} />
            <span>{localError || error}</span>
          </div>
        )}

        {joining ? (
          <JoinSpace
            key={`${joinSeed ?? ""}:${joinInviteSeed ?? ""}`}
            initialServerUrl={joinSeed ?? initialServerUrl}
            initialInviteCode={joinInviteSeed ?? undefined}
            onConnect={onConnectServer}
          />
        ) : <form onSubmit={(e) => void handleSubmit(e)}>
          <div className="field">
            <label htmlFor="server-url-input">中心服务器地址或连接码</label>
            <input
              id="server-url-input"
              className="input input-mono"
              type="text"
              inputMode="url"
              spellCheck={false}
              value={serverUrl}
              onChange={(e) => {
                const value = e.target.value;
                setServerUrl(value);
                // A connection code or URL carrying an invite goes straight to joining.
                try {
                  if (
                    (isConnectCode(value) && splitConnectCode(value).invite) ||
                    parseInviteUrl(value)
                  ) {
                    setJoinSeed(value.trim());
                    setJoining(true);
                  }
                } catch {
                  // Damaged or partial code: the submit reports it.
                }
              }}
              placeholder="http://127.0.0.1:4939 或 omc1.…"
              required
            />
            {isPublicCleartextHttpUrl(serverUrl) && (
              <div className="keychain-hint" role="note" style={{ color: "var(--amber-text)" }}>
                <AlertCircle size={11} style={{ flexShrink: 0 }} />
                <span>
                  检测到公网明文 HTTP 地址：建议生产环境改用 HTTPS 或 omc1. 加密连接码（局域网访问可忽略）
                </span>
              </div>
            )}
          </div>

          <div className="field">
            <label htmlFor="access-token-input">
              访问令牌（设备 Token `omt_...` 或静态 Token）
            </label>
            <input
              id="access-token-input"
              className="input input-mono"
              type="password"
              value={token}
              onChange={(e) => setToken(e.target.value)}
              placeholder="输入 omt_... 设备 Token 或静态 Token"
              autoComplete="current-password"
              required
            />
            {desktopMode && (
              <div className="keychain-hint">
                <KeyRound size={11} />
                <span>
                  {mobileApp
                    ? "使用本机应用私密加密存储保存访问令牌"
                    : "桌面端自动使用系统 Keychain 安全加密保存 Token"}
                </span>
              </div>
            )}
          </div>

          <div className="profile-save-row">
            <input
              id="profile-name-input"
              className="input"
              type="text"
              placeholder="可选：保存为服务器配置名（如 Prod Linux）"
              value={profileName}
              onChange={(e) => setProfileName(e.target.value)}
            />
            <button
              type="button"
              id="save-profile-btn"
              className="btn btn-sm"
              disabled={!serverUrl.trim()}
              onClick={() => void handleSaveProfile()}
            >
              <BookmarkPlus size={13} />
              <span>保存配置</span>
            </button>
          </div>

          <div className="connect-actions">
            <button
              id="connect-submit-btn"
              type="submit"
              className="btn btn-primary"
              disabled={connecting || !serverUrl.trim() || !token.trim()}
            >
              <Server size={15} />
              <span>{connecting ? "正在连接…" : "连接中心服务器"}</span>
            </button>

            <div className="connect-divider">或</div>

            <button
              id="enter-demo-btn"
              type="button"
              className="btn"
              disabled={connecting}
              onClick={() => {
                clearJoin();
                void onEnterDemo();
              }}
            >
              <Play size={14} />
              <span>进入本地 Mock 演示模式</span>
            </button>
          </div>
        </form>}
      </section>
    </main>
  );
}
