import {
  ArrowDown,
  ArrowUp,
  Check,
  Download,
  KeyRound,
  Layers3,
  Plus,
  RefreshCw,
  RotateCcw,
  ShieldCheck,
  Shuffle,
  Sparkles,
  Trash2,
  X,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useState, type FormEvent } from "react";
import { useAndroidBackStack } from "../desktop/device";
import type { HostSubscriptionCandidate } from "../generated/HostSubscriptionCandidate";
import type { ListPoolsResponse } from "../generated/ListPoolsResponse";
import type { PoolAccountKind } from "../generated/PoolAccountKind";
import type { PoolAccountStatus } from "../generated/PoolAccountStatus";
import type { PoolStrategy } from "../generated/PoolStrategy";
import type { RateLimitPlacement } from "../generated/RateLimitPlacement";
import type { RelayAuthMode } from "../generated/RelayAuthMode";
import type { SessionAffinity } from "../generated/SessionAffinity";
import type { SubscriptionImportSource } from "../generated/SubscriptionImportSource";
import type { SubscriptionPoolDetail } from "../generated/SubscriptionPoolDetail";
import type { TeamClient } from "../protocol/teamClient";
import { roleCan, type Principal } from "../protocol/types";
import "./subscription-pools.css";

type ImportTab = "cc" | "codex" | "openai_compatible" | "anthropic_compatible";

const IMPORT_TABS: Array<{ id: ImportTab; label: string; hint: string }> = [
  {
    id: "cc",
    label: "Claude Code (cc)",
    hint: "支持一键导入本机 ~/.claude 订阅，或粘贴 .credentials.json / settings.json / sk-ant-oat01 OAuth 令牌 / Anthropic API Key。",
  },
  {
    id: "codex",
    label: "Codex",
    hint: "支持一键导入本机 ~/.codex/auth.json（ChatGPT OAuth 订阅，自动带 chatgpt-account-id 与自动续期）或 OpenAI API Key。",
  },
  {
    id: "openai_compatible",
    label: "OpenAI 兼容 API",
    hint: "导入 OpenAI 官方或任意 OpenAI 兼容网关（DeepSeek / OpenRouter / New-API / Ollama / vLLM 等），支持单条或批量导入。",
  },
  {
    id: "anthropic_compatible",
    label: "Anthropic 兼容 API",
    hint: "导入 Anthropic 兼容中继站点，支持 x-api-key（默认）与 Authorization: Bearer（ANTHROPIC_AUTH_TOKEN）两种认证头。",
  },
];

const KIND_LABELS: Record<PoolAccountKind, string> = {
  api_key: "官方 API Key",
  external_relay: "兼容 API 中继",
  claude_oauth: "Claude Code OAuth",
  codex_oauth: "Codex OAuth",
};

const STRATEGY_LABELS: Record<PoolStrategy, string> = {
  sequential_drain: "顺序排空（优先保缓存）",
  sticky_then_drain: "会话粘性后切号",
  least_used_window: "最低窗口用量优先",
};

const AFFINITY_LABELS: Record<SessionAffinity, string> = {
  auto: "自动保缓存（5 分钟）",
  session: "整会话固定",
  turn: "单轮固定",
  off: "每次重路由",
  strict: "严格不切号",
};

const RATE_LIMIT_LABELS: Record<RateLimitPlacement, string> = {
  keep_place: "恢复后回原位",
  to_back: "恢复后排至队尾",
};

function formatTimeShort(ts?: number): string {
  if (!ts) return "";
  try {
    return new Date(ts).toLocaleString("zh-CN", {
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      hour12: false,
    });
  } catch {
    return "";
  }
}

function formatRemaining(until: number): string {
  const diffSec = Math.max(0, Math.ceil((until - Date.now()) / 1000));
  if (diffSec < 60) return `${diffSec} 秒`;
  const mins = Math.ceil(diffSec / 60);
  if (mins < 60) return `${mins} 分钟`;
  const hours = Math.floor(mins / 60);
  const rem = mins % 60;
  return rem ? `${hours} 小时 ${rem} 分` : `${hours} 小时`;
}

function accountStateBadge(item: PoolAccountStatus): { text: string; tone: "ok" | "accent" | "warn" | "err" } {
  if (!item.account.enabled) {
    return { text: "已停用", tone: "warn" };
  }
  switch (item.state.status) {
    case "ready":
      return item.active
        ? { text: "活跃中", tone: "accent" }
        : { text: "就绪", tone: "ok" };
    case "draining":
      return { text: `排空中（剩 ${formatRemaining(item.state.until)}）`, tone: "warn" };
    case "exhausted":
      return { text: `冷却中（剩 ${formatRemaining(item.state.until)}）`, tone: "warn" };
    case "auth_failed":
      return { text: "认证失败", tone: "err" };
  }
}

