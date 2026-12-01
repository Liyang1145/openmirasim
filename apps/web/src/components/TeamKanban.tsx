import {
  ArrowLeft,
  ArrowRight,
  ArrowUpRight,
  Bot,
  Check,
  GripVertical,
  Loader2,
  MessageSquare,
  Pencil,
  Plus,
  Search,
  Trash2,
  UserRound,
  Users,
  X,
} from "lucide-react";
import {
  useEffect,
  useMemo,
  useState,
  type DragEvent,
  type FormEvent,
  type KeyboardEvent,
} from "react";
import { useAndroidBackStack } from "../desktop/device";
import {
  BOARD_COLUMNS,
  BOARD_PRIORITIES,
  filterBoardCards,
  groupCardsByColumn,
  reorderCardsOptimistic,
  type BoardAssigneeFilter,
  type BoardCard,
  type BoardClient,
  type BoardColumn,
  type BoardPriority,
  type CreateBoardCardInput,
  type UpdateBoardCardInput,
} from "../protocol/boardClient";
import type { TeamAssistant } from "../protocol/teamClient";
import type { MemberRecord, SessionStatus, SessionSummary } from "../protocol/types";
import "./team-kanban.css";

export interface TeamKanbanProps {
  client: BoardClient;
  members: MemberRecord[];
  assistants: TeamAssistant[];
  sessions: SessionSummary[];
  revision: number;
  canWrite: boolean;
  canAdmin: boolean;
  currentMemberId: string;
  onOpenSession?: (sessionId: string) => void;
  onStartDiscussion?: (card: BoardCard) => void;
  onOpenDiscussion?: (discussionId: string) => void;
}

const COLUMN_META: Record<BoardColumn, { label: string; emptyHint: string }> = {
  todo: { label: "待办", emptyHint: "暂无待办卡片" },
  in_progress: { label: "进行中", emptyHint: "暂无进行中的卡片" },
  in_review: { label: "待审阅", emptyHint: "暂无待审阅的卡片" },
  done: { label: "已完成", emptyHint: "暂无已完成的卡片" },
};

const PRIORITY_META: Record<BoardPriority, { label: string; desc: string }> = {
  p0: { label: "P0", desc: "P0 · 紧急" },
  p1: { label: "P1", desc: "P1 · 高" },
  p2: { label: "P2", desc: "P2 · 中" },
  p3: { label: "P3", desc: "P3 · 低" },
};

const SESSION_STATUS_LABELS: Record<SessionStatus, string> = {
  starting: "启动中",
  idle: "空闲",
  running: "运行中",
  waiting_approval: "待审批",
  failed: "失败",
  closed: "已关闭",
};

const MAX_LABELS = 12;
const MAX_LABEL_CHARS = 32;

function explainError(err: unknown, fallback: string): string {
  return err instanceof Error && err.message ? err.message : fallback;
}

function initialOf(name: string): string {
  return Array.from(name.trim())[0]?.toUpperCase() || "?";
}

interface CardModalProps {
  mode: "create" | "edit";
  card?: BoardCard;
  initialColumn: BoardColumn;
  members: MemberRecord[];
  assistants: TeamAssistant[];
  canWrite: boolean;
  canDelete: boolean;
  busy: boolean;
  onClose: () => void;
  onCreate: (input: CreateBoardCardInput) => Promise<void>;
  onUpdate: (cardId: string, input: UpdateBoardCardInput) => Promise<void>;
  onDelete: (cardId: string) => Promise<void>;
  onDelegate?: (card: BoardCard, assistantId?: string) => Promise<void>;
  onOpenSession?: (sessionId: string) => void;
  onStartDiscussion?: (card: BoardCard) => void;
  onOpenDiscussion?: (discussionId: string) => void;
}

