import type { ReactNode } from "react";
import { Icon } from "../../ui/components/Icons";
import type { SideSection, useSideSort } from "../sideSort";

/**
 * A part of the sidebar (Favorites, This Mac, Groups, Connections): its heading folds it shut and
 * orders it; its rows show while it's open. The Connections heading also takes dropped connections
 * out of their group.
 */
export function SideNavSection({
  title,
  count,
  section,
  side,
  onSort,
  onContextMenu,
  dropOver,
  drop,
  className,
  children,
}: {
  title: string;
  count?: number;
  section: SideSection;
  side: ReturnType<typeof useSideSort>;
  onSort: (k: SideSection, x: number, y: number) => void;
  onContextMenu?: (x: number, y: number) => void;
  dropOver?: boolean;
  drop?: boolean;
  className?: string;
  children: ReactNode;
}) {
  const shut = side.folded.has(section);
  return (
    <div className={`side-section ${className ?? ""}`}>
      <div
        className={`side-head sect ${dropOver ? "drop-over" : ""} ${shut ? "shut" : ""}`}
        {...(drop ? { "data-conn-drop": "" } : {})}
        onContextMenu={
          onContextMenu &&
          ((e) => {
            e.preventDefault();
            onContextMenu(e.clientX, e.clientY);
          })
        }
      >
        <button type="button" className="side-head-fold" aria-expanded={!shut} onClick={() => side.fold(section)} title={shut ? `Show ${title}` : `Fold ${title} shut`}>
          <span>{title}</span>
          {count != null && <span className="side-count">{count}</span>}
          <Icon name="chevron" size={10} className="side-head-chev" />
        </button>
        <button
          type="button"
          className="icon-btn side-head-sort"
          onClick={(e) => {
            const r = e.currentTarget.getBoundingClientRect();
            onSort(section, Math.round(r.left), Math.round(r.bottom + 2));
          }}
          title={`Sort ${title}`}
          aria-label={`Sort ${title}`}
        >
          <Icon name="sort" size={12} />
        </button>
      </div>
      {!shut && children}
    </div>
  );
}
