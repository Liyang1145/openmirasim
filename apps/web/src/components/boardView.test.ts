import { describe, expect, it, vi } from "vitest";
import {
  BoardClient,
  filterBoardCards,
  groupCardsByColumn,
  reorderCardsOptimistic,
  type BoardCard,
} from "../protocol/boardClient";

function makeCard(overrides: Partial<BoardCard> & { id: string }): BoardCard {
  return {
    space_id: "space_1",
    column: "todo",
    position: 0,
    title: `Card ${overrides.id}`,
    description: "",
    priority: "p2",
    labels: [],
    linked_file_ids: [],
    created_by: "mem_1",
    created_at: 1000,
    updated_at: 1000,
    ...overrides,
  };
}

describe("groupCardsByColumn", () => {
  it("groups cards into all four columns sorted by position asc then updated_at desc", () => {
    const cards: BoardCard[] = [
      makeCard({ id: "b", column: "todo", position: 1, updated_at: 200 }),
      makeCard({ id: "a_old", column: "todo", position: 0, updated_at: 100 }),
      makeCard({ id: "a_new", column: "todo", position: 0, updated_at: 300 }),
      makeCard({ id: "p0", column: "in_progress", position: 0 }),
      makeCard({ id: "d1", column: "done", position: 2 }),
      makeCard({ id: "d0", column: "done", position: 0 }),
    ];

    const grouped = groupCardsByColumn(cards);
    expect(grouped.todo.map((c) => c.id)).toEqual(["a_new", "a_old", "b"]);
    expect(grouped.in_progress.map((c) => c.id)).toEqual(["p0"]);
    expect(grouped.in_review).toEqual([]);
    expect(grouped.done.map((c) => c.id)).toEqual(["d0", "d1"]);
  });

  it("returns empty arrays for all four columns on empty input", () => {
    const grouped = groupCardsByColumn([]);
    expect(grouped).toEqual({
      todo: [],
      in_progress: [],
      in_review: [],
      done: [],
    });
  });
});

describe("filterBoardCards", () => {
  const sample: BoardCard[] = [
    makeCard({
      id: "c1",
      title: "Fix WebSocket reconnect",
      description: "Handle jitter backoff",
      priority: "p0",
      labels: ["network", "urgent"],
      assignee_member_id: "mem_alice",
    }),
    makeCard({
      id: "c2",
      title: "Design Kanban glass cards",
      description: "Support Dark and Light tokens",
      priority: "p1",
      labels: ["UI", "design"],
      assignee_assistant_id: "ast_designer",
    }),
    makeCard({
      id: "c3",
      title: "写看板单测",
      description: "覆盖跨列拖拽与排序",
      priority: "p2",
      labels: ["测试"],
      assignee_member_id: "mem_bob",
      assignee_assistant_id: "ast_qa",
    }),
    makeCard({
      id: "c4",
      title: "Archive stale branches",
      description: "Housekeeping task",
      priority: "p3",
      labels: ["ops"],
    }),
  ];

  it("filters by priority", () => {
    expect(filterBoardCards(sample, { priority: "p0" }).map((c) => c.id)).toEqual(["c1"]);
    expect(filterBoardCards(sample, { priority: "p1" }).map((c) => c.id)).toEqual(["c2"]);
    expect(filterBoardCards(sample, { priority: "all" })).toHaveLength(4);
  });

  it("filters by assignee scope (mine and ai)", () => {
    expect(
      filterBoardCards(sample, { assignee: "mine", currentMemberId: "mem_alice" }).map(
        (c) => c.id,
      ),
    ).toEqual(["c1"]);
    expect(filterBoardCards(sample, { assignee: "mine" })).toEqual([]);
    expect(filterBoardCards(sample, { assignee: "ai" }).map((c) => c.id)).toEqual([
      "c2",
      "c3",
    ]);
  });

  it("filters by search query across title, description, and labels", () => {
    expect(filterBoardCards(sample, { query: "backoff" }).map((c) => c.id)).toEqual(["c1"]);
    expect(filterBoardCards(sample, { query: "ui" }).map((c) => c.id)).toEqual(["c2"]);
    expect(filterBoardCards(sample, { query: "拖拽" }).map((c) => c.id)).toEqual(["c3"]);
    expect(filterBoardCards(sample, { query: "  " })).toHaveLength(4);
  });

  it("combines priority, assignee, and search filters", () => {
    const result = filterBoardCards(sample, {
      priority: "p2",
      assignee: "ai",
      query: "测试",
    });
    expect(result.map((c) => c.id)).toEqual(["c3"]);
  });
});

