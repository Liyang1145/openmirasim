export type DiscussionMode = "round_robin" | "debate" | "review";

export type DiscussionStatus = "running" | "paused" | "completed" | "stopped" | "failed";

export type DiscussionSpeakerKind = "assistant" | "member" | "summary";

export interface AgentDiscussion {
  id: string;
  space_id: string;
  room_id: string;
  thread_id: string;
  topic: string;
  mode: DiscussionMode;
  participant_ids: string[];
  max_rounds: number;
  current_round: number;
  status: DiscussionStatus;
  summary?: string;
  error?: string;
  board_card_id?: string;
  created_by: string;
  created_at: number;
  updated_at: number;
}

export interface DiscussionTurn {
  id: string;
  discussion_id: string;
  round: number;
  seq: number;
  speaker_kind: DiscussionSpeakerKind;
  speaker_id?: string;
  speaker_name: string;
  session_id?: string;
  message_id?: string;
  content: string;
  agreed: boolean;
  created_at: number;
}

export interface DiscussionDetail {
  discussion: AgentDiscussion;
  turns: DiscussionTurn[];
}

export interface StartDiscussionInput {
  topic: string;
  participant_ids: string[];
  mode?: DiscussionMode;
  max_rounds?: number;
  room_id?: string;
  board_card_id?: string;
}

interface ListDiscussionsResponse {
  discussions: AgentDiscussion[];
}

export const DISCUSSION_MODE_META: Record<
  DiscussionMode,
  { label: string; description: string }
> = {
  round_robin: {
    label: "轮流讨论",
    description: "建设性圆桌对话，逐轮补充视角并推动共识",
  },
  debate: {
    label: "观点辩论",
    description: "立场交锋与深度反驳，充分权衡方案利弊",
  },
  review: {
    label: "方案评审",
    description: "结构化技术审阅，识别风险、缺陷与改进项",
  },
};

export const DISCUSSION_STATUS_LABELS: Record<DiscussionStatus, string> = {
  running: "讨论中",
  paused: "已暂停",
  completed: "已完成",
  stopped: "已停止",
  failed: "异常结束",
};

const encodeId = encodeURIComponent;
const json = (method: string, body: unknown): RequestInit => ({
  method,
  body: JSON.stringify(body),
});

export class DiscussionsClient {
  constructor(readonly request: <T>(path: string, init?: RequestInit) => Promise<T>) {}

  async list(roomId?: string, signal?: AbortSignal): Promise<AgentDiscussion[]> {
    const query = new URLSearchParams();
    if (roomId) query.set("room_id", roomId);
    const qs = query.toString();
    const res = await this.request<ListDiscussionsResponse>(
      `/team/discussions${qs ? "?" + qs : ""}`,
      { signal },
    );
    return res.discussions;
  }

  start(input: StartDiscussionInput): Promise<AgentDiscussion> {
    return this.request<AgentDiscussion>("/team/discussions", json("POST", input));
  }

  detail(id: string, signal?: AbortSignal): Promise<DiscussionDetail> {
    return this.request<DiscussionDetail>(`/team/discussions/${encodeId(id)}`, { signal });
  }

  interject(id: string, text: string): Promise<DiscussionTurn> {
    return this.request<DiscussionTurn>(
      `/team/discussions/${encodeId(id)}/interject`,
      json("POST", { text }),
    );
  }

  stop(id: string): Promise<AgentDiscussion> {
    return this.request<AgentDiscussion>(`/team/discussions/${encodeId(id)}/stop`, json("POST", {}));
  }

  continueRounds(id: string, extraRounds = 1): Promise<AgentDiscussion> {
    return this.request<AgentDiscussion>(
      `/team/discussions/${encodeId(id)}/continue`,
      json("POST", { extra_rounds: extraRounds }),
    );
  }
}

export function formatDiscussionTime(ts: number): string {
  const diffMs = Date.now() - ts;
  if (diffMs < 45_000) return "刚刚";
  const mins = Math.floor(diffMs / 60_000);
  if (mins < 60) return `${mins} 分钟前`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours} 小时前`;
  return new Date(ts).toLocaleDateString(undefined, { month: "short", day: "numeric" });
}
