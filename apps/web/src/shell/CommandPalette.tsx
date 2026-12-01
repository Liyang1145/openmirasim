import {
  Activity,
  CalendarClock,
  Columns2,
  GitCompare,
  Home,
  MessageSquare,
  MessagesSquare,
  Moon,
  Plug,
  Plus,
  Search,
  Server,
  Shield,
  Sun,
  Terminal as TermIcon,
} from "lucide-react";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { sessionDisplayTitle } from "../components/Sidebar";
import { listServerProfiles } from "../desktop/tauriBridge";
import type { ServerProfile, SessionSummary } from "../protocol/types";
import type { NavPillar } from "./TopPillNav";

interface CommandItem {
  id: string;
  group: "支柱" | "操作" | "会话" | "服务器 Profile";
  label: string;
  subtitle?: string;
  shortcut?: string;
  keywords?: string;
  icon: ReactNode;
  run: () => void;
}

export interface CommandPaletteProps {
  open: boolean;
  theme: "dark" | "light";
  teamTabs: boolean;
  canCreateSession: boolean;
  hasSelectedSession: boolean;
  sessions: SessionSummary[];
  selectedSessionId: string | null;
  onClose: () => void;
  onSelectPillar: (pillar: NavPillar) => void;
  onSelectSession: (sessionId: string) => void;
  onNewSession: () => void;
  onToggleSplit: () => void;
  onToggleTerminal: () => void;
  onToggleWorktree: () => void;
  onToggleInspector: () => void;
  onOpenHubConsole: () => void;
  onOpenAutomationConsole: () => void;
  onOpenTeamConsole: () => void;
  onToggleTheme: () => void;
  onSelectProfile?: (profile: ServerProfile) => void;
}

