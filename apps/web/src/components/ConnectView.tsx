import {
  AlertCircle,
  BookmarkPlus,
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
  isConnectCode,
  isTauriDesktop,
  isTauriMobile,
  splitConnectCode,
  listServerProfiles,
  openGateway,
  LOCAL_PROFILE_ID,
  loadProfileTokenFromKeychain,
  normalizeServerUrl,
  saveProfileTokenToKeychain,
  saveServerProfile,
  startLocalServer,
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
  // A pasted connection code with an invite inside goes to the join form.
  const [joinSeed, setJoinSeed] = useState<string | null>(null);

  const handleUseLocal = async () => {
    setLocalError(null);
    setStartingLocal(true);
    try {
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

        {!joining && desktopMode && !mobileApp && (
          <div className="connect-actions" id="local-server-row">
            <button
              type="button"
              id="use-local-server-btn"
              className="btn btn-primary"
              disabled={startingLocal || connecting}
              onClick={() => void handleUseLocal()}
            >
              <Laptop size={15} />
              <span>{startingLocal ? "正在启动本机服务端…" : "使用本机服务端"}</span>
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

        {joining ? <JoinSpace key={joinSeed ?? ""} initialServerUrl={joinSeed ?? initialServerUrl} onConnect={onConnectServer} /> : <form onSubmit={(e) => void handleSubmit(e)}>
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
                <span>桌面端自动使用系统 Keychain 安全加密保存 Token</span>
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