export function SubscriptionPoolsPanel({
  api,
  principal,
  revision = 0,
  onChanged,
}: {
  api: TeamClient;
  principal?: Principal;
  revision?: number;
  onChanged?: () => void;
}) {
  const role = principal?.role ?? "viewer";
  const canView = roleCan(role, "view_audit");
  const canManage = roleCan(role, "manage_space");

  const [data, setData] = useState<ListPoolsResponse | null>(null);
  const [candidates, setCandidates] = useState<HostSubscriptionCandidate[]>([]);
  const [detectBusy, setDetectBusy] = useState(false);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  // Import panel state
  const [importOpen, setImportOpen] = useState(false);
  const [importTab, setImportTab] = useState<ImportTab>("cc");
  const [inputMode, setInputMode] = useState<"form" | "paste">("form");
  const [targetPoolId, setTargetPoolId] = useState("");
  const [targetProvider, setTargetProvider] = useState("openai");
  const [label, setLabel] = useState("");
  const [apiKey, setApiKey] = useState("");
  const [refreshToken, setRefreshToken] = useState("");
  const [accountId, setAccountId] = useState("");
  const [baseUrl, setBaseUrl] = useState("");
  const [authMode, setAuthMode] = useState<RelayAuthMode>("default");
  const [egressProxyUrl, setEgressProxyUrl] = useState("");
  const [maxConcurrency, setMaxConcurrency] = useState("");
  const [softLimit5h, setSoftLimit5h] = useState("");
  const [pastePayload, setPastePayload] = useState("");

  // New pool form state
  const [creatingPool, setCreatingPool] = useState(false);
  const [newPoolName, setNewPoolName] = useState("");
  const [newPoolProvider, setNewPoolProvider] = useState("anthropic");
  const [newPoolStrategy, setNewPoolStrategy] = useState<PoolStrategy>("sequential_drain");

  // Inline credential replacement state
  const [editingAccount, setEditingAccount] = useState<{ poolId: string; accountId: string } | null>(null);
  const [replacementKey, setReplacementKey] = useState("");
  const [replacementRefresh, setReplacementRefresh] = useState("");

  useAndroidBackStack(() => {
    if (editingAccount) {
      setEditingAccount(null);
      return true;
    }
    if (creatingPool) {
      setCreatingPool(false);
      return true;
    }
    if (importOpen) {
      setImportOpen(false);
      return true;
    }
    return false;
  });

  const loadPools = useCallback(async () => {
    if (!canView) return;
    setLoading(true);
    try {
      const res = await api.pools.list();
      setData(res);
      setError("");
      // Auto-open import card when Owner has no pools yet so discovery is immediate.
      if (canManage && res.pools_enabled && res.pools.length === 0) {
        setImportOpen(true);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : "加载订阅池失败");
    } finally {
      setLoading(false);
    }
  }, [api, canView, canManage]);

  const detectLocal = useCallback(async () => {
    if (!canManage) return;
    setDetectBusy(true);
    try {
      const res = await api.pools.detectLocal();
      setCandidates(res.candidates);
    } catch {
      setCandidates([]);
    } finally {
      setDetectBusy(false);
    }
  }, [api, canManage]);

  useEffect(() => {
    void loadPools();
  }, [loadPools, revision]);

  useEffect(() => {
    if (importOpen && canManage && (importTab === "cc" || importTab === "codex")) {
      void detectLocal();
    }
  }, [importOpen, importTab, canManage, detectLocal]);

  const matchingCandidates = useMemo(() => {
    if (importTab === "cc") {
      return candidates.filter((c) => c.source === "cc");
    }
    if (importTab === "codex") {
      return candidates.filter((c) => c.source === "codex");
    }
    return [];
  }, [candidates, importTab]);

  const compatiblePools = useMemo(() => {
    const pools = data?.pools ?? [];
    if (importTab === "cc" || importTab === "anthropic_compatible") {
      return pools.filter((p) => p.pool.provider === "anthropic");
    }
    if (importTab === "codex") {
      return pools.filter((p) => p.pool.provider === "openai");
    }
    return pools.filter((p) => p.pool.provider !== "anthropic");
  }, [data?.pools, importTab]);

  const resetImportFields = () => {
    setLabel("");
    setApiKey("");
    setRefreshToken("");
    setAccountId("");
    setBaseUrl("");
    setAuthMode("default");
    setEgressProxyUrl("");
    setMaxConcurrency("");
    setSoftLimit5h("");
    setPastePayload("");
  };

  const handleSelectTab = (tab: ImportTab) => {
    setImportTab(tab);
    setTargetPoolId("");
    setError("");
    setNotice("");
    if (tab === "openai_compatible") {
      setTargetProvider("openai");
    } else if (tab === "anthropic_compatible") {
      setAuthMode("default");
    }
  };

  const handleQuickHostImport = async (source: SubscriptionImportSource, preferredLabel?: string) => {
    if (busy) return;
    setBusy(true);
    setError("");
    setNotice("");
    try {
      const res = await api.pools.importSubscriptions({
        source,
        pool_id: targetPoolId || undefined,
        from_host_cli: true,
        label: preferredLabel,
      });
      setNotice(
        `已从本机 CLI 成功导入 ${res.imported_count} 个订阅到「${res.pool.pool.name}」` +
          (res.created_pool ? "（已自动创建默认订阅池）" : ""),
      );
      await loadPools();
      onChanged?.();
    } catch (err) {
      setError(err instanceof Error ? err.message : "导入本机订阅失败");
    } finally {
      setBusy(false);
    }
  };

  const handleImportSubmit = async (event: FormEvent) => {
    event.preventDefault();
    if (busy) return;
    setBusy(true);
    setError("");
    setNotice("");
    try {
      const maxConcNum = maxConcurrency.trim() ? Number(maxConcurrency.trim()) : undefined;
      const softLimNum = softLimit5h.trim() ? Number(softLimit5h.trim()) : undefined;
      if (maxConcNum !== undefined && (!Number.isInteger(maxConcNum) || maxConcNum < 1 || maxConcNum > 256)) {
        throw new Error("最大并发需为 1–256 的整数");
      }
      if (softLimNum !== undefined && (!Number.isInteger(softLimNum) || softLimNum < 1)) {
        throw new Error("5 小时软上限需为正整数");
      }

      const provider =
        importTab === "cc" || importTab === "anthropic_compatible"
          ? "anthropic"
          : importTab === "codex"
            ? "openai"
            : targetProvider;

      const body =
        inputMode === "paste"
          ? {
              source: importTab as SubscriptionImportSource,
              pool_id: targetPoolId || undefined,
              provider,
              label: label.trim() || undefined,
              payload: pastePayload.trim(),
              upstream_base_url: baseUrl.trim() || undefined,
              auth_mode: importTab === "anthropic_compatible" ? authMode : undefined,
              egress_proxy_url: egressProxyUrl.trim() || undefined,
              max_concurrency: maxConcNum,
              soft_limit_requests_5h: softLimNum,
            }
          : {
              source: importTab as SubscriptionImportSource,
              pool_id: targetPoolId || undefined,
              provider,
              label: label.trim() || undefined,
              api_key: apiKey.trim(),
              refresh_token: refreshToken.trim() || undefined,
              account_id: accountId.trim() || undefined,
              upstream_base_url: baseUrl.trim() || undefined,
              auth_mode:
                importTab === "anthropic_compatible" || importTab === "openai_compatible"
                  ? authMode
                  : undefined,
              egress_proxy_url: egressProxyUrl.trim() || undefined,
              max_concurrency: maxConcNum,
              soft_limit_requests_5h: softLimNum,
            };

      const res = await api.pools.importSubscriptions(body);
      const warnSuffix = res.warnings.length ? `（提示：${res.warnings.join("；")}）` : "";
      setNotice(
        `成功导入 ${res.imported_count} 个订阅到「${res.pool.pool.name}」${
          res.created_pool ? "（已自动创建并设为默认池）" : ""
        }${warnSuffix}`,
      );
      resetImportFields();
      await loadPools();
      onChanged?.();
    } catch (err) {
      setError(err instanceof Error ? err.message : "导入订阅失败");
    } finally {
      setBusy(false);
    }
  };

  const handleCreatePool = async (event: FormEvent) => {
    event.preventDefault();
    if (busy || !newPoolName.trim()) return;
    setBusy(true);
    setError("");
    setNotice("");
    try {
      const created = await api.pools.createPool({
        name: newPoolName.trim(),
        provider: newPoolProvider,
        strategy: newPoolStrategy,
      });
      setNotice(`已创建订阅池「${created.pool.name}」`);
      setNewPoolName("");
      setCreatingPool(false);
      await loadPools();
      onChanged?.();
    } catch (err) {
      setError(err instanceof Error ? err.message : "创建订阅池失败");
    } finally {
      setBusy(false);
    }
  };

  const runAction = async (fn: () => Promise<unknown>, okText?: string) => {
    if (busy) return;
    setBusy(true);
    setError("");
    setNotice("");
    try {
      await fn();
      if (okText) setNotice(okText);
      await loadPools();
      onChanged?.();
    } catch (err) {
      setError(err instanceof Error ? err.message : "操作失败");
    } finally {
      setBusy(false);
    }
  };

  const handleMoveAccount = (pool: SubscriptionPoolDetail, idx: number, delta: -1 | 1) => {
    const next = idx + delta;
    if (next < 0 || next >= pool.accounts.length) return;
    const ids = pool.accounts.map((a) => a.account.id);
    [ids[idx], ids[next]] = [ids[next], ids[idx]];
    void runAction(() => api.pools.reorderAccounts(pool.pool.id, ids), "已更新账号优先级顺序");
  };

  if (!canView) return null;

  const activeTabInfo = IMPORT_TABS.find((t) => t.id === importTab) ?? IMPORT_TABS[0];

  return (
    <section className="usage-card sub-pools" id="subscription-pools" aria-label="订阅池与模型凭据">
      <div className="sub-pools-head">
        <div className="sub-pools-title">
          <h2>
            <Layers3 size={16} />
            订阅池与账号导入
          </h2>
          {data?.pools_enabled ? (
            <span className="sub-badge ok">
              <ShieldCheck size={12} />
              KeyProxy 加密隔离已就绪
            </span>
          ) : (
            <span className="sub-badge warn">KeyProxy 未启用</span>
          )}
          <span className="sub-badge">支持 cc · Codex · OpenAI / Anthropic 兼容 API</span>
        </div>

        <div className="sub-pools-actions">
          {canManage && data?.pools_enabled && (
            <>
              <button
                type="button"
                id="open-import-subscription-btn"
                className="btn btn-primary btn-sm"
                onClick={() => {
                  setImportOpen((open) => !open);
                  setCreatingPool(false);
                }}
              >
                <Download size={14} />
                <span>{importOpen ? "收起导入" : "导入订阅"}</span>
              </button>
              <button
                type="button"
                id="open-create-pool-btn"
                className="btn btn-sm"
                onClick={() => {
                  setCreatingPool((open) => !open);
                  setImportOpen(false);
                }}
              >
                <Plus size={14} />
                <span>新建订阅池</span>
              </button>
            </>
          )}
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            onClick={() => void loadPools()}
            disabled={loading}
            aria-label="刷新订阅池"
          >
            <RefreshCw size={13} className={loading ? "usage-refreshing" : ""} />
            <span>刷新</span>
          </button>
        </div>
      </div>

      {!data?.pools_enabled && data !== null && (
        <p className="usage-notice">
          当前服务端显式禁用了 KeyProxy（<code>OM_ENABLE_KEY_PROXY=0</code>），因此无法启用订阅池。移除该环境变量并重启服务端即可启用。
        </p>
      )}

      {error && (
        <div className="error-banner" role="alert">
          <span>{error}</span>
          <button type="button" className="btn btn-sm btn-ghost" onClick={() => setError("")}>
            <X size={13} />
          </button>
        </div>
      )}
      {notice && (
        <p className="usage-note" role="status" style={{ color: "var(--accent-text)" }}>
          <Check size={13} style={{ verticalAlign: "-2px", marginRight: 4 }} />
          {notice}
        </p>
      )}

      {canManage && creatingPool && data?.pools_enabled && (
        <form className="sub-import-card" onSubmit={(e) => void handleCreatePool(e)}>
          <div className="sub-local-head">
            <span>新建订阅池</span>
            <button type="button" className="btn btn-sm btn-ghost" onClick={() => setCreatingPool(false)}>
              <X size={13} />
            </button>
          </div>
          <div className="sub-form-grid">
            <label className="sub-field">
              订阅池名称
              <input
                id="new-pool-name"
                required
                maxLength={64}
                placeholder="例如：主力 Claude 池 / 备用 OpenAI 中继"
                value={newPoolName}
                onChange={(e) => setNewPoolName(e.target.value)}
              />
            </label>
            <label className="sub-field">
              绑定模型供应商槽位
              <select
                id="new-pool-provider"
                value={newPoolProvider}
                onChange={(e) => setNewPoolProvider(e.target.value)}
              >
                {(data.providers.length
                  ? data.providers
                  : [
                      { id: "anthropic", kind: "anthropic" as const },
                      { id: "openai", kind: "open_ai" as const },
                      { id: "deepseek", kind: "open_ai" as const },
                      { id: "openrouter", kind: "open_ai" as const },
                    ]
                ).map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.id} ({p.kind === "anthropic" ? "Anthropic 协议" : "OpenAI 兼容协议"})
                  </option>
                ))}
              </select>
            </label>
            <label className="sub-field">
              路由策略
              <select
                value={newPoolStrategy}
                onChange={(e) => setNewPoolStrategy(e.target.value as PoolStrategy)}
              >
                {(Object.keys(STRATEGY_LABELS) as PoolStrategy[]).map((s) => (
                  <option key={s} value={s}>
                    {STRATEGY_LABELS[s]}
                  </option>
                ))}
              </select>
            </label>
          </div>
          <div className="sub-form-footer">
            <p className="sub-hint">每个供应商的首个订阅池会自动成为空间默认池；可创建多个池并设置回退链。</p>
            <button type="submit" className="btn btn-primary btn-sm" disabled={busy || !newPoolName.trim()}>
              创建订阅池
            </button>
          </div>
        </form>
      )}

      {canManage && importOpen && data?.pools_enabled && (
        <div className="sub-import-card" id="subscription-import-panel">
          <div className="sub-source-tabs" role="tablist" aria-label="订阅导入来源">
            {IMPORT_TABS.map((t) => (
              <button
                key={t.id}
                type="button"
                role="tab"
                id={`import-tab-${t.id}`}
                aria-selected={importTab === t.id}
                className={`sub-source-tab ${importTab === t.id ? "active" : ""}`}
                onClick={() => handleSelectTab(t.id)}
              >
                {t.id === "cc" || t.id === "codex" ? <Sparkles size={13} /> : <KeyRound size={13} />}
                <span>{t.label}</span>
              </button>
            ))}
          </div>

          <p className="sub-hint">{activeTabInfo.hint}</p>

          {(importTab === "cc" || importTab === "codex") && (
            <div className="sub-local-box">
              <div className="sub-local-head">
                <span>
                  服务端本机 CLI 自动检测（
                  {importTab === "cc" ? "~/.claude/.credentials.json & settings.json" : "~/.codex/auth.json & config.toml"}
                  ）
                </span>
                <button
                  type="button"
                  className="btn btn-sm btn-ghost"
                  onClick={() => void detectLocal()}
                  disabled={detectBusy}
                >
                  <RefreshCw size={12} className={detectBusy ? "usage-refreshing" : ""} />
                  <span>重新检测</span>
                </button>
              </div>
              {matchingCandidates.length === 0 ? (
                <p className="sub-hint">
                  {detectBusy
                    ? "正在检测服务端本机 CLI 登录凭据…"
                    : `未在服务端本机检测到 ${importTab === "cc" ? "~/.claude" : "~/.codex"} 登录文件。你可以在下方直接粘贴 JSON 配置或手动输入凭据导入。`}
                </p>
              ) : (
                matchingCandidates.map((cand) => (
                  <div className="sub-local-row" key={`${cand.origin_path}:${cand.kind}`}>
                    <div className="sub-local-meta">
                      <strong>
                        {cand.label}{" "}
                        <span className="sub-badge accent">{KIND_LABELS[cand.kind]}</span>
                        {cand.has_refresh_token && <span className="sub-badge ok">支持自动续期</span>}
                      </strong>
                      <small>
                        凭据：{cand.masked_credential} · 来源：{cand.origin_path}
                        {cand.account_id ? ` · Account: ${cand.account_id}` : ""}
                        {cand.expires_at ? ` · 到期 ${formatTimeShort(cand.expires_at)}` : ""}
                        {cand.upstream_base_url ? ` · ${cand.upstream_base_url}` : ""}
                      </small>
                    </div>
                    <button
                      type="button"
                      className="btn btn-primary btn-sm"
                      disabled={busy}
                      onClick={() => void handleQuickHostImport(cand.source, cand.label)}
                    >
                      <Download size={13} />
                      <span>一键导入</span>
                    </button>
                  </div>
                ))
              )}
            </div>
          )}

          <div className="sub-mode-bar">
            <div className="usage-switch" role="group" aria-label="导入方式">
              <button
                type="button"
                aria-pressed={inputMode === "form"}
                onClick={() => setInputMode("form")}
              >
                表单填写
              </button>
              <button
                type="button"
                aria-pressed={inputMode === "paste"}
                onClick={() => setInputMode("paste")}
              >
                粘贴 JSON / 批量导入
              </button>
            </div>

            {compatiblePools.length > 0 && (
              <label className="usage-filter">
                目标订阅池
                <select
                  value={targetPoolId}
                  onChange={(e) => setTargetPoolId(e.target.value)}
                >
                  <option value="">自动匹配 / 新建默认池</option>
                  {compatiblePools.map((p) => (
                    <option key={p.pool.id} value={p.pool.id}>
                      {p.pool.name} ({p.pool.provider})
                    </option>
                  ))}
                </select>
              </label>
            )}
          </div>

          <form onSubmit={(e) => void handleImportSubmit(e)} style={{ display: "grid", gap: 10 }}>
            <div className="sub-form-grid">
              <label className="sub-field">
                账号备注名称（可选）
                <input
                  id="import-label"
                  maxLength={64}
                  placeholder={
                    importTab === "cc"
                      ? "例如：主力 Claude Max"
                      : importTab === "codex"
                        ? "例如：主力 Codex Plus"
                        : importTab === "openai_compatible"
                          ? "例如：DeepSeek / 公司中继 1"
                          : "例如：Anthropic 中继 1"
                  }
                  value={label}
                  onChange={(e) => setLabel(e.target.value)}
                />
              </label>

              {importTab === "openai_compatible" && (
                <label className="sub-field">
                  归属供应商槽位
                  <select
                    id="import-openai-provider"
                    value={targetProvider}
                    onChange={(e) => setTargetProvider(e.target.value)}
                  >
                    <option value="openai">openai（Codex / 通用 OpenAI 兼容）</option>
                    <option value="deepseek">deepseek（DeepSeek / dsh）</option>
                    <option value="openrouter">openrouter（OpenRouter）</option>
                  </select>
                </label>
              )}

              {(importTab === "openai_compatible" || importTab === "anthropic_compatible") && (
                <label className="sub-field">
                  兼容 API Base URL（官方直连可留空）
                  <input
                    id="import-base-url"
                    type="url"
                    placeholder={
                      importTab === "openai_compatible"
                        ? "https://api.example.com/v1"
                        : "https://anthropic-relay.example.com"
                    }
                    value={baseUrl}
                    onChange={(e) => setBaseUrl(e.target.value)}
                  />
                </label>
              )}

              {(importTab === "anthropic_compatible" || importTab === "openai_compatible") && (
                <label className="sub-field">
                  上游认证头格式
                  <select
                    id="import-auth-mode"
                    value={authMode}
                    onChange={(e) => setAuthMode(e.target.value as RelayAuthMode)}
                  >
                    <option value="default">
                      {importTab === "anthropic_compatible"
                        ? "默认（x-api-key）"
                        : "默认（Authorization: Bearer）"}
                    </option>
                    <option value="bearer">Authorization: Bearer（ANTHROPIC_AUTH_TOKEN / 标准 Bearer）</option>
                    <option value="x_api_key">x-api-key</option>
                  </select>
                </label>
              )}

              {inputMode === "form" ? (
                <>
                  <label className="sub-field full">
                    {importTab === "cc"
                      ? "Claude OAuth Access Token (sk-ant-oat01-…) 或 Anthropic API Key"
                      : importTab === "codex"
                        ? "Codex OAuth Access Token (JWT) 或 OpenAI API Key (sk-…)"
                        : "API Key / Auth Token"}
                    <input
                      id="import-api-key"
                      type="password"
                      required
                      autoComplete="off"
                      placeholder={
                        importTab === "cc"
                          ? "sk-ant-oat01-... 或 sk-ant-api03-..."
                          : importTab === "codex"
                            ? "eyJhbGci... 或 sk-..."
                            : "sk-..."
                      }
                      value={apiKey}
                      onChange={(e) => setApiKey(e.target.value)}
                    />
                  </label>

                  {(importTab === "cc" || importTab === "codex") && (
                    <label className="sub-field">
                      OAuth Refresh Token（可选，填写后自动续期）
                      <input
                        id="import-refresh-token"
                        type="password"
                        autoComplete="off"
                        placeholder={importTab === "cc" ? "sk-ant-ort01-..." : "rt_..."}
                        value={refreshToken}
                        onChange={(e) => setRefreshToken(e.target.value)}
                      />
                    </label>
                  )}

                  {importTab === "codex" && (
                    <label className="sub-field">
                      ChatGPT Account ID（可选，JWT 自动提取）
                      <input
                        id="import-account-id"
                        placeholder="留空则从 JWT 自动解析 chatgpt_account_id"
                        value={accountId}
                        onChange={(e) => setAccountId(e.target.value)}
                      />
                    </label>
                  )}
                </>
              ) : (
                <label className="sub-field full">
                  粘贴订阅配置（支持 JSON、JSON 数组、.env 环境变量块，或每行 `备注 | BaseURL | Key`）
                  <textarea
                    id="import-payload"
                    required
                    placeholder={
                      importTab === "cc"
                        ? '粘贴 ~/.claude/.credentials.json 或 ~/.claude/settings.json 的完整 JSON，或每行一个 Token'
                        : importTab === "codex"
                          ? '粘贴 ~/.codex/auth.json 的完整 JSON，或每行一个 OPENAI_API_KEY'
                          : '[\n  { "label": "中继 A", "base_url": "https://relay-a.example.com/v1", "api_key": "sk-..." },\n  { "label": "中继 B", "base_url": "https://relay-b.example.com/v1", "api_key": "sk-..." }\n]'
                    }
                    value={pastePayload}
                    onChange={(e) => setPastePayload(e.target.value)}
                  />
                </label>
              )}
            </div>

            <details className="sub-advanced">
              <summary>高级选项（独立出口代理 / 并发上限 / 5 小时软上限）</summary>
              <div className="sub-form-grid">
                <label className="sub-field">
                  出口代理 URL（http / https / socks5h）
                  <input
                    placeholder="http://user:pass@proxy.example.com:8080"
                    value={egressProxyUrl}
                    onChange={(e) => setEgressProxyUrl(e.target.value)}
                  />
                </label>
                <label className="sub-field">
                  单账号最大并发（默认 4）
                  <input
                    type="number"
                    min="1"
                    max="256"
                    placeholder="4"
                    value={maxConcurrency}
                    onChange={(e) => setMaxConcurrency(e.target.value)}
                  />
                </label>
                <label className="sub-field">
                  5 小时请求软上限（可选）
                  <input
                    type="number"
                    min="1"
                    placeholder="留空表示按上游返回头自动判断"
                    value={softLimit5h}
                    onChange={(e) => setSoftLimit5h(e.target.value)}
                  />
                </label>
              </div>
            </details>

            <div className="sub-form-footer">
              <p className="sub-hint">
                所有凭据在服务端使用 XChaCha20-Poly1305 加密落盘，绝不回传给浏览器或 Agent 沙箱。
                {data.allow_private_upstreams
                  ? " 当前允许局域网/本机 HTTP 兼容中继（Ollama/vLLM/New-API）。"
                  : " 外部中继默认要求 HTTPS（如需接入本机/局域网 HTTP 中继，可在服务端设置 OM_ALLOW_PRIVATE_RELAY_UPSTREAMS=1）。"}
              </p>
              <div style={{ display: "flex", gap: 8 }}>
                <button
                  type="button"
                  className="btn btn-sm btn-ghost"
                  onClick={() => setImportOpen(false)}
                >
                  取消
                </button>
                <button
                  type="submit"
                  id="confirm-import-subscription-btn"
                  className="btn btn-primary btn-sm"
                  disabled={busy}
                >
                  <Download size={13} />
                  <span>{busy ? "导入中…" : "确认导入到订阅池"}</span>
                </button>
              </div>
            </div>
          </form>
        </div>
      )}

      {data && data.pools.length === 0 ? (
        <div className="sub-empty">
          <div>
            <strong style={{ fontSize: 13.5 }}>尚未配置订阅池</strong>
            <p className="sub-hint" style={{ marginTop: 4 }}>
              导入 Claude Code (<code>cc</code>)、<code>Codex</code> 或 OpenAI / Anthropic 兼容 API 后，会话将自动通过宿主机加密代理轮换与故障切换。
            </p>
          </div>
          {canManage && data.pools_enabled && !importOpen && (
            <button
              type="button"
              className="btn btn-primary btn-sm"
              onClick={() => setImportOpen(true)}
            >
              <Download size={13} />
              <span>立即导入订阅</span>
            </button>
          )}
        </div>
      ) : (
        <div className="sub-pool-list" id="subscription-pool-list">
          {(data?.pools ?? []).map((detail) => (
            <div className="sub-pool-card" key={detail.pool.id} data-pool-id={detail.pool.id}>
              <div className="sub-pool-head">
                <div className="sub-pool-meta">
                  <div className="sub-pool-name">
                    <strong>{detail.pool.name}</strong>
                    <span className="sub-badge accent">{detail.pool.provider}</span>
                    {detail.pool.is_default && <span className="sub-badge ok">默认池</span>}
                    {!detail.pool.enabled && <span className="sub-badge warn">已停用</span>}
                  </div>
                  <div className="sub-pool-sub">
                    {detail.accounts.length} 个账号 · 排空阈值 {detail.pool.drain_threshold_pct}%
                    {detail.next_recovery_at
                      ? ` · 最早恢复：${formatRemaining(detail.next_recovery_at)}`
                      : ""}
                  </div>
                </div>

                {canManage && (
                  <div className="sub-pool-controls">
                    <select
                      aria-label="路由策略"
                      value={detail.pool.strategy}
                      disabled={busy}
                      onChange={(e) =>
                        void runAction(() =>
                          api.pools.updatePool(detail.pool.id, {
                            strategy: e.target.value as PoolStrategy,
                          }),
                        )
                      }
                    >
                      {(Object.keys(STRATEGY_LABELS) as PoolStrategy[]).map((s) => (
                        <option key={s} value={s}>
                          {STRATEGY_LABELS[s]}
                        </option>
                      ))}
                    </select>
                    <select
                      aria-label="会话保持"
                      value={detail.pool.session_affinity}
                      disabled={busy}
                      onChange={(e) =>
                        void runAction(() =>
                          api.pools.updatePool(detail.pool.id, {
                            session_affinity: e.target.value as SessionAffinity,
                          }),
                        )
                      }
                    >
                      {(Object.keys(AFFINITY_LABELS) as SessionAffinity[]).map((a) => (
                        <option key={a} value={a}>
                          {AFFINITY_LABELS[a]}
                        </option>
                      ))}
                    </select>
                    <select
                      aria-label="限流排位"
                      value={detail.pool.rate_limit_placement}
                      disabled={busy}
                      onChange={(e) =>
                        void runAction(() =>
                          api.pools.updatePool(detail.pool.id, {
                            rate_limit_placement: e.target.value as RateLimitPlacement,
                          }),
                        )
                      }
                    >
                      {(Object.keys(RATE_LIMIT_LABELS) as RateLimitPlacement[]).map((r) => (
                        <option key={r} value={r}>
                          {RATE_LIMIT_LABELS[r]}
                        </option>
                      ))}
                    </select>
                    {!detail.pool.is_default && (
                      <button
                        type="button"
                        className="btn btn-sm"
                        disabled={busy}
                        onClick={() =>
                          void runAction(
                            () => api.pools.updatePool(detail.pool.id, { make_default: true }),
                            `已将「${detail.pool.name}」设为 ${detail.pool.provider} 默认池`,
                          )
                        }
                      >
                        设为默认
                      </button>
                    )}
                    <button
                      type="button"
                      className="btn btn-sm"
                      disabled={busy}
                      onClick={() =>
                        void runAction(() =>
                          api.pools.updatePool(detail.pool.id, { enabled: !detail.pool.enabled }),
                        )
                      }
                    >
                      {detail.pool.enabled ? "停用" : "启用"}
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm btn-danger"
                      disabled={busy}
                      title="删除整个订阅池"
                      onClick={() =>
                        void runAction(
                          () => api.pools.deletePool(detail.pool.id),
                          `已删除订阅池「${detail.pool.name}」`,
                        )
                      }
                    >
                      <Trash2 size={12} />
                    </button>
                  </div>
                )}
              </div>

              {detail.accounts.length === 0 ? (
                <p className="sub-hint">该订阅池中暂无账号，点击上方「导入订阅」添加。</p>
              ) : (
                <div className="sub-account-list">
                  {detail.accounts.map((item, idx) => {
                    const badge = accountStateBadge(item);
                    const isEditing =
                      editingAccount?.poolId === detail.pool.id &&
                      editingAccount?.accountId === item.account.id;
                    return (
                      <div
                        key={item.account.id}
                        className={`sub-account-row ${item.active ? "active-account" : ""} ${
                          !item.account.enabled ? "disabled-account" : ""
                        }`}
                      >
                        <div className="sub-account-main">
                          <div className="sub-account-top">
                            <span className="sub-account-rank">#{idx + 1}</span>
                            <strong>{item.account.label}</strong>
                            <span className="sub-badge">{KIND_LABELS[item.account.kind]}</span>
                            <span className={`sub-badge ${badge.tone}`}>{badge.text}</span>
                            {item.has_refresh_token && <span className="sub-badge ok">自动续期</span>}
                            {item.auth_mode === "bearer" && <span className="sub-badge">Bearer</span>}
                            {item.auth_mode === "x_api_key" && <span className="sub-badge">x-api-key</span>}
                            {item.account.has_egress_proxy && <span className="sub-badge">独立代理</span>}
                          </div>
                          <div className="sub-account-sub">
                            {item.account.upstream_base_url && `${item.account.upstream_base_url} · `}
                            并发 {item.in_flight}/{item.account.max_concurrency} · 5h 请求 {item.requests_in_window}
                            {item.account.soft_limit_requests_5h
                              ? `/${item.account.soft_limit_requests_5h}`
                              : ""}
                            {item.window_used_pct !== undefined
                              ? ` · 窗口占用 ${Math.round(item.window_used_pct)}%`
                              : ""}
                            {item.oauth_account_id ? ` · Account ${item.oauth_account_id}` : ""}
                            {item.token_expires_at ? ` · 令牌到期 ${formatTimeShort(item.token_expires_at)}` : ""}
                            {item.state.status === "auth_failed" ? ` · 原因：${item.state.message}` : ""}
                            {(item.state.status === "draining" || item.state.status === "exhausted")
                              ? ` · ${item.state.reason}`
                              : ""}
                          </div>
                        </div>

                        {canManage && (
                          <div className="sub-account-actions">
                            <button
                              type="button"
                              className="btn btn-sm btn-ghost"
                              disabled={busy || idx === 0}
                              title="提高优先级"
                              onClick={() => handleMoveAccount(detail, idx, -1)}
                            >
                              <ArrowUp size={12} />
                            </button>
                            <button
                              type="button"
                              className="btn btn-sm btn-ghost"
                              disabled={busy || idx === detail.accounts.length - 1}
                              title="降低优先级"
                              onClick={() => handleMoveAccount(detail, idx, 1)}
                            >
                              <ArrowDown size={12} />
                            </button>
                            <button
                              type="button"
                              className="btn btn-sm"
                              disabled={busy}
                              title="手动切走当前流量到下一个账号"
                              onClick={() =>
                                void runAction(
                                  () => api.pools.switchAway(detail.pool.id, item.account.id),
                                  `已将流量从「${item.account.label}」切出`,
                                )
                              }
                            >
                              <Shuffle size={12} />
                              <span>切号</span>
                            </button>
                            {item.state.status !== "ready" && (
                              <button
                                type="button"
                                className="btn btn-sm"
                                disabled={busy}
                                title="清除冷却或认证错误并恢复就绪"
                                onClick={() =>
                                  void runAction(
                                    () => api.pools.resetAccount(detail.pool.id, item.account.id),
                                    `已重置「${item.account.label}」为就绪状态`,
                                  )
                                }
                              >
                                <RotateCcw size={12} />
                                <span>重置</span>
                              </button>
                            )}
                            <button
                              type="button"
                              className="btn btn-sm"
                              disabled={busy}
                              onClick={() => {
                                if (isEditing) {
                                  setEditingAccount(null);
                                } else {
                                  setEditingAccount({
                                    poolId: detail.pool.id,
                                    accountId: item.account.id,
                                  });
                                  setReplacementKey("");
                                  setReplacementRefresh("");
                                }
                              }}
                            >
                              <KeyRound size={12} />
                              <span>换密钥</span>
                            </button>
                            <button
                              type="button"
                              className="btn btn-sm"
                              disabled={busy}
                              onClick={() =>
                                void runAction(() =>
                                  api.pools.updateAccount(detail.pool.id, item.account.id, {
                                    enabled: !item.account.enabled,
                                  }),
                                )
                              }
                            >
                              {item.account.enabled ? "停用" : "启用"}
                            </button>
                            <button
                              type="button"
                              className="btn btn-sm btn-danger"
                              disabled={busy}
                              title="删除该订阅账号"
                              onClick={() =>
                                void runAction(
                                  () => api.pools.deleteAccount(detail.pool.id, item.account.id),
                                  `已删除账号「${item.account.label}」`,
                                )
                              }
                            >
                              <Trash2 size={12} />
                            </button>
                          </div>
                        )}

                        {isEditing && (
                          <form
                            className="sub-inline-edit"
                            onSubmit={(e) => {
                              e.preventDefault();
                              if (!replacementKey.trim()) return;
                              void runAction(async () => {
                                await api.pools.updateAccount(detail.pool.id, item.account.id, {
                                  api_key: replacementKey.trim(),
                                  refresh_token: replacementRefresh.trim() || undefined,
                                });
                                setEditingAccount(null);
                                setReplacementKey("");
                                setReplacementRefresh("");
                              }, `已更新「${item.account.label}」凭据并清除历史错误`);
                            }}
                          >
                            <input
                              type="password"
                              required
                              autoComplete="off"
                              placeholder="输入新的 API Key 或 OAuth Access Token"
                              value={replacementKey}
                              onChange={(e) => setReplacementKey(e.target.value)}
                            />
                            {(item.account.kind === "claude_oauth" ||
                              item.account.kind === "codex_oauth") && (
                              <input
                                type="password"
                                autoComplete="off"
                                placeholder="新的 Refresh Token（可选）"
                                value={replacementRefresh}
                                onChange={(e) => setReplacementRefresh(e.target.value)}
                              />
                            )}
                            <button type="submit" className="btn btn-primary btn-sm" disabled={busy}>
                              保存新凭据
                            </button>
                            <button
                              type="button"
                              className="btn btn-sm btn-ghost"
                              onClick={() => setEditingAccount(null)}
                            >
                              取消
                            </button>
                          </form>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          ))}
        </div>
      )}
    </section>
  );
}