export function CommandPalette({
  open,
  theme,
  teamTabs,
  canCreateSession,
  hasSelectedSession,
  sessions,
  selectedSessionId,
  onClose,
  onSelectPillar,
  onSelectSession,
  onNewSession,
  onToggleSplit,
  onToggleTerminal,
  onToggleWorktree,
  onToggleInspector,
  onOpenHubConsole,
  onOpenAutomationConsole,
  onOpenTeamConsole,
  onToggleTheme,
  onSelectProfile,
}: CommandPaletteProps) {
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const [profiles, setProfiles] = useState<ServerProfile[]>([]);
  const inputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setActiveIndex(0);
    window.requestAnimationFrame(() => inputRef.current?.focus());
    void listServerProfiles()
      .then(setProfiles)
      .catch(() => setProfiles([]));
  }, [open]);

  const allItems = useMemo<CommandItem[]>(() => {
    const items: CommandItem[] = [];

    if (teamTabs) {
      items.push({
        id: "pillar-home",
        group: "支柱",
        label: "主页 · 待处理与审批",
        subtitle: "Attention Inbox",
        shortcut: "Ctrl+1",
        keywords: "home zhuye inbox attention 审批 待处理",
        icon: <Home size={14} />,
        run: () => onSelectPillar("home"),
      });
    }
    items.push({
      id: "pillar-chat",
      group: "支柱",
      label: "聊天 · Agent 会话工作台",
      subtitle: "Chat & Sessions",
      shortcut: "Ctrl+2",
      keywords: "chat liaotian session workbench 会话",
      icon: <MessageSquare size={14} />,
      run: () => onSelectPillar("chat"),
    });
    if (teamTabs) {
      items.push({
        id: "pillar-projects",
        group: "支柱",
        label: "项目 · 协作空间与交付",
        subtitle: "Projects & Team Workspace",
        shortcut: "Ctrl+3",
        keywords: "projects xiangmu team rooms tasks issues 协作空间",
        icon: <MessagesSquare size={14} />,
        run: () => onSelectPillar("projects"),
      });
    }

    if (canCreateSession) {
      items.push({
        id: "action-new-session",
        group: "操作",
        label: "新建会话",
        subtitle: "创建新的 Agent 会话",
        keywords: "new create session agent",
        icon: <Plus size={14} />,
        run: onNewSession,
      });
    }
    if (hasSelectedSession) {
      items.push({
        id: "action-split",
        group: "操作",
        label: "分屏",
        subtitle: "切换单会话 / 多会话分屏模式",
        shortcut: "Ctrl+\\",
        keywords: "split panes 分屏",
        icon: <Columns2 size={14} />,
        run: onToggleSplit,
      });
      items.push({
        id: "action-terminal",
        group: "操作",
        label: "终端",
        subtitle: "切换对话流 / 原生 PTY 终端",
        shortcut: "Ctrl+J",
        keywords: "terminal pty shell xterm 终端",
        icon: <TermIcon size={14} />,
        run: onToggleTerminal,
      });
      items.push({
        id: "action-worktree",
        group: "操作",
        label: "Worktree Diff",
        subtitle: "切换 Git Diff、文件树与审批规则抽屉",
        shortcut: "Ctrl+Shift+D",
        keywords: "worktree git diff files rules",
        icon: <GitCompare size={14} />,
        run: onToggleWorktree,
      });
    }
    items.push(
      {
        id: "action-inspector",
        group: "操作",
        label: "事件流诊断 (Event Inspector)",
        subtitle: "查看 seq 同步状态与原始事件",
        shortcut: "Ctrl+Shift+I",
        keywords: "inspector diagnostics events seq",
        icon: <Activity size={14} />,
        run: onToggleInspector,
      },
      {
        id: "action-hub",
        group: "操作",
        label: "MCP & Skills",
        subtitle: "打开 Space / Workspace 两级 MCP Hub 与 Skills",
        keywords: "mcp skills hub tools plugins",
        icon: <Plug size={14} />,
        run: onOpenHubConsole,
      },
      {
        id: "action-automation",
        group: "操作",
        label: "自动化编排",
        subtitle: "Schedules 定时任务、Goals 与跨会话派发",
        keywords: "automation schedules goals dispatches 定时",
        icon: <CalendarClock size={14} />,
        run: onOpenAutomationConsole,
      },
      {
        id: "action-security",
        group: "操作",
        label: "团队与安全",
        subtitle: "成员角色、设备 Token、KeyProxy 与审计日志",
        keywords: "team console security members tokens audit",
        icon: <Shield size={14} />,
        run: onOpenTeamConsole,
      },
      {
        id: "action-theme",
        group: "操作",
        label: "切换深浅主题",
        subtitle: theme === "dark" ? "当前深色 · 切换为浅色" : "当前浅色 · 切换为深色",
        keywords: "theme dark light 主题 深色 浅色",
        icon: theme === "dark" ? <Sun size={14} /> : <Moon size={14} />,
        run: onToggleTheme,
      }
    );

    for (const s of sessions) {
      const title = sessionDisplayTitle(s);
      items.push({
        id: `session-${s.id}`,
        group: "会话",
        label: title,
        subtitle: `${s.config.harness_id} · ${s.status}${s.id === selectedSessionId ? " · 当前" : ""}`,
        keywords: `${s.config.harness_id} ${s.config.cwd} ${s.id}`,
        icon: <MessageSquare size={14} />,
        run: () => onSelectSession(s.id),
      });
    }

    if (onSelectProfile) {
      for (const p of profiles) {
        items.push({
          id: `profile-${p.id}`,
          group: "服务器 Profile",
          label: p.name,
          subtitle: p.serverUrl,
          keywords: `${p.name} ${p.serverUrl} server profile`,
          icon: <Server size={14} />,
          run: () => onSelectProfile(p),
        });
      }
    }

    return items;
  }, [
    teamTabs,
    canCreateSession,
    hasSelectedSession,
    sessions,
    selectedSessionId,
    profiles,
    theme,
    onSelectPillar,
    onSelectSession,
    onNewSession,
    onToggleSplit,
    onToggleTerminal,
    onToggleWorktree,
    onToggleInspector,
    onOpenHubConsole,
    onOpenAutomationConsole,
    onOpenTeamConsole,
    onToggleTheme,
    onSelectProfile,
  ]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return allItems;
    return allItems.filter((item) => {
      const hay = `${item.label} ${item.subtitle ?? ""} ${item.keywords ?? ""} ${item.group}`.toLowerCase();
      return hay.includes(q);
    });
  }, [allItems, query]);

  useEffect(() => {
    setActiveIndex(0);
  }, [query]);

  if (!open) return null;

  const clampedIndex = Math.min(activeIndex, Math.max(0, filtered.length - 1));

  const execute = (item: CommandItem | undefined) => {
    if (!item) return;
    onClose();
    item.run();
  };

  return (
    <div
      className="cmd-palette-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="命令面板"
      id="command-palette"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="cmd-palette-card">
        <div className="cmd-palette-input-wrap">
          <Search size={15} aria-hidden="true" />
          <input
            ref={inputRef}
            type="text"
            className="cmd-palette-input"
            placeholder="搜索会话、支柱、命令或服务器配置…"
            aria-label="搜索命令或会话"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing) return;
              if (e.key === "Escape") {
                e.preventDefault();
                onClose();
              } else if (e.key === "ArrowDown") {
                e.preventDefault();
                setActiveIndex((i) =>
                  filtered.length ? (i + 1) % filtered.length : 0
                );
              } else if (e.key === "ArrowUp") {
                e.preventDefault();
                setActiveIndex((i) =>
                  filtered.length
                    ? (i - 1 + filtered.length) % filtered.length
                    : 0
                );
              } else if (e.key === "Enter") {
                e.preventDefault();
                execute(filtered[clampedIndex]);
              }
            }}
          />
          <kbd className="cmd-palette-esc">Esc</kbd>
        </div>

        <div className="cmd-palette-list" role="listbox" aria-label="匹配结果">
          {filtered.length === 0 ? (
            <div className="cmd-palette-empty">未找到匹配的会话或命令</div>
          ) : (
            filtered.map((item, idx) => {
              const active = idx === clampedIndex;
              const prevGroup = idx > 0 ? filtered[idx - 1].group : null;
              return (
                <div key={item.id}>
                  {item.group !== prevGroup && (
                    <div className="cmd-palette-group">{item.group}</div>
                  )}
                  <button
                    type="button"
                    role="option"
                    aria-selected={active}
                    className={`cmd-palette-item ${active ? "active" : ""}`}
                    onMouseEnter={() => setActiveIndex(idx)}
                    onClick={() => execute(item)}
                  >
                    <span className="cmd-palette-item-icon">{item.icon}</span>
                    <span className="cmd-palette-item-main">
                      <span className="cmd-palette-item-label">{item.label}</span>
                      {item.subtitle && (
                        <span className="cmd-palette-item-sub">{item.subtitle}</span>
                      )}
                    </span>
                    {item.shortcut && (
                      <kbd className="cmd-palette-shortcut">{item.shortcut}</kbd>
                    )}
                  </button>
                </div>
              );
            })
          )}
        </div>
      </div>
    </div>
  );
}
