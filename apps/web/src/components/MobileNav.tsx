import { TopPillNav, type NavPillar } from "../shell/TopPillNav";

export type MobileTab = NavPillar;

/**
 * Phone navigation wrapper delegating to the unified `TopPillNav` Midnight Glass bar
 * (with `.mobile-top-scrim`, staggered-bars menu button, `主页 / 聊天 / 项目`, attention dot,
 * and circular emerald avatar). Shown only on narrow screens via CSS.
 */
export function MobileNav({
  active,
  displayName,
  teamTabs,
  attentionCount = 0,
  menuLabel,
  onSelect,
  onMenu,
  onAvatar,
}: {
  active: MobileTab;
  displayName: string | null;
  /** Home and projects need a team server; without one only the chat tab shows. */
  teamTabs: boolean;
  attentionCount?: number;
  menuLabel?: string;
  onSelect: (tab: MobileTab) => void;
  onMenu: () => void;
  onAvatar: () => void;
}) {
  return (
    <TopPillNav
      variant="mobile"
      active={active}
      displayName={displayName}
      teamTabs={teamTabs}
      attentionCount={attentionCount}
      menuLabel={menuLabel}
      onSelect={onSelect}
      onMenu={onMenu}
      onAvatar={onAvatar}
    />
  );
}