function CardModal({
  mode,
  card,
  initialColumn,
  members,
  assistants,
  canWrite,
  canDelete,
  busy,
  onClose,
  onCreate,
  onUpdate,
  onDelete,
  onDelegate,
  onOpenSession,
  onStartDiscussion,
  onOpenDiscussion,
}: CardModalProps) {
  const [title, setTitle] = useState(card?.title ?? "");
  const [description, setDescription] = useState(card?.description ?? "");
  const [column, setColumn] = useState<BoardColumn>(card?.column ?? initialColumn);
  const [priority, setPriority] = useState<BoardPriority>(card?.priority ?? "p2");
  const [labels, setLabels] = useState<string[]>(card?.labels ?? []);
  const [labelDraft, setLabelDraft] = useState("");
  const [assigneeMemberId, setAssigneeMemberId] = useState(card?.assignee_member_id ?? "");
  const [assigneeAssistantId, setAssigneeAssistantId] = useState(
    card?.assignee_assistant_id ?? "",
  );
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [localError, setLocalError] = useState("");

  const activeMembers = useMemo(
    () => members.filter((m) => m.disabled_at == null),
    [members],
  );

  useEffect(() => {
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape" && !busy) {
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [busy, onClose]);

  function addDraftLabels(raw: string) {
    const parts = raw
      .split(/[,，\n]/)
      .map((s) => s.trim())
      .filter(Boolean);
    if (!parts.length) return;
    setLocalError("");
    const next = [...labels];
    for (const item of parts) {
      if (Array.from(item).length > MAX_LABEL_CHARS) {
        setLocalError(`单个标签最多 ${MAX_LABEL_CHARS} 个字符`);
        return;
      }
      if (!next.includes(item)) {
        if (next.length >= MAX_LABELS) {
          setLocalError(`每张卡片最多添加 ${MAX_LABELS} 个标签`);
          return;
        }
        next.push(item);
      }
    }
    setLabels(next);
    setLabelDraft("");
  }

  function handleLabelKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    if (event.key === "Enter" || event.key === ",") {
      event.preventDefault();
      addDraftLabels(labelDraft);
    } else if (event.key === "Backspace" && !labelDraft && labels.length > 0) {
      setLabels(labels.slice(0, -1));
    }
  }

  async function handleSubmit(event: FormEvent) {
    event.preventDefault();
    if (!canWrite) return;
    const trimmedTitle = title.trim();
    if (!trimmedTitle) {
      setLocalError("请输入卡片标题");
      return;
    }
    let finalLabels = labels;
    if (labelDraft.trim()) {
      const candidate = labelDraft.trim();
      if (Array.from(candidate).length > MAX_LABEL_CHARS) {
        setLocalError(`单个标签最多 ${MAX_LABEL_CHARS} 个字符`);
        return;
      }
      if (!finalLabels.includes(candidate)) {
        if (finalLabels.length >= MAX_LABELS) {
          setLocalError(`每张卡片最多添加 ${MAX_LABELS} 个标签`);
          return;
        }
        finalLabels = [...finalLabels, candidate];
      }
    }
    setLocalError("");

    if (mode === "create") {
      await onCreate({
        title: trimmedTitle,
        description: description.trim(),
        column,
        priority,
        labels: finalLabels,
        assignee_member_id: assigneeMemberId || undefined,
        assignee_assistant_id: assigneeAssistantId || undefined,
      });
      return;
    }

    if (!card) return;
    const patch: UpdateBoardCardInput = {};
    if (trimmedTitle !== card.title) patch.title = trimmedTitle;
    if (description.trim() !== card.description) patch.description = description.trim();
    if (column !== card.column) patch.column = column;
    if (priority !== card.priority) patch.priority = priority;
    if (JSON.stringify(finalLabels) !== JSON.stringify(card.labels)) {
      patch.labels = finalLabels;
    }
    const prevMember = card.assignee_member_id ?? "";
    if (assigneeMemberId !== prevMember) {
      patch.assignee_member_id = assigneeMemberId || null;
    }
    const prevAssistant = card.assignee_assistant_id ?? "";
    if (assigneeAssistantId !== prevAssistant) {
      patch.assignee_assistant_id = assigneeAssistantId || null;
    }
    await onUpdate(card.id, patch);
  }

  const readOnly = !canWrite;

  return (
    <div
      className="modal-backdrop"
      role="presentation"
      onClick={(e) => {
        if (e.target === e.currentTarget && !busy) onClose();
      }}
    >
      <div
        className="modal-card kanban-modal-card"
        role="dialog"
        aria-modal="true"
        aria-label={mode === "create" ? "新建看板卡片" : "卡片详情"}
      >
        <div className="modal-head">
          <div className="kanban-modal-title-wrap">
            <span className={`kanban-priority-chip priority-${priority}`}>
              <span className="kanban-priority-dot" aria-hidden="true" />
              {PRIORITY_META[priority].label}
            </span>
            <h3>{mode === "create" ? "新建卡片" : readOnly ? "卡片详情" : "编辑卡片"}</h3>
          </div>
          <button
            type="button"
            className="icon-btn"
            aria-label="关闭弹窗"
            disabled={busy}
            onClick={onClose}
          >
            <X size={16} />
          </button>
        </div>

        {localError && (
          <div className="error-banner" role="alert">
            {localError}
          </div>
        )}

        <form className="kanban-modal-form" onSubmit={(e) => void handleSubmit(e)}>
          <div className="field">
            <label htmlFor="kanban-card-title">标题</label>
            <input
              id="kanban-card-title"
              className="input"
              required
              autoFocus={mode === "create"}
              maxLength={200}
              disabled={readOnly || busy}
              placeholder="清晰描述要交付的事项…"
              value={title}
              onChange={(e) => setTitle(e.target.value)}
            />
          </div>

          <div className="kanban-modal-grid">
            <div className="field">
              <label htmlFor="kanban-card-column">所在列</label>
              <select
                id="kanban-card-column"
                className="select"
                disabled={readOnly || busy}
                value={column}
                onChange={(e) => setColumn(e.target.value as BoardColumn)}
              >
                {BOARD_COLUMNS.map((col) => (
                  <option key={col} value={col}>
                    {COLUMN_META[col].label}
                  </option>
                ))}
              </select>
            </div>

            <div className="field">
              <label htmlFor="kanban-card-priority">优先级</label>
              <select
                id="kanban-card-priority"
                className="select"
                disabled={readOnly || busy}
                value={priority}
                onChange={(e) => setPriority(e.target.value as BoardPriority)}
              >
                {BOARD_PRIORITIES.map((p) => (
                  <option key={p} value={p}>
                    {PRIORITY_META[p].desc}
                  </option>
                ))}
              </select>
            </div>
          </div>

          <div className="field">
            <label htmlFor="kanban-card-desc">详细描述</label>
            <textarea
              id="kanban-card-desc"
              className="input kanban-modal-textarea"
              rows={4}
              maxLength={8000}
              disabled={readOnly || busy}
              placeholder="背景上下文、验收标准或相关约束…"
              value={description}
              onChange={(e) => setDescription(e.target.value)}
            />
          </div>

          <div className="field">
            <label htmlFor="kanban-card-labels">
              标签 ({labels.length}/{MAX_LABELS})
            </label>
            <div className="kanban-label-editor">
              {labels.map((tag) => (
                <span key={tag} className="kanban-label-chip">
                  {tag}
                  {!readOnly && (
                    <button
                      type="button"
                      className="kanban-label-remove"
                      aria-label={`移除标签 ${tag}`}
                      disabled={busy}
                      onClick={() => setLabels(labels.filter((t) => t !== tag))}
                    >
                      <X size={11} />
                    </button>
                  )}
                </span>
              ))}
              {!readOnly && labels.length < MAX_LABELS && (
                <input
                  id="kanban-card-labels"
                  className="kanban-label-input"
                  maxLength={MAX_LABEL_CHARS}
                  disabled={busy}
                  placeholder="输入标签后按回车…"
                  value={labelDraft}
                  onChange={(e) => setLabelDraft(e.target.value)}
                  onKeyDown={handleLabelKeyDown}
                  onBlur={() => {
                    if (labelDraft.trim()) addDraftLabels(labelDraft);
                  }}
                />
              )}
            </div>
          </div>

          <div className="kanban-modal-grid">
            <div className="field">
              <label htmlFor="kanban-card-member">指派成员</label>
              <select
                id="kanban-card-member"
                className="select"
                disabled={readOnly || busy}
                value={assigneeMemberId}
                onChange={(e) => setAssigneeMemberId(e.target.value)}
              >
                <option value="">未指派成员</option>
                {assigneeMemberId &&
                  !activeMembers.some((m) => m.id === assigneeMemberId) && (
                    <option value={assigneeMemberId}>原成员（已停用）</option>
                  )}
                {activeMembers.map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.display_name}
                  </option>
                ))}
              </select>
            </div>

            <div className="field">
              <label htmlFor="kanban-card-assistant">指派 AI 助手</label>
              <select
                id="kanban-card-assistant"
                className="select"
                disabled={readOnly || busy}
                value={assigneeAssistantId}
                onChange={(e) => setAssigneeAssistantId(e.target.value)}
              >
                <option value="">未指派助手</option>
                {assigneeAssistantId &&
                  !assistants.some((a) => a.id === assigneeAssistantId) && (
                    <option value={assigneeAssistantId}>原助手（已停用）</option>
                  )}
                {assistants.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.name}
                  </option>
                ))}
              </select>
            </div>
          </div>

          {mode === "edit" && card && (
            <div className="kanban-modal-links">
              {card.session_id && onOpenSession && (
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => {
                    onOpenSession(card.session_id!);
                    onClose();
                  }}
                >
                  打开会话
                  <ArrowUpRight size={13} />
                </button>
              )}
              {card.discussion_id && onOpenDiscussion ? (
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => {
                    onOpenDiscussion(card.discussion_id!);
                    onClose();
                  }}
                >
                  <MessageSquare size={13} />
                  查看讨论
                </button>
              ) : (
                canWrite &&
                onStartDiscussion && (
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => {
                      onStartDiscussion(card);
                      onClose();
                    }}
                  >
                    <Users size={13} />
                    多 Agent 讨论
                  </button>
                )
              )}
              {canWrite && onDelegate && assistants.length > 0 && (
                <button
                  type="button"
                  className="btn btn-sm"
                  disabled={busy}
                  onClick={() =>
                    void onDelegate(card, assigneeAssistantId || undefined)
                  }
                >
                  <Bot size={13} />
                  派给助手
                </button>
              )}
            </div>
          )}

          <div className="kanban-modal-footer">
            {mode === "edit" && card && canDelete ? (
              confirmDelete ? (
                <div className="kanban-delete-confirm">
                  <button
                    type="button"
                    className="btn btn-sm btn-danger"
                    disabled={busy}
                    onClick={() => void onDelete(card.id)}
                  >
                    <Trash2 size={13} />
                    确认删除
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm btn-ghost"
                    disabled={busy}
                    onClick={() => setConfirmDelete(false)}
                  >
                    取消
                  </button>
                </div>
              ) : (
                <button
                  type="button"
                  className="btn btn-sm btn-ghost kanban-delete-trigger"
                  disabled={busy}
                  onClick={() => setConfirmDelete(true)}
                >
                  <Trash2 size={13} />
                  删除卡片
                </button>
              )
            ) : (
              <span />
            )}

            <div className="kanban-modal-actions">
              <button
                type="button"
                className="btn btn-sm btn-ghost"
                disabled={busy}
                onClick={onClose}
              >
                {readOnly ? "关闭" : "取消"}
              </button>
              {!readOnly && (
                <button
                  type="submit"
                  className="btn btn-sm btn-primary"
                  disabled={busy || !title.trim()}
                >
                  {busy ? (
                    <>
                      <Loader2 size={13} className="kanban-spin" />
                      保存中…
                    </>
                  ) : (
                    <>
                      <Check size={13} />
                      {mode === "create" ? "创建卡片" : "保存修改"}
                    </>
                  )}
                </button>
              )}
            </div>
          </div>
        </form>
      </div>
    </div>
  );
}

