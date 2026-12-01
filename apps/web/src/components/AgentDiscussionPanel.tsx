import {
  AlertTriangle,
  ArrowLeft,
  ArrowUpRight,
  Bot,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Hash,
  Link2,
  Loader2,
  MessageSquare,
  MessagesSquare,
  PauseCircle,
  Play,
  Plus,
  Scale,
  SearchCheck,
  Send,
  Sparkles,
  Square,
  UserRound,
  X,
} from "lucide-react";
import { Fragment, useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import { useAndroidBackStack } from "../desktop/device";
import {
  DISCUSSION_MODE_META,
  DISCUSSION_STATUS_LABELS,
  formatDiscussionTime,
  type AgentDiscussion,
  type DiscussionDetail,
  type DiscussionMode,
  type DiscussionStatus,
  type DiscussionsClient,
} from "../protocol/discussionsClient";
import type { TeamAssistant, TeamRoom } from "../protocol/teamClient";
import { MarkdownContent } from "./MarkdownContent";
import "./agent-discussion.css";

export interface AgentDiscussionPanelProps {
  client: DiscussionsClient;
  assistants: TeamAssistant[];
  rooms: TeamRoom[];
  revision: number;
  canWrite: boolean;
  initialTopic?: string;
  initialBoardCardId?: string;
  initialDiscussionId?: string;
  onClearInitial?: () => void;
  onOpenThread?: (roomId: string, threadId: string, title: string) => void;
  onOpenSession?: (sessionId: string) => void;
}

type FilterScope = "all" | "active" | "settled";

const MIN_PARTICIPANTS = 2;
const MAX_PARTICIPANTS = 6;
const MAX_TOTAL_ROUNDS = 12;
const TONE_COUNT = 6;

const MODE_OPTIONS: { value: DiscussionMode; icon: typeof MessagesSquare }[] = [
  { value: "round_robin", icon: MessagesSquare },
  { value: "debate", icon: Scale },
  { value: "review", icon: SearchCheck },
];

function toneIndexFor(key: string): number {
  let hash = 0;
  for (let i = 0; i < key.length; i += 1) {
    hash = (hash * 31 + key.charCodeAt(i)) >>> 0;
  }
  return hash % TONE_COUNT;
}

function explain(err: unknown, fallback: string): string {
  return err instanceof Error ? err.message : fallback;
}

function StatusBadge({ status }: { status: DiscussionStatus }) {
  const label = DISCUSSION_STATUS_LABELS[status];
  return (
    <span className={`disc-status disc-status-${status}`}>
      {status === "running" && <span className="disc-pulse-dot" aria-hidden="true" />}
      {status === "paused" && <PauseCircle size={12} aria-hidden="true" />}
      {status === "completed" && <CheckCircle2 size={12} aria-hidden="true" />}
      {status === "stopped" && <Square size={10} fill="currentColor" aria-hidden="true" />}
      {status === "failed" && <AlertTriangle size={12} aria-hidden="true" />}
      <span>{label}</span>
    </span>
  );
}

export function AgentDiscussionPanel({
  client,
  assistants,
  rooms,
  revision,
  canWrite,
  initialTopic,
  initialBoardCardId,
  initialDiscussionId,
  onClearInitial,
  onOpenThread,
  onOpenSession,
}: AgentDiscussionPanelProps) {
  const channels = useMemo(() => rooms.filter((r) => r.kind === "channel"), [rooms]);
  const defaultRoomId = useMemo(
    () =>
      channels.find((r) => /大厅|lobby/i.test(r.title))?.id ??
      channels[0]?.id ??
      "",
    [channels],
  );
  const assistantById = useMemo(
    () => new Map(assistants.map((a) => [a.id, a])),
    [assistants],
  );
  const roomById = useMemo(() => new Map(rooms.map((r) => [r.id, r])), [rooms]);

  const [discussions, setDiscussions] = useState<AgentDiscussion[] | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(initialDiscussionId ?? null);
  const [detail, setDetail] = useState<DiscussionDetail | null>(null);
  const [filter, setFilter] = useState<FilterScope>("all");
  const [mobileDetail, setMobileDetail] = useState(Boolean(initialDiscussionId));

  // New discussion collapsible form state
  const [composerOpen, setComposerOpen] = useState(false);
  const [topic, setTopic] = useState("");
  const [selectedAssistants, setSelectedAssistants] = useState<string[]>([]);
  const [mode, setMode] = useState<DiscussionMode>("round_robin");
  const [maxRounds, setMaxRounds] = useState(3);
  const [roomId, setRoomId] = useState("");
  const [boardCardId, setBoardCardId] = useState<string | undefined>();

  // Human interjection & action states
  const [interjection, setInterjection] = useState("");
  const [starting, setStarting] = useState(false);
  const [acting, setActing] = useState(false);
  const [sendingInterjection, setSendingInterjection] = useState(false);
  const [error, setError] = useState("");
  const [manualTick, setManualTick] = useState(0);

  const summaryRef = useRef<HTMLDivElement>(null);

  useAndroidBackStack(() => {
    if (composerOpen) {
      setComposerOpen(false);
      return true;
    }
    if (mobileDetail) {
      setMobileDetail(false);
      return true;
    }
    return false;
  });

  const bump = useCallback(() => setManualTick((n) => n + 1), []);

  // Keep default room initialized once rooms arrive
  useEffect(() => {
    if (!roomId && defaultRoomId) {
      setRoomId(defaultRoomId);
    }
  }, [roomId, defaultRoomId]);

  // Pre-select first 2 assistants when composer opens with no selection yet
  useEffect(() => {
    if (composerOpen && selectedAssistants.length === 0 && assistants.length >= MIN_PARTICIPANTS) {
      setSelectedAssistants(assistants.slice(0, MIN_PARTICIPANTS).map((a) => a.id));
    }
  }, [composerOpen, selectedAssistants.length, assistants]);

  // Consume external handoff (e.g. "查看讨论" or "多 Agent 讨论" from Team Kanban card)
  useEffect(() => {
    if (initialDiscussionId) {
      setComposerOpen(false);
      setFilter("all");
      setSelectedId(initialDiscussionId);
      setMobileDetail(true);
      setError("");
      onClearInitial?.();
      return;
    }
    if (!canWrite) return;
    if (!initialTopic && !initialBoardCardId) return;
    setComposerOpen(true);
    setMobileDetail(true);
    setError("");
    if (initialTopic) setTopic(initialTopic);
    if (initialBoardCardId) setBoardCardId(initialBoardCardId);
    if (selectedAssistants.length < MIN_PARTICIPANTS && assistants.length >= MIN_PARTICIPANTS) {
      setSelectedAssistants(assistants.slice(0, MIN_PARTICIPANTS).map((a) => a.id));
    }
    onClearInitial?.();
  }, [
    canWrite,
    initialDiscussionId,
    initialTopic,
    initialBoardCardId,
    assistants,
    selectedAssistants.length,
    onClearInitial,
  ]);

  // Fetch discussions list
  useEffect(() => {
    const ctrl = new AbortController();
    client
      .list(undefined, ctrl.signal)
      .then((items) => {
        if (ctrl.signal.aborted) return;
        setDiscussions(items);
        setSelectedId((current) =>
          current && items.some((d) => d.id === current) ? current : (items[0]?.id ?? null),
        );
      })
      .catch((err) => {
        if (!ctrl.signal.aborted) setError(explain(err, "读取多 Agent 讨论列表失败"));
      });
    return () => ctrl.abort();
  }, [client, revision, manualTick]);

  // Fetch selected discussion detail
  useEffect(() => {
    if (!selectedId) {
      setDetail(null);
      return;
    }
    const ctrl = new AbortController();
    client
      .detail(selectedId, ctrl.signal)
      .then((data) => {
        if (!ctrl.signal.aborted) setDetail(data);
      })
      .catch((err) => {
        if (!ctrl.signal.aborted) setError(explain(err, "读取讨论详情失败"));
      });
    return () => ctrl.abort();
  }, [client, selectedId, revision, manualTick]);

  const activeDetail = detail && detail.discussion.id === selectedId ? detail : null;
  const activeDiscussion =
    activeDetail?.discussion ?? discussions?.find((d) => d.id === selectedId) ?? null;

  // Lightweight fallback refresh while selected discussion is actively running
  useEffect(() => {
    if (activeDiscussion?.status !== "running") return;
    const timer = window.setInterval(() => {
      bump();
    }, 4_000);
    return () => window.clearInterval(timer);
  }, [activeDiscussion?.status, bump]);

  const filteredDiscussions = useMemo(() => {
    const items = discussions ?? [];
    if (filter === "active") {
      return items.filter((d) => d.status === "running" || d.status === "paused");
    }
    if (filter === "settled") {
      return items.filter(
        (d) => d.status === "completed" || d.status === "stopped" || d.status === "failed",
      );
    }
    return items;
  }, [discussions, filter]);

  const activeCount = useMemo(
    () => (discussions ?? []).filter((d) => d.status === "running" || d.status === "paused").length,
    [discussions],
  );

  function toggleAssistant(id: string) {
    setSelectedAssistants((prev) => {
      if (prev.includes(id)) {
        return prev.filter((item) => item !== id);
      }
      if (prev.length >= MAX_PARTICIPANTS) {
        return prev;
      }
      return [...prev, id];
    });
  }

  async function handleStart(event: FormEvent) {
    event.preventDefault();
    if (!canWrite || starting) return;
    const trimmed = topic.trim();
    if (!trimmed) {
      setError("请输入要讨论的议题内容。");
      return;
    }
    if (selectedAssistants.length < MIN_PARTICIPANTS) {
      setError(`请至少选择 ${MIN_PARTICIPANTS} 位参与讨论的助手。`);
      return;
    }
    setStarting(true);
    setError("");
    try {
      const created = await client.start({
        topic: trimmed,
        participant_ids: selectedAssistants,
        mode,
        max_rounds: maxRounds,
        room_id: roomId || undefined,
        board_card_id: boardCardId,
      });
      setTopic("");
      setBoardCardId(undefined);
      setComposerOpen(false);
      setSelectedId(created.id);
      setMobileDetail(true);
      setDiscussions((prev) => [created, ...(prev ?? []).filter((d) => d.id !== created.id)]);
      setDetail({ discussion: created, turns: [] });
      bump();
    } catch (err) {
      setError(explain(err, "发起多 Agent 讨论失败"));
    } finally {
      setStarting(false);
    }
  }

  async function handleInterject(event?: FormEvent) {
    event?.preventDefault();
    if (!canWrite || !activeDiscussion || sendingInterjection || !interjection.trim()) return;
    setSendingInterjection(true);
    setError("");
    try {
      const turn = await client.interject(activeDiscussion.id, interjection.trim());
      setInterjection("");
      setDetail((prev) =>
        prev && prev.discussion.id === activeDiscussion.id
          ? { ...prev, turns: [...prev.turns, turn] }
          : prev,
      );
      bump();
    } catch (err) {
      setError(explain(err, "发送人工插话失败"));
    } finally {
      setSendingInterjection(false);
    }
  }

  async function handleStop() {
    if (!canWrite || !activeDiscussion || acting) return;
    setActing(true);
    setError("");
    try {
      const updated = await client.stop(activeDiscussion.id);
      setDetail((prev) =>
        prev && prev.discussion.id === updated.id ? { ...prev, discussion: updated } : prev,
      );
      setDiscussions((prev) =>
        prev ? prev.map((d) => (d.id === updated.id ? updated : d)) : prev,
      );
      bump();
    } catch (err) {
      setError(explain(err, "停止讨论失败"));
    } finally {
      setActing(false);
    }
  }

  async function handleContinue(extraRounds: number) {
    if (!canWrite || !activeDiscussion || acting) return;
    setActing(true);
    setError("");
    try {
      const updated = await client.continueRounds(activeDiscussion.id, extraRounds);
      setDetail((prev) =>
        prev && prev.discussion.id === updated.id ? { ...prev, discussion: updated } : prev,
      );
      setDiscussions((prev) =>
        prev ? prev.map((d) => (d.id === updated.id ? updated : d)) : prev,
      );
      bump();
    } catch (err) {
      setError(explain(err, "继续讨论失败"));
    } finally {
      setActing(false);
    }
  }

  function assistantLabel(id: string): string {
    return assistantById.get(id)?.name ?? "空间助手";
  }

  const displayTurns = useMemo(
    () => (activeDetail?.turns ?? []).filter((t) => t.speaker_kind !== "summary"),
    [activeDetail],
  );
  const summaryTurn = useMemo(
    () =>
      [...(activeDetail?.turns ?? [])]
        .reverse()
        .find((t) => t.speaker_kind === "summary"),
    [activeDetail],
  );
  const summaryText = activeDiscussion?.summary ?? summaryTurn?.content;

  const isRunning = activeDiscussion?.status === "running";
  const canContinue =
    canWrite &&
    activeDiscussion != null &&
    !isRunning &&
    activeDiscussion.current_round < MAX_TOTAL_ROUNDS;

  const progressPct = activeDiscussion
    ? Math.min(
        100,
        Math.round(
          (Math.max(1, activeDiscussion.current_round) / Math.max(1, activeDiscussion.max_rounds)) *
            100,
        ),
      )
    : 0;

  return (
    <div
      id="agent-discussions"
      className={`disc-panel ${mobileDetail ? "disc-mobile-detail" : ""}`}
    >
      <div className="disc-toolbar">
        <div className="disc-toolbar-left">
          <div className="disc-filter-pills" role="group" aria-label="讨论状态筛选">
            <button
              type="button"
              className={filter === "all" ? "selected" : ""}
              aria-pressed={filter === "all"}
              onClick={() => setFilter("all")}
            >
              全部
              <span>{discussions?.length ?? 0}</span>
            </button>
            <button
              type="button"
              className={filter === "active" ? "selected" : ""}
              aria-pressed={filter === "active"}
              onClick={() => setFilter("active")}
            >
              进行中
              <span>{activeCount}</span>
            </button>
            <button
              type="button"
              className={filter === "settled" ? "selected" : ""}
              aria-pressed={filter === "settled"}
              onClick={() => setFilter("settled")}
            >
              已结束
              <span>{Math.max(0, (discussions?.length ?? 0) - activeCount)}</span>
            </button>
          </div>
        </div>
        {canWrite && (
          <button
            type="button"
            className={`btn btn-sm ${composerOpen ? "btn-ghost" : "btn-primary"} disc-new-btn`}
            aria-expanded={composerOpen}
            onClick={() => {
              setComposerOpen((open) => !open);
              if (!composerOpen) setMobileDetail(true);
              setError("");
            }}
          >
            {composerOpen ? <ChevronUp size={15} /> : <Plus size={15} />}
            <span>{composerOpen ? "收起发起表单" : "发起多 Agent 讨论"}</span>
          </button>
        )}
      </div>

      {error && (
        <div className="error-banner disc-error" role="alert">
          <span>{error}</span>
          <button
            type="button"
            className="icon-btn"
            aria-label="关闭错误提示"
            onClick={() => setError("")}
          >
            <X size={14} />
          </button>
        </div>
      )}

      <div className="disc-layout">
        <aside className="disc-list-pane" aria-label="多 Agent 讨论列表">
          {discussions === null ? (
            <div className="disc-empty">
              <Loader2 size={20} className="disc-spin" />
              <p>正在读取讨论列表…</p>
            </div>
          ) : filteredDiscussions.length === 0 ? (
            <div className="disc-empty">
              <div className="disc-empty-icon">
                <MessagesSquare size={24} strokeWidth={1.6} />
              </div>
              <strong>
                {filter === "all" ? "还没有多 Agent 讨论" : "当前筛选下暂无讨论"}
              </strong>
              <p>选择 2–6 位空间助手，围绕技术方案、代码评审或关键决策展开多轮圆桌对话。</p>
              {canWrite && filter === "all" && (
                <button
                  type="button"
                  className="btn btn-primary btn-sm"
                  onClick={() => {
                    setComposerOpen(true);
                    setMobileDetail(true);
                  }}
                >
                  <Plus size={14} />
                  <span>发起首场讨论</span>
                </button>
              )}
            </div>
          ) : (
            <ul className="disc-list">
              {filteredDiscussions.map((item) => {
                const selected = item.id === selectedId && !composerOpen;
                const modeMeta = DISCUSSION_MODE_META[item.mode];
                return (
                  <li key={item.id}>
                    <button
                      type="button"
                      className={`disc-list-card ${selected ? "selected" : ""}`}
                      aria-current={selected ? "true" : undefined}
                      onClick={() => {
                        setSelectedId(item.id);
                        setComposerOpen(false);
                        setMobileDetail(true);
                        setError("");
                      }}
                    >
                      <div className="disc-list-top">
                        <StatusBadge status={item.status} />
                        <span className="disc-round-chip">
                          {item.current_round}/{item.max_rounds} 轮
                        </span>
                      </div>
                      <strong className="disc-list-topic">{item.topic}</strong>
                      <div className="disc-list-participants">
                        {item.participant_ids.slice(0, 4).map((pid) => (
                          <span
                            key={pid}
                            className={`disc-participant-chip disc-tone-${toneIndexFor(pid)}`}
                          >
                            <span className="disc-dot" aria-hidden="true" />
                            <span>{assistantLabel(pid)}</span>
                          </span>
                        ))}
                        {item.participant_ids.length > 4 && (
                          <span className="disc-participant-more">
                            +{item.participant_ids.length - 4}
                          </span>
                        )}
                      </div>
                      <div className="disc-list-foot">
                        <span className="disc-mode-tag">{modeMeta.label}</span>
                        <time dateTime={new Date(item.updated_at).toISOString()}>
                          {formatDiscussionTime(item.updated_at)}
                        </time>
                      </div>
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </aside>

        <section className="disc-stage" aria-label="讨论详情与控制面板">
          <button
            type="button"
            className="btn btn-sm btn-ghost disc-mobile-back"
            onClick={() => {
              setMobileDetail(false);
              setComposerOpen(false);
            }}
          >
            <ArrowLeft size={15} />
            <span>返回讨论列表</span>
          </button>

          {canWrite && composerOpen && (
            <form
              className="disc-composer-card"
              aria-label="发起多 Agent 讨论"
              onSubmit={(e) => void handleStart(e)}
            >
              <header className="disc-composer-head">
                <div>
                  <h2>
                    <Sparkles size={17} />
                    <span>发起多 Agent 讨论</span>
                  </h2>
                  <p>让多位助手以圆桌、辩论或评审模式多轮交锋，自动收敛共识结论。</p>
                </div>
                <button
                  type="button"
                  className="icon-btn"
                  aria-label="收起表单"
                  onClick={() => setComposerOpen(false)}
                >
                  <ChevronDown size={16} />
                </button>
              </header>

              {boardCardId && (
                <div className="disc-linked-card">
                  <Link2 size={14} />
                  <span>已关联看板卡片</span>
                  <button
                    type="button"
                    className="icon-btn"
                    aria-label="移除关联卡片"
                    onClick={() => setBoardCardId(undefined)}
                  >
                    <X size={13} />
                  </button>
                </div>
              )}

              <div className="disc-field">
                <div className="disc-field-head">
                  <span className="disc-field-label">选择参与助手（2–6 位，按点击顺序发言）</span>
                  <span className="disc-field-counter">
                    已选 {selectedAssistants.length} / {MAX_PARTICIPANTS}
                  </span>
                </div>
                {assistants.length < MIN_PARTICIPANTS ? (
                  <div className="disc-hint-box" role="note">
                    <Bot size={16} />
                    <span>
                      当前空间仅有 {assistants.length} 位助手。请先在「空间助手」中至少配置{" "}
                      {MIN_PARTICIPANTS} 位助手，即可开启多 Agent 讨论。
                    </span>
                  </div>
                ) : (
                  <div className="disc-assistant-pills" role="group" aria-label="参与助手列表">
                    {assistants.map((a) => {
                      const order = selectedAssistants.indexOf(a.id);
                      const picked = order !== -1;
                      const limitReached = !picked && selectedAssistants.length >= MAX_PARTICIPANTS;
                      return (
                        <button
                          key={a.id}
                          type="button"
                          className={`disc-assistant-pill disc-tone-${toneIndexFor(a.id)} ${
                            picked ? "selected" : ""
                          }`}
                          aria-pressed={picked}
                          disabled={starting || limitReached}
                          title={a.description}
                          onClick={() => toggleAssistant(a.id)}
                        >
                          <span className="disc-pill-avatar" aria-hidden="true">
                            {picked ? `#${order + 1}` : Array.from(a.name.trim())[0] ?? "A"}
                          </span>
                          <span className="disc-pill-text">
                            <strong>{a.name}</strong>
                            <small>{a.description}</small>
                          </span>
                          {picked && <Check size={14} className="disc-pill-check" />}
                        </button>
                      );
                    })}
                  </div>
                )}
              </div>

              <label className="disc-field">
                <span className="disc-field-label">讨论议题</span>
                <textarea
                  className="input disc-textarea"
                  rows={3}
                  maxLength={4000}
                  required
                  disabled={starting}
                  placeholder="例如：评估使用 SQLite WAL + 内存队列 vs Redis 实现任务调度的架构取舍，并给出迁移方案…"
                  value={topic}
                  onChange={(e) => setTopic(e.target.value)}
                />
              </label>

              <div className="disc-field">
                <span className="disc-field-label">讨论模式</span>
                <div className="disc-mode-grid" role="radiogroup" aria-label="讨论模式">
                  {MODE_OPTIONS.map(({ value, icon: ModeIcon }) => {
                    const meta = DISCUSSION_MODE_META[value];
                    const active = mode === value;
                    return (
                      <button
                        key={value}
                        type="button"
                        role="radio"
                        aria-checked={active}
                        className={`disc-mode-card ${active ? "selected" : ""}`}
                        disabled={starting}
                        onClick={() => setMode(value)}
                      >
                        <div className="disc-mode-card-head">
                          <ModeIcon size={15} />
                          <strong>{meta.label}</strong>
                        </div>
                        <small>{meta.description}</small>
                      </button>
                    );
                  })}
                </div>
              </div>

              <div className="disc-form-row">
                <div className="disc-field">
                  <div className="disc-field-head">
                    <label htmlFor="disc-rounds-range" className="disc-field-label">
                      最大讨论轮数
                    </label>
                    <span className="disc-rounds-value">{maxRounds} 轮</span>
                  </div>
                  <div className="disc-rounds-control">
                    <input
                      id="disc-rounds-range"
                      aria-label="讨论轮次"
                      type="range"
                      min={1}
                      max={6}
                      step={1}
                      disabled={starting}
                      value={maxRounds}
                      onChange={(e) => setMaxRounds(Number(e.target.value))}
                    />
                    <div className="disc-rounds-steps" aria-hidden="true">
                      {[1, 2, 3, 4, 5, 6].map((n) => (
                        <button
                          key={n}
                          type="button"
                          tabIndex={-1}
                          className={maxRounds === n ? "selected" : ""}
                          disabled={starting}
                          onClick={() => setMaxRounds(n)}
                        >
                          {n}
                        </button>
                      ))}
                    </div>
                  </div>
                </div>

                <label className="disc-field">
                  <span className="disc-field-label">同步到频道</span>
                  <select
                    className="select"
                    aria-label="选择讨论频道"
                    disabled={starting}
                    value={roomId}
                    onChange={(e) => setRoomId(e.target.value)}
                  >
                    {channels.length === 0 && <option value="">默认频道（大厅）</option>}
                    {channels.map((ch) => (
                      <option key={ch.id} value={ch.id}>
                        # {ch.title}
                      </option>
                    ))}
                  </select>
                </label>
              </div>

              <div className="disc-composer-actions">
                <button
                  type="button"
                  className="btn btn-sm btn-ghost"
                  disabled={starting}
                  onClick={() => setComposerOpen(false)}
                >
                  取消
                </button>
                <button
                  type="submit"
                  className="btn btn-sm btn-primary"
                  disabled={
                    starting ||
                    !topic.trim() ||
                    selectedAssistants.length < MIN_PARTICIPANTS
                  }
                >
                  {starting ? <Loader2 size={14} className="disc-spin" /> : <Play size={14} />}
                  <span>{starting ? "正在启动圆桌…" : "开始多 Agent 讨论"}</span>
                </button>
              </div>
            </form>
          )}

          {!activeDiscussion ? (
            !composerOpen && (
              <div className="disc-stage-empty">
                <div className="disc-empty-icon">
                  <MessagesSquare size={30} strokeWidth={1.5} />
                </div>
                <h3>选择一场讨论，或发起新的多 Agent 圆桌</h3>
                <p>
                  多位不同专长的 Agent 将在独立会话中逐轮交流、互审或辩论；你随时可以插话引导或提前中止。
                </p>
              </div>
            )
          ) : (
            <article className="disc-detail-shell">
              <header className="disc-detail-header">
                <div className="disc-detail-badges">
                  <StatusBadge status={activeDiscussion.status} />
                  <span className="disc-mode-tag">
                    {DISCUSSION_MODE_META[activeDiscussion.mode].label}
                  </span>
                  <span className="disc-round-chip">
                    第 {activeDiscussion.current_round} / {activeDiscussion.max_rounds} 轮
                  </span>
                  {roomById.get(activeDiscussion.room_id) && (
                    <span className="disc-room-chip">
                      <Hash size={12} />
                      {roomById.get(activeDiscussion.room_id)?.title}
                    </span>
                  )}
                </div>

                <h2 className="disc-detail-topic">{activeDiscussion.topic}</h2>

                <div className="disc-detail-participants">
                  {activeDiscussion.participant_ids.map((pid, idx) => (
                    <span
                      key={pid}
                      className={`disc-participant-chip disc-tone-${toneIndexFor(pid)}`}
                    >
                      <span className="disc-dot" aria-hidden="true" />
                      <span>
                        #{idx + 1} {assistantLabel(pid)}
                      </span>
                    </span>
                  ))}
                </div>

                <div className="disc-detail-actions">
                  {onOpenThread && (
                    <button
                      type="button"
                      className="btn btn-sm btn-ghost"
                      onClick={() =>
                        onOpenThread(
                          activeDiscussion.room_id,
                          activeDiscussion.thread_id,
                          activeDiscussion.topic.slice(0, 60),
                        )
                      }
                    >
                      <MessageSquare size={14} />
                      <span>查看原频道话题</span>
                    </button>
                  )}
                  {summaryText && (
                    <button
                      type="button"
                      className="btn btn-sm btn-ghost"
                      onClick={() =>
                        summaryRef.current?.scrollIntoView({ behavior: "smooth", block: "nearest" })
                      }
                    >
                      <Sparkles size={14} />
                      <span>跳至共识总结</span>
                    </button>
                  )}
                  {canWrite && isRunning && (
                    <button
                      type="button"
                      className="btn btn-sm btn-danger"
                      disabled={acting}
                      onClick={() => void handleStop()}
                    >
                      {acting ? <Loader2 size={14} className="disc-spin" /> : <Square size={12} />}
                      <span>停止讨论</span>
                    </button>
                  )}
                  {canContinue && (
                    <button
                      type="button"
                      className="btn btn-sm btn-primary"
                      disabled={acting}
                      onClick={() => void handleContinue(1)}
                    >
                      {acting ? <Loader2 size={14} className="disc-spin" /> : <Play size={13} />}
                      <span>继续 +1 轮</span>
                    </button>
                  )}
                </div>
              </header>

              {isRunning && (
                <div className="disc-live-banner" role="status" aria-live="polite">
                  <div className="disc-live-banner-row">
                    <span className="disc-live-label">
                      <Loader2 size={15} className="disc-spin" />
                      <strong>
                        {activeDiscussion.current_round > 0
                          ? `正在进行第 ${activeDiscussion.current_round}/${activeDiscussion.max_rounds} 轮讨论…`
                          : `正在准备第 1/${activeDiscussion.max_rounds} 轮讨论…`}
                      </strong>
                    </span>
                    <span className="disc-live-sub">支持随时在下方插话引导下一位发言助手</span>
                  </div>
                  <div className="disc-progress-track" aria-hidden="true">
                    <div
                      className="disc-progress-fill"
                      style={{ width: `${progressPct}%` }}
                    />
                  </div>
                </div>
              )}

              {activeDiscussion.error && (
                <div className="disc-alert-card" role="alert">
                  <AlertTriangle size={16} />
                  <div>
                    <strong>讨论出现异常</strong>
                    <p>{activeDiscussion.error}</p>
                  </div>
                </div>
              )}

              <div className="disc-turns-stream">
                {!activeDetail ? (
                  <div className="disc-empty">
                    <Loader2 size={18} className="disc-spin" />
                    <p>正在加载发言记录…</p>
                  </div>
                ) : displayTurns.length === 0 ? (
                  <div className="disc-empty">
                    <Bot size={22} />
                    <p>
                      {isRunning
                        ? "第一位助手正在思考并组织观点，请稍候…"
                        : "本场讨论尚未产生发言记录。"}
                    </p>
                  </div>
                ) : (
                  displayTurns.map((turn, idx) => {
                    const prevRound = idx > 0 ? displayTurns[idx - 1].round : null;
                    const showRoundDivider = turn.round > 0 && turn.round !== prevRound;
                    const isMember = turn.speaker_kind === "member";
                    const tone = toneIndexFor(turn.speaker_id ?? turn.speaker_name);
                    const time = new Date(turn.created_at);

                    return (
                      <Fragment key={turn.id}>
                        {showRoundDivider && (
                          <div className="disc-round-divider">
                            <span>第 {turn.round} 轮</span>
                          </div>
                        )}
                        <div
                          className={`disc-turn-card ${
                            isMember ? "disc-turn-member" : `disc-turn-assistant disc-tone-${tone}`
                          }`}
                        >
                          <div className="disc-turn-head">
                            <div className="disc-turn-speaker">
                              <span className="disc-turn-avatar" aria-hidden="true">
                                {isMember ? (
                                  <UserRound size={15} />
                                ) : (
                                  Array.from(turn.speaker_name.trim())[0]?.toUpperCase() ?? "A"
                                )}
                              </span>
                              <strong>{turn.speaker_name}</strong>
                              {isMember ? (
                                <span className="disc-member-tag">人工插话</span>
                              ) : (
                                <span className="disc-turn-round-tag">第 {turn.round} 轮</span>
                              )}
                              {turn.agreed && (
                                <span className="disc-consensus-chip" title="该助手表示已达成共识">
                                  <Check size={12} />
                                  <span>CONSENSUS · 已达共识</span>
                                </span>
                              )}
                            </div>
                            <time
                              dateTime={time.toISOString()}
                              title={time.toLocaleString()}
                              className="disc-turn-time"
                            >
                              {time.toLocaleTimeString([], {
                                hour: "2-digit",
                                minute: "2-digit",
                              })}
                            </time>
                          </div>

                          <div className="disc-turn-body">
                            <MarkdownContent text={turn.content} />
                          </div>

                          {turn.session_id && onOpenSession && (
                            <div className="disc-turn-footer">
                              <button
                                type="button"
                                className="disc-session-link"
                                onClick={() => onOpenSession(turn.session_id!)}
                              >
                                <span>查看 Agent 会话</span>
                                <ArrowUpRight size={13} />
                              </button>
                            </div>
                          )}
                        </div>
                      </Fragment>
                    );
                  })
                )}

                {summaryText && (
                  <section
                    ref={summaryRef}
                    className="disc-summary-card"
                    aria-label="最终共识总结"
                  >
                    <header className="disc-summary-head">
                      <span className="disc-summary-title">
                        <Sparkles size={16} />
                        <strong>最终共识总结</strong>
                      </span>
                      {summaryTurn?.agreed && (
                        <span className="disc-consensus-chip">
                          <CheckCircle2 size={12} />
                          <span>全员达成一致</span>
                        </span>
                      )}
                    </header>
                    <div className="disc-summary-body">
                      <MarkdownContent text={summaryText} />
                    </div>
                  </section>
                )}
              </div>

              {canWrite ? (
                <form
                  className="disc-interject-bar"
                  onSubmit={(e) => void handleInterject(e)}
                >
                  <textarea
                    className="disc-interject-input"
                    aria-label="人工插话内容"
                    rows={2}
                    maxLength={4000}
                    disabled={sendingInterjection}
                    placeholder={
                      isRunning || activeDiscussion.status === "paused"
                        ? "输入人工插话，下一位发言的 Agent 将立即采纳你的引导…（Enter 发送，Shift+Enter 换行）"
                        : "补充人工意见（点击「继续 +1 轮」后各 Agent 将围绕此意见继续讨论）…"
                    }
                    value={interjection}
                    onChange={(e) => setInterjection(e.target.value)}
                    onKeyDown={(e) => {
                      if (
                        e.key === "Enter" &&
                        !e.shiftKey &&
                        !e.nativeEvent.isComposing &&
                        e.nativeEvent.keyCode !== 229
                      ) {
                        e.preventDefault();
                        void handleInterject();
                      }
                    }}
                  />
                  <button
                    type="submit"
                    className="btn btn-primary disc-interject-send"
                    aria-label="发送人工插话"
                    disabled={sendingInterjection || !interjection.trim()}
                  >
                    {sendingInterjection ? (
                      <Loader2 size={15} className="disc-spin" />
                    ) : (
                      <Send size={15} />
                    )}
                    <span>插话</span>
                  </button>
                </form>
              ) : (
                <div className="disc-viewer-note">
                  当前为只读权限，可浏览多 Agent 讨论过程与最终共识总结。
                </div>
              )}
            </article>
          )}
        </section>
      </div>
    </div>
  );
}

export default AgentDiscussionPanel;
