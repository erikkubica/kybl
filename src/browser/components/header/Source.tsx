/**
 * The first step of a pane's Breadcrumb: the connection's badge and name in one pill. What a click
 * opens is the pane's (a file pane: other connections and buckets; a terminal: another shell).
 */
import type { ReactNode } from "react";

export type SourceProps = {
  badge: ReactNode;
  /** the tooltip, and what a screen reader says */
  title: string;
  label: string;
  /** a click, with the point under the pill to open a menu at */
  onClick: (x: number, y: number) => void;
};

/** "Hetzner · switch connection" from a name and what the pill does ("Switch connection") */
export const sourceText = (name: string | undefined, does: string, sep: string) => (name ? `${name}${sep}${does[0].toLowerCase()}${does.slice(1)}` : does);

export function Source({
  s,
  name,
  here,
  muted,
  drop,
  onClick,
  onContextMenu,
}: {
  s: SourceProps;
  name: string;
  /** the connection's top is on screen: the step is the current one */
  here?: boolean;
  muted?: boolean;
  drop?: string;
  onClick: (e: React.MouseEvent<HTMLButtonElement>) => void;
  onContextMenu: (e: React.MouseEvent<HTMLButtonElement>) => void;
}) {
  return (
    <button
      type="button"
      className={`crumb crumb-top crumb-lead ${here ? "current" : ""} ${muted ? "muted" : ""}`}
      title={s.title}
      aria-label={s.label}
      aria-haspopup="menu"
      data-drop={drop}
      onClick={onClick}
      onContextMenu={onContextMenu}
    >
      {s.badge}
      <span className="crumb-label">{name}</span>
    </button>
  );
}