export function TeamKanban({
  client,
  members,
  assistants,
  sessions,
  revision,
  canWrite,
  canAdmin,
  currentMemberId,
  onOpenSession,
  onStartDiscussion,
  onOpenDiscussion,
}: TeamKanbanProps) {
  const [cards, setCards] = useState<BoardCard[]>([]);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [delegatingId, setDelegatingId] = useState<string | null>(null);
  const [delegatePickerCardId, setDelegatePickerCardId] = useState<string | null>(null);
  const [delegateAssistantChoice, setDelegateAssistantChoice] = useState("");
  const [error, setError] = useState("");
  const [refreshTick, setRefreshTick] = useState(0);

  // Filters
  const [query, setQuery] = useState("");
  const [priorityFilter, setPriorityFilter] = useState<BoardPriority | "all">("all");
  const [assigneeFilter, setAssigneeFilter] = useState<BoardAssigneeFilter>("all");

  // Mobile active column pill
  const [mobileColumn, setMobileColumn] = useState<BoardColumn>("todo");

  // Quick-add state per column
  const [quickAddColumn, setQuickAddColumn] = useState<BoardColumn | null>(null);
  const [quickAddTitle, setQuickAddTitle] = useState("");

  // Modal state
  const [modal, setModal] = useState<
    | { mode: "create"; column: BoardColumn }
    | { mode: "edit"; card: BoardCard }
    | null
  >(null);

  useAndroidBackStack(() => {
    if (modal) {
      if (!busy) setModal(null);
      return true;
    }
    if (delegatePickerCardId) {
      setDelegatePickerCardId(null);
      return true;
    }
    if (quickAddColumn) {
      setQuickAddColumn(null);
      return true;
    }
    return false;
  });

  // Drag-and-drop state
  const [draggingId, setDraggingId] = useState<string | null>(null);
  const [dropTarget, setDropTarget] = useState<{
    column: BoardColumn;
    index: number;
  } | null>(null);

  useEffect(() => {
    const controller = new AbortController();
    client
      .listCards(controller.signal)
      .then((list) => {
        if (controller.signal.aborted) return;
        setCards(list);
        setLoading(false);
      })
      .catch((err) => {
        if (controller.signal.aborted) return;
        setError(explainError(err, "读取团队看板失败"));
        setLoading(false);
      });
    return () => controller.abort();
  }, [client, revision, refreshTick]);

  const memberById = useMemo(
    () => new Map(members.map((m) => [m.id, m])),
    [members],
  );
  const assistantById = useMemo(
    () => new Map(assistants.map((a) => [a.id, a])),
    [assistants],
  );
  const sessionById = useMemo(
    () => new Map(sessions.map((s) => [s.id, s])),
    [sessions],
  );

  const fullGrouped = useMemo(() => groupCardsByColumn(cards), [cards]);

  const filteredCards = useMemo(
    () =>
      filterBoardCards(cards, {
        query,
        priority: priorityFilter,
        assignee: assigneeFilter,
        currentMemberId,
      }),
    [cards, query, priorityFilter, assigneeFilter, currentMemberId],
  );

  const grouped = useMemo(
    () => groupCardsByColumn(filteredCards),
    [filteredCards],
  );

  const hasActiveFilters =
    query.trim().length > 0 || priorityFilter !== "all" || assigneeFilter !== "all";

  async function handleCreateCard(input: CreateBoardCardInput) {
    setBusy(true);
    setError("");
    try {
      const created = await client.createCard(input);
      setCards((prev) => [...prev, created]);
      setModal(null);
      setRefreshTick((n) => n + 1);
    } catch (err) {
      setError(explainError(err, "创建卡片失败"));
    } finally {
      setBusy(false);
    }
  }

  async function handleQuickAddSubmit(event: FormEvent, column: BoardColumn) {
    event.preventDefault();
    const title = quickAddTitle.trim();
    if (!title || busy) return;
    setBusy(true);
    setError("");
    try {
      const created = await client.createCard({ title, column, priority: "p2" });
      setCards((prev) => [...prev, created]);
      setQuickAddTitle("");
      setRefreshTick((n) => n + 1);
    } catch (err) {
      setError(explainError(err, "快速创建卡片失败"));
    } finally {
      setBusy(false);
    }
  }

  async function handleUpdateCard(cardId: string, input: UpdateBoardCardInput) {
    if (Object.keys(input).length === 0) {
      setModal(null);
      return;
    }
    setBusy(true);
    setError("");
    try {
      const updated = await client.updateCard(cardId, input);
      setCards((prev) => prev.map((c) => (c.id === updated.id ? updated : c)));
      setModal(null);
      setRefreshTick((n) => n + 1);
    } catch (err) {
      setError(explainError(err, "更新卡片失败"));
    } finally {
      setBusy(false);
    }
  }

  async function handleDeleteCard(cardId: string) {
    setBusy(true);
    setError("");
    const previous = cards;
    setCards((prev) => prev.filter((c) => c.id !== cardId));
    try {
      await client.deleteCard(cardId);
      setModal(null);
      setRefreshTick((n) => n + 1);
    } catch (err) {
      setCards(previous);
      setError(explainError(err, "删除卡片失败"));
    } finally {
      setBusy(false);
    }
  }

  async function moveCardOptimistically(
    cardId: string,
    toColumn: BoardColumn,
    toPosition: number,
  ) {
    const moving = cards.find((c) => c.id === cardId);
    if (!moving) return;
    if (moving.column === toColumn && moving.position === toPosition) return;

    const previous = cards;
    const optimistic = reorderCardsOptimistic(previous, cardId, toColumn, toPosition);
    setCards(optimistic);
    setError("");

    try {
      await client.moveCard(cardId, toColumn, toPosition);
      setRefreshTick((n) => n + 1);
    } catch (err) {
      setCards(previous);
      setError(explainError(err, "移动卡片失败，已恢复原位置"));
    }
  }

  async function handleDelegateCard(card: BoardCard, assistantId?: string) {
    if (!canWrite || delegatingId) return;
    setDelegatingId(card.id);
    setDelegatePickerCardId(null);
    setError("");
    try {
      const result = await client.delegateCard(card.id, {
        assistant_id: assistantId || card.assignee_assistant_id,
      });
      setCards((prev) =>
        prev.map((c) => (c.id === result.card.id ? result.card : c)),
      );
      setModal((curr) =>
        curr?.mode === "edit" && curr.card.id === result.card.id
          ? { mode: "edit", card: result.card }
          : curr,
      );
      setRefreshTick((n) => n + 1);
    } catch (err) {
      setError(explainError(err, "委派给 AI 助手失败"));
    } finally {
      setDelegatingId(null);
    }
  }

  function triggerDelegateFromCard(card: BoardCard) {
    if (card.assignee_assistant_id || assistants.length === 1) {
      void handleDelegateCard(
        card,
        card.assignee_assistant_id ?? assistants[0]?.id,
      );
      return;
    }
    setDelegatePickerCardId((curr) => (curr === card.id ? null : card.id));
    setDelegateAssistantChoice(assistants[0]?.id ?? "");
  }

  function handleDragStart(event: DragEvent<HTMLElement>, cardId: string) {
    if (!canWrite) return;
    setDraggingId(cardId);
    event.dataTransfer.effectAllowed = "move";
    event.dataTransfer.setData("text/plain", cardId);
  }

  function handleDragEnd() {
    setDraggingId(null);
    setDropTarget(null);
  }

  function handleCardDragOver(
    event: DragEvent<HTMLElement>,
    column: BoardColumn,
    visibleIndex: number,
  ) {
    if (!canWrite || !draggingId) return;
    event.preventDefault();
    event.stopPropagation();
    event.dataTransfer.dropEffect = "move";
    const rect = event.currentTarget.getBoundingClientRect();
    const insertAfter = event.clientY > rect.top + rect.height / 2;
    const nextIndex = insertAfter ? visibleIndex + 1 : visibleIndex;
    setDropTarget((curr) =>
      curr && curr.column === column && curr.index === nextIndex
        ? curr
        : { column, index: nextIndex },
    );
  }

  function handleColumnDragOver(event: DragEvent<HTMLElement>, column: BoardColumn) {
    if (!canWrite || !draggingId) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = "move";
    const endIndex = grouped[column].length;
    setDropTarget((curr) =>
      curr && curr.column === column && curr.index === endIndex
        ? curr
        : { column, index: endIndex },
    );
  }

  function handleDrop(event: DragEvent<HTMLElement>, column: BoardColumn) {
    event.preventDefault();
    const cardId = draggingId || event.dataTransfer.getData("text/plain");
    const target = dropTarget;
    setDraggingId(null);
    setDropTarget(null);
    if (!canWrite || !cardId) return;

    const moving = cards.find((c) => c.id === cardId);
    if (!moving) return;

    const visibleSlot =
      target && target.column === column ? target.index : grouped[column].length;
    const visibleCol = grouped[column];
    const fullCol = fullGrouped[column];

    // Map visible drop slot back to real full-column index so filtered drags stay exact.
    let rawIndex: number;
    if (visibleSlot >= visibleCol.length) {
      rawIndex = fullCol.length;
    } else {
      const anchorCard = visibleCol[visibleSlot];
      const realAnchorIdx = fullCol.findIndex((c) => c.id === anchorCard.id);
      rawIndex = realAnchorIdx >= 0 ? realAnchorIdx : fullCol.length;
    }

    let finalPosition = rawIndex;
    if (moving.column === column) {
      const sourceIndex = fullCol.findIndex((c) => c.id === cardId);
      if (sourceIndex >= 0 && sourceIndex < rawIndex) {
        finalPosition = Math.max(0, rawIndex - 1);
      }
      if (sourceIndex === finalPosition) return;
    }

    void moveCardOptimistically(cardId, column, finalPosition);
  }

  function renderCard(card: BoardCard, column: BoardColumn, visibleIndex: number) {
    const member = card.assignee_member_id
      ? memberById.get(card.assignee_member_id)
      : undefined;
    const assistant = card.assignee_assistant_id
      ? assistantById.get(card.assignee_assistant_id)
      : undefined;
    const liveSession = card.session_id ? sessionById.get(card.session_id) : undefined;
    const colIndex = BOARD_COLUMNS.indexOf(column);
    const prevCol = colIndex > 0 ? BOARD_COLUMNS[colIndex - 1] : null;
    const nextCol =
      colIndex < BOARD_COLUMNS.length - 1 ? BOARD_COLUMNS[colIndex + 1] : null;
    const isDragging = draggingId === card.id;
    const showIndicatorBefore =
      dropTarget?.column === column &&
      dropTarget.index === visibleIndex &&
      draggingId !== card.id;
    const isDelegating = delegatingId === card.id;

    return (
      <div key={card.id} className="kanban-card-slot">
        {showIndicatorBefore && <div className="kanban-drop-indicator" aria-hidden="true" />}
        <article
          className={`kanban-card ${isDragging ? "is-dragging" : ""}`}
          draggable={canWrite && !busy}
          onDragStart={(e) => handleDragStart(e, card.id)}
          onDragEnd={handleDragEnd}
          onDragOver={(e) => handleCardDragOver(e, column, visibleIndex)}
          onDrop={(e) => handleDrop(e, column)}
        >
          <div className="kanban-card-head">
            <div className="kanban-card-head-left">
              {canWrite && (
                <span className="kanban-drag-grip" aria-hidden="true" title="拖拽排序">
                  <GripVertical size={13} />
                </span>
              )}
              <span className={`kanban-priority-chip priority-${card.priority}`}>
                <span className="kanban-priority-dot" aria-hidden="true" />
                {PRIORITY_META[card.priority].label}
              </span>
              {liveSession && (
                <span
                  className={`kanban-session-chip status-${liveSession.status}`}
                  title={`会话状态：${SESSION_STATUS_LABELS[liveSession.status]}`}
                >
                  <span className="kanban-session-dot" aria-hidden="true" />
                  {SESSION_STATUS_LABELS[liveSession.status]}
                </span>
              )}
            </div>
            <button
              type="button"
              className="icon-btn kanban-edit-btn"
              aria-label={`查看或编辑卡片：${card.title}`}
              onClick={() => setModal({ mode: "edit", card })}
            >
              <Pencil size={13} />
            </button>
          </div>

          <button
            type="button"
            className="kanban-card-title-btn"
            onClick={() => setModal({ mode: "edit", card })}
          >
            <h4>{card.title}</h4>
            {card.description && (
              <p className="kanban-card-desc">{card.description}</p>
            )}
          </button>

          {card.labels.length > 0 && (
            <div className="kanban-card-labels" aria-label="标签">
              {card.labels.map((tag) => (
                <span key={tag} className="kanban-label-chip">
                  {tag}
                </span>
              ))}
            </div>
          )}

          {(member || assistant || card.assignee_member_id || card.assignee_assistant_id) && (
            <div className="kanban-card-assignees">
              {(member || card.assignee_member_id) && (
                <span className="kanban-assignee-badge human">
                  <span className="kanban-avatar-dot" aria-hidden="true">
                    {member ? initialOf(member.display_name) : <UserRound size={10} />}
                  </span>
                  <span>{member?.display_name ?? "原成员"}</span>
                </span>
              )}
              {(assistant || card.assignee_assistant_id) && (
                <span className="kanban-assignee-badge ai">
                  <Bot size={12} aria-hidden="true" />
                  <span>{assistant?.name ?? "AI 助手"}</span>
                </span>
              )}
            </div>
          )}

          <div className="kanban-card-actions">
            {canWrite && assistants.length > 0 && (
              <button
                type="button"
                className="btn btn-sm btn-ghost kanban-action-btn"
                disabled={isDelegating || busy}
                onClick={() => triggerDelegateFromCard(card)}
              >
                {isDelegating ? (
                  <Loader2 size={13} className="kanban-spin" />
                ) : (
                  <Bot size={13} />
                )}
                <span>{isDelegating ? "派发中…" : "派给助手"}</span>
              </button>
            )}

            {card.discussion_id && onOpenDiscussion ? (
              <button
                type="button"
                className="btn btn-sm btn-ghost kanban-action-btn"
                onClick={() => onOpenDiscussion(card.discussion_id!)}
              >
                <MessageSquare size={13} />
                <span>查看讨论</span>
              </button>
            ) : (
              canWrite &&
              onStartDiscussion && (
                <button
                  type="button"
                  className="btn btn-sm btn-ghost kanban-action-btn"
                  onClick={() => onStartDiscussion(card)}
                >
                  <Users size={13} />
                  <span>多 Agent 讨论</span>
                </button>
              )
            )}

            {card.session_id && onOpenSession && (
              <button
                type="button"
                className="btn btn-sm btn-ghost kanban-action-btn kanban-session-link"
                onClick={() => onOpenSession(card.session_id!)}
              >
                <span>打开会话</span>
                <ArrowUpRight size={13} />
              </button>
            )}
          </div>

          {delegatePickerCardId === card.id && canWrite && assistants.length > 1 && (
            <div className="kanban-inline-delegate">
              <select
                className="select"
                aria-label="选择要委派的 AI 助手"
                value={delegateAssistantChoice}
                onChange={(e) => setDelegateAssistantChoice(e.target.value)}
              >
                {assistants.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.name}
                  </option>
                ))}
              </select>
              <button
                type="button"
                className="btn btn-sm btn-primary"
                disabled={isDelegating || !delegateAssistantChoice}
                onClick={() =>
                  void handleDelegateCard(card, delegateAssistantChoice)
                }
              >
                确认派发
              </button>
              <button
                type="button"
                className="icon-btn"
                aria-label="取消选择助手"
                onClick={() => setDelegatePickerCardId(null)}
              >
                <X size={14} />
              </button>
            </div>
          )}

          {canWrite && (
            <div className="kanban-mobile-move" aria-label="快捷移动列">
              <button
                type="button"
                className="btn btn-sm btn-ghost kanban-move-step"
                disabled={!prevCol || busy}
                aria-label={
                  prevCol ? `移至${COLUMN_META[prevCol].label}` : "已在第一列"
                }
                onClick={() => {
                  if (prevCol) {
                    void moveCardOptimistically(
                      card.id,
                      prevCol,
                      fullGrouped[prevCol].length,
                    );
                  }
                }}
              >
                <ArrowLeft size={14} />
              </button>
              <select
                className="select kanban-move-select"
                aria-label={`移动卡片 ${card.title} 到列`}
                disabled={busy}
                value={column}
                onChange={(e) => {
                  const dest = e.target.value as BoardColumn;
                  if (dest !== column) {
                    void moveCardOptimistically(
                      card.id,
                      dest,
                      fullGrouped[dest].length,
                    );
                  }
                }}
              >
                {BOARD_COLUMNS.map((col) => (
                  <option key={col} value={col}>
                    {COLUMN_META[col].label}
                  </option>
                ))}
              </select>
              <button
                type="button"
                className="btn btn-sm btn-ghost kanban-move-step"
                disabled={!nextCol || busy}
                aria-label={
                  nextCol ? `移至${COLUMN_META[nextCol].label}` : "已在最后一列"
                }
                onClick={() => {
                  if (nextCol) {
                    void moveCardOptimistically(
                      card.id,
                      nextCol,
                      fullGrouped[nextCol].length,
                    );
                  }
                }}
              >
                <ArrowRight size={14} />
              </button>
            </div>
          )}
        </article>
      </div>
    );
  }

  return (
    <div className="team-kanban" id="team-kanban-board">
      <div className="kanban-toolbar" role="region" aria-label="看板筛选与操作">
        <div className="kanban-search-box">
          <Search size={14} className="kanban-search-icon" aria-hidden="true" />
          <input
            type="search"
            className="input kanban-search-input"
            aria-label="搜索看板卡片"
            placeholder="搜索标题、说明或标签…"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
          {query && (
            <button
              type="button"
              className="icon-btn kanban-search-clear"
              aria-label="清空搜索"
              onClick={() => setQuery("")}
            >
              <X size={13} />
            </button>
          )}
        </div>

        <div className="kanban-filter-groups">
          <div className="kanban-chip-group" role="group" aria-label="按优先级筛选">
            <button
              type="button"
              className={`kanban-filter-chip ${priorityFilter === "all" ? "active" : ""}`}
              aria-pressed={priorityFilter === "all"}
              onClick={() => setPriorityFilter("all")}
            >
              全部
            </button>
            {BOARD_PRIORITIES.map((p) => (
              <button
                key={p}
                type="button"
                className={`kanban-filter-chip priority-${p} ${priorityFilter === p ? "active" : ""}`}
                aria-pressed={priorityFilter === p}
                onClick={() => setPriorityFilter(p)}
              >
                <span className="kanban-priority-dot" aria-hidden="true" />
                {PRIORITY_META[p].label}
              </button>
            ))}
          </div>

          <div className="kanban-chip-group" role="group" aria-label="按指派对象筛选">
            {(
              [
                ["all", "全部"],
                ["mine", "我的"],
                ["ai", "AI 助手"],
              ] as const
            ).map(([key, label]) => (
              <button
                key={key}
                type="button"
                className={`kanban-filter-chip ${assigneeFilter === key ? "active" : ""}`}
                aria-pressed={assigneeFilter === key}
                onClick={() => setAssigneeFilter(key)}
              >
                {label}
              </button>
            ))}
          </div>
        </div>

        {canWrite && (
          <button
            type="button"
            className="btn btn-primary btn-sm kanban-new-btn"
            disabled={busy}
            onClick={() => setModal({ mode: "create", column: mobileColumn })}
          >
            <Plus size={15} />
            <span>新建卡片</span>
          </button>
        )}
      </div>

      {error && (
        <div className="error-banner kanban-error" role="alert">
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

      <div className="kanban-mobile-tabs" role="tablist" aria-label="切换看板列">
        {BOARD_COLUMNS.map((col) => {
          const active = mobileColumn === col;
          return (
            <button
              key={col}
              type="button"
              role="tab"
              aria-selected={active}
              className={`kanban-mobile-tab ${active ? "active" : ""}`}
              onClick={() => setMobileColumn(col)}
            >
              <span className={`kanban-col-dot col-${col}`} aria-hidden="true" />
              <span>{COLUMN_META[col].label}</span>
              <span className="kanban-mobile-tab-count">{grouped[col].length}</span>
            </button>
          );
        })}
      </div>

      {loading ? (
        <div className="kanban-loading">
          <Loader2 size={16} className="kanban-spin" />
          <span>正在加载团队看板…</span>
        </div>
      ) : (
        <div className="kanban-columns">
          {BOARD_COLUMNS.map((col) => {
            const colCards = grouped[col];
            const isDropOver = dropTarget?.column === col && draggingId !== null;
            const showTailIndicator =
              isDropOver && dropTarget?.index === colCards.length;

            return (
              <section
                key={col}
                className={`kanban-column col-${col} ${
                  mobileColumn === col ? "mobile-active" : ""
                } ${isDropOver ? "is-drop-over" : ""}`}
                aria-label={COLUMN_META[col].label}
                onDragOver={(e) => handleColumnDragOver(e, col)}
                onDrop={(e) => handleDrop(e, col)}
              >
                <header className="kanban-column-head">
                  <div className="kanban-column-title">
                    <span className={`kanban-col-dot col-${col}`} aria-hidden="true" />
                    <h3>{COLUMN_META[col].label}</h3>
                  </div>
                  <span className="kanban-column-count" aria-label={`${colCards.length} 张卡片`}>
                    {colCards.length}
                  </span>
                </header>

                <div className="kanban-column-body">
                  {colCards.length === 0 ? (
                    <div className="kanban-column-empty">
                      {hasActiveFilters ? "无匹配卡片" : COLUMN_META[col].emptyHint}
                    </div>
                  ) : (
                    colCards.map((card, idx) => renderCard(card, col, idx))
                  )}
                  {showTailIndicator && (
                    <div className="kanban-drop-indicator" aria-hidden="true" />
                  )}
                </div>

                {canWrite && (
                  <div className="kanban-column-foot">
                    {quickAddColumn === col ? (
                      <form
                        className="kanban-quick-form"
                        onSubmit={(e) => void handleQuickAddSubmit(e, col)}
                      >
                        <input
                          autoFocus
                          className="input kanban-quick-input"
                          maxLength={200}
                          disabled={busy}
                          placeholder={`添加到「${COLUMN_META[col].label}」…`}
                          value={quickAddTitle}
                          onChange={(e) => setQuickAddTitle(e.target.value)}
                          onKeyDown={(e) => {
                            if (e.key === "Escape") {
                              setQuickAddColumn(null);
                              setQuickAddTitle("");
                            }
                          }}
                        />
                        <div className="kanban-quick-actions">
                          <button
                            type="submit"
                            className="btn btn-sm btn-primary"
                            disabled={busy || !quickAddTitle.trim()}
                          >
                            添加
                          </button>
                          <button
                            type="button"
                            className="btn btn-sm btn-ghost"
                            disabled={busy}
                            onClick={() => {
                              setQuickAddColumn(null);
                              setQuickAddTitle("");
                            }}
                          >
                            取消
                          </button>
                        </div>
                      </form>
                    ) : (
                      <button
                        type="button"
                        className="kanban-quick-trigger"
                        disabled={busy}
                        onClick={() => {
                          setQuickAddColumn(col);
                          setQuickAddTitle("");
                        }}
                      >
                        <Plus size={14} />
                        <span>快速添加</span>
                      </button>
                    )}
                  </div>
                )}
              </section>
            );
          })}
        </div>
      )}

      {modal && (
        <CardModal
          mode={modal.mode}
          card={modal.mode === "edit" ? modal.card : undefined}
          initialColumn={modal.mode === "create" ? modal.column : modal.card.column}
          members={members}
          assistants={assistants}
          canWrite={canWrite}
          canDelete={
            modal.mode === "edit" &&
            canWrite &&
            (canAdmin || modal.card.created_by === currentMemberId)
          }
          busy={busy || delegatingId !== null}
          onClose={() => setModal(null)}
          onCreate={handleCreateCard}
          onUpdate={handleUpdateCard}
          onDelete={handleDeleteCard}
          onDelegate={handleDelegateCard}
          onOpenSession={onOpenSession}
          onStartDiscussion={onStartDiscussion}
          onOpenDiscussion={onOpenDiscussion}
        />
      )}
    </div>
  );
}

export default TeamKanban;
