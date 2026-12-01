export type BoardColumn = "todo" | "in_progress" | "in_review" | "done";

export type BoardPriority = "p0" | "p1" | "p2" | "p3";

export type BoardAssigneeFilter = "all" | "mine" | "ai";

export const BOARD_COLUMNS: readonly BoardColumn[] = [
  "todo",
  "in_progress",
  "in_review",
  "done",
];

export const BOARD_PRIORITIES: readonly BoardPriority[] = [
  "p0",
  "p1",
  "p2",
  "p3",
];

export interface BoardCard {
  id: string;
  space_id: string;
  column: BoardColumn;
  position: number;
  title: string;
  description: string;
  priority: BoardPriority;
  labels: string[];
  assignee_member_id?: string;
  assignee_assistant_id?: string;
  session_id?: string;
  discussion_id?: string;
  linked_file_ids: string[];
  created_by: string;
  created_at: number;
  updated_at: number;
}

export interface CreateBoardCardInput {
  title: string;
  description?: string;
  column?: BoardColumn;
  priority?: BoardPriority;
  labels?: string[];
  assignee_member_id?: string;
  assignee_assistant_id?: string;
  session_id?: string;
  discussion_id?: string;
  linked_file_ids?: string[];
}

export interface UpdateBoardCardInput {
  title?: string;
  description?: string;
  column?: BoardColumn;
  priority?: BoardPriority;
  labels?: string[];
  assignee_member_id?: string | null;
  assignee_assistant_id?: string | null;
  session_id?: string | null;
  discussion_id?: string | null;
  linked_file_ids?: string[];
}

export interface DelegateBoardCardInput {
  assistant_id?: string;
  prompt?: string;
}

export interface DelegateBoardCardResult {
  card: BoardCard;
  session_id: string;
}

export interface BoardFilterOptions {
  query?: string;
  priority?: BoardPriority | "all";
  assignee?: BoardAssigneeFilter;
  currentMemberId?: string;
}

const enc = encodeURIComponent;
const jsonInit = (method: string, body: unknown): RequestInit => ({
  method,
  body: JSON.stringify(body),
});

export class BoardClient {
  constructor(readonly request: <T>(path: string, init?: RequestInit) => Promise<T>) {}

  async listCards(signal?: AbortSignal): Promise<BoardCard[]> {
    const res = await this.request<{ cards: BoardCard[] }>("/team/board/cards", { signal });
    return res.cards;
  }

  createCard(input: CreateBoardCardInput): Promise<BoardCard> {
    return this.request<BoardCard>("/team/board/cards", jsonInit("POST", input));
  }

  updateCard(id: string, input: UpdateBoardCardInput): Promise<BoardCard> {
    return this.request<BoardCard>(`/team/board/cards/${enc(id)}`, jsonInit("PATCH", input));
  }

  moveCard(id: string, column: BoardColumn, position: number): Promise<BoardCard> {
    return this.request<BoardCard>(
      `/team/board/cards/${enc(id)}/move`,
      jsonInit("POST", { column, position }),
    );
  }

  deleteCard(id: string): Promise<void> {
    return this.request<void>(`/team/board/cards/${enc(id)}`, { method: "DELETE" });
  }

  delegateCard(
    id: string,
    input: DelegateBoardCardInput = {},
  ): Promise<DelegateBoardCardResult> {
    return this.request<DelegateBoardCardResult>(
      `/team/board/cards/${enc(id)}/delegate`,
      jsonInit("POST", input),
    );
  }
}

function compareCards(a: BoardCard, b: BoardCard): number {
  if (a.position !== b.position) return a.position - b.position;
  if (a.updated_at !== b.updated_at) return b.updated_at - a.updated_at;
  return a.id.localeCompare(b.id);
}

/** Groups cards into all four Kanban columns, sorted by `position ASC` then `updated_at DESC`. */
export function groupCardsByColumn(
  cards: readonly BoardCard[],
): Record<BoardColumn, BoardCard[]> {
  const grouped: Record<BoardColumn, BoardCard[]> = {
    todo: [],
    in_progress: [],
    in_review: [],
    done: [],
  };
  for (const card of cards) {
    grouped[card.column].push(card);
  }
  for (const col of BOARD_COLUMNS) {
    grouped[col].sort(compareCards);
  }
  return grouped;
}

/** Filters board cards by keyword, priority, and assignee scope. */
export function filterBoardCards(
  cards: readonly BoardCard[],
  filters: BoardFilterOptions,
): BoardCard[] {
  const query = filters.query?.trim().toLowerCase() ?? "";
  const priority = filters.priority ?? "all";
  const assignee = filters.assignee ?? "all";
  const currentMemberId = filters.currentMemberId;

  return cards.filter((card) => {
    if (priority !== "all" && card.priority !== priority) {
      return false;
    }
    if (assignee === "mine") {
      if (!currentMemberId || card.assignee_member_id !== currentMemberId) {
        return false;
      }
    } else if (assignee === "ai") {
      if (!card.assignee_assistant_id) {
        return false;
      }
    }
    if (query) {
      const inTitle = card.title.toLowerCase().includes(query);
      const inDesc = card.description.toLowerCase().includes(query);
      const inLabels = card.labels.some((label) => label.toLowerCase().includes(query));
      if (!inTitle && !inDesc && !inLabels) {
        return false;
      }
    }
    return true;
  });
}

/**
 * Pure optimistic reorder mirroring the server's `move_board_card` contiguous reindexing.
 * Never mutates the input array or its card objects.
 */
export function reorderCardsOptimistic(
  cards: readonly BoardCard[],
  cardId: string,
  toColumn: BoardColumn,
  toPosition: number,
): BoardCard[] {
  const moving = cards.find((c) => c.id === cardId);
  if (!moving) {
    return [...cards];
  }

  const grouped = groupCardsByColumn(cards);
  const fromColumn = moving.column;
  grouped[fromColumn] = grouped[fromColumn].filter((c) => c.id !== cardId);

  const dest = grouped[toColumn];
  const clamped = Math.max(0, Math.min(toPosition, dest.length));
  const updatedMoving: BoardCard = {
    ...moving,
    column: toColumn,
    position: clamped,
  };
  dest.splice(clamped, 0, updatedMoving);

  const result: BoardCard[] = [];
  for (const col of BOARD_COLUMNS) {
    const list = grouped[col];
    for (let idx = 0; idx < list.length; idx++) {
      const item = list[idx];
      result.push(item.position === idx ? { ...item } : { ...item, position: idx });
    }
  }
  return result;
}
