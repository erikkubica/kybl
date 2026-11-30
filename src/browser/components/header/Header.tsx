/**
 * A pane's header, the same for a file pane and a terminal:
 *
 *   Header
 *   ├─ HistoryNav     ← →
 *   ├─ Breadcrumb
 *   │  ├─ Source      the connection's badge and name (its menu differs per pane)
 *   │  ├─ Path        the steps down to the folder on screen
 *   │  └─ after       the git branch, a terminal's "following"
 *   └─ the pane's own buttons
 *
 * Its empty part (padding, the spacer, the room around the path) is the grip that drags the pane
 * elsewhere in the layout; a right-click anywhere but a text field opens the pane's "…" menu there.
 */
import type { ReactNode } from "react";

export function Header({
  onGrip,
  onMenuAt,
  rowClass = "",
  below,
  children,
}: {
  /** a press on the empty part: dragging the pane (absent when there is nowhere to move it) */
  onGrip?: (e: React.PointerEvent<HTMLElement>) => void;
  /** a right-click on the header: the pane's "…" menu at the pointer */
  onMenuAt: (x: number, y: number) => void;
  rowClass?: string;
  /** under the row, inside the header (a file pane's filter row) */
  below?: ReactNode;
  children: ReactNode;
}) {
  return (
    <header
      className={`chrome ${onGrip ? "can-move" : ""}`}
      onContextMenu={(e) => {
        if ((e.target as Element).closest("input, textarea")) return;
        e.preventDefault();
        onMenuAt(e.clientX, e.clientY);
      }}
      onPointerDown={
        onGrip &&
        ((e) => {
          const t = e.target as Element;
          if (t === e.currentTarget || t.matches(".toolbar, .toolbar > .spacer, .toolbar > .path-bar") || t.closest(".crumb-sep")) onGrip(e);
        })
      }
    >
      <div className={`toolbar ${rowClass}`}>{children}</div>
      {below}
    </header>
  );
}