describe("reorderCardsOptimistic", () => {
  it("reorders within the same column (up and down) with contiguous positions", () => {
    const cards: BoardCard[] = [
      makeCard({ id: "a", column: "todo", position: 0 }),
      makeCard({ id: "b", column: "todo", position: 1 }),
      makeCard({ id: "c", column: "todo", position: 2 }),
    ];

    const movedUp = reorderCardsOptimistic(cards, "c", "todo", 0);
    expect(movedUp.map((c) => [c.id, c.position])).toEqual([
      ["c", 0],
      ["a", 1],
      ["b", 2],
    ]);
    // Input remains unmutated
    expect(cards.map((c) => [c.id, c.position])).toEqual([
      ["a", 0],
      ["b", 1],
      ["c", 2],
    ]);

    const movedDown = reorderCardsOptimistic(movedUp, "c", "todo", 2);
    expect(movedDown.map((c) => [c.id, c.position])).toEqual([
      ["a", 0],
      ["b", 1],
      ["c", 2],
    ]);
  });

  it("moves across columns and reindexes both source and destination columns", () => {
    const cards: BoardCard[] = [
      makeCard({ id: "t0", column: "todo", position: 0 }),
      makeCard({ id: "t1", column: "todo", position: 1 }),
      makeCard({ id: "t2", column: "todo", position: 2 }),
      makeCard({ id: "p0", column: "in_progress", position: 0 }),
      makeCard({ id: "p1", column: "in_progress", position: 1 }),
    ];

    const moved = reorderCardsOptimistic(cards, "t1", "in_progress", 1);
    const grouped = groupCardsByColumn(moved);
    expect(grouped.todo.map((c) => [c.id, c.position])).toEqual([
      ["t0", 0],
      ["t2", 1],
    ]);
    expect(grouped.in_progress.map((c) => [c.id, c.column, c.position])).toEqual([
      ["p0", "in_progress", 0],
      ["t1", "in_progress", 1],
      ["p1", "in_progress", 2],
    ]);
  });

  it("clamps out-of-range positions and ignores unknown card ids", () => {
    const cards: BoardCard[] = [
      makeCard({ id: "t0", column: "todo", position: 0 }),
      makeCard({ id: "d0", column: "done", position: 0 }),
    ];

    const movedEnd = reorderCardsOptimistic(cards, "t0", "done", 99);
    const grouped = groupCardsByColumn(movedEnd);
    expect(grouped.todo).toEqual([]);
    expect(grouped.done.map((c) => [c.id, c.position])).toEqual([
      ["d0", 0],
      ["t0", 1],
    ]);

    const untouched = reorderCardsOptimistic(cards, "missing", "done", 0);
    expect(untouched.map((c) => c.id)).toEqual(["t0", "d0"]);
  });
});

describe("BoardClient", () => {
  it("calls expected REST routes and payloads", async () => {
    const card = makeCard({ id: "card/1" });
    const req = vi.fn(async <T,>(path: string, _init?: RequestInit): Promise<T> => {
      if (path === "/team/board/cards" && !_init?.method) {
        return { cards: [card] } as T;
      }
      if (path.endsWith("/delegate")) {
        return { card: { ...card, column: "in_progress", session_id: "sess_1" }, session_id: "sess_1" } as T;
      }
      return card as T;
    });

    const client = new BoardClient(
      <T,>(path: string, init?: RequestInit) => req(path, init) as Promise<T>,
    );
    const listed = await client.listCards();
    expect(listed).toEqual([card]);
    expect(req).toHaveBeenLastCalledWith("/team/board/cards", { signal: undefined });

    await client.createCard({ title: "New", priority: "p1", column: "todo" });
    expect(req).toHaveBeenLastCalledWith("/team/board/cards", {
      method: "POST",
      body: JSON.stringify({ title: "New", priority: "p1", column: "todo" }),
    });

    await client.updateCard("card/1", { assignee_member_id: null, title: "Renamed" });
    expect(req).toHaveBeenLastCalledWith("/team/board/cards/card%2F1", {
      method: "PATCH",
      body: JSON.stringify({ assignee_member_id: null, title: "Renamed" }),
    });

    await client.moveCard("card/1", "in_review", 2);
    expect(req).toHaveBeenLastCalledWith("/team/board/cards/card%2F1/move", {
      method: "POST",
      body: JSON.stringify({ column: "in_review", position: 2 }),
    });

    const delegated = await client.delegateCard("card/1", { assistant_id: "ast_1" });
    expect(delegated.session_id).toBe("sess_1");
    expect(req).toHaveBeenLastCalledWith("/team/board/cards/card%2F1/delegate", {
      method: "POST",
      body: JSON.stringify({ assistant_id: "ast_1" }),
    });

    await client.deleteCard("card/1");
    expect(req).toHaveBeenLastCalledWith("/team/board/cards/card%2F1", {
      method: "DELETE",
    });
  });
});
