import { Menu } from "lucide-react";

export type MobileTab = "home" | "chat" | "projects";

const TABS: { id: MobileTab; label: string }[] = [
  { id: "home", label: "主页" },
  { id: "chat", label: "会话" },
  { id: "projects", label: "项目" },
];

/**
 * Phone navigation: a floating bar with the menu on the left, three pill tabs in the
 * middle and the member's avatar on the right. Shown only on narrow screens (CSS).
 */
export function MobileNav({
  active,
  displayName,
  teamTabs,
  onSelect,
  onMenu,
  onAvatar,
}: {
  active: MobileTab;
  displayName: string | null;
  /** Home and projects need a team server; without one only the chat tab shows. */
  teamTabs: boolean;
  onSelect: (tab: MobileTab) => void;
  onMenu: () => void;
  onAvatar: () => void;
}) {
  const initial = (displayName?.trim()[0] ?? "我").toUpperCase();
  const tabs = teamTabs ? TABS : TABS.filter((t) => t.id === "chat");
  return (
    <nav className="mobile-nav" aria-label="主导航">
      <button type="button" className="mobile-nav-round" onClick={onMenu} aria-label="打开会话列表">
        <Menu size={20} />
      </button>
      <div className="mobile-nav-tabs" role="tablist">
        {tabs.map((t) => (
          <button
            key={t.id}
            type="button"
            role="tab"
            id={`mobile-tab-${t.id}`}
            aria-selected={active === t.id}
            className={`mobile-nav-tab ${active === t.id ? "active" : ""}`}
            onClick={() => onSelect(t.id)}
          >
            {t.label}
          </button>
        ))}
      </div>
      <button
        type="button"
        className="mobile-nav-avatar"
        onClick={onAvatar}
        aria-label={displayName ? `${displayName} 的账号与安全` : "账号与安全"}
      >
        {initial}
      </button>
    </nav>
  );
}
