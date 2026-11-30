import type React from "react";
import type { ReactNode } from "react";
import { Icon } from "../../ui/components/Icons";
import { foldKeys, menuAt } from "../rowActions";

/** a row's state, each one a class the sidebar's one set of row styles knows */
const FLAG_CLASS = {
  /** what the pane in use shows */
  selected: "selected",
  /** the connection whose bucket the pane shows (its name in the accent colour) */
  active: "active",
  /** clicked once: waits for a double click, ↵ or the menu's Open */
  chosen: "chosen",
  /** picked with others to organize (⌘-click) */
  picked: "picked",
  /** folded shut over what the pane shows */
  holdsActive: "holds-active",
  /** connections dragged over it would land here */
  dropOver: "drop-over",
  /** hidden from the sidebar, on show to bring back */
  dim: "is-hidden",
  /** an action row ("New bucket", "2 hidden"), quieter than a place */
  link: "link",
  /** the lead in the accent colour (favorites) */
  accent: "lead-accent",
} as const;
export type RowFlag = keyof typeof FLAG_CLASS;

export type SideRowProps = Omit<React.HTMLAttributes<HTMLElement>, "children"> & {
  /** 1: a connection, a group, a kind of server (folds, or opens as one place); 2: what's in one (a bucket, a folder, a favorite) */
  level: 1 | 2;
  /** the badge or icon, in the column every row shares */
  lead: ReactNode;
  label: ReactNode;
  labelTitle?: string;
  /** how many it holds (a group's connections) */
  count?: number;
  /** marks after the name: pin, drive, tunnel, a remove button */
  marks?: ReactNode;
  /** folds open and shut: a caret at the end, arrow keys fold; `caretTitle` makes the caret a button of its own */
  fold?: { open: boolean; toggle: () => void; caretTitle?: string };
  /** right-click: a menu at the pointer */
  menu?: (x: number, y: number) => void;
  flags?: Partial<Record<RowFlag, boolean>>;
  /** a plain button (an action row) instead of a focusable row */
  as?: "button";
  [data: `data-${string}`]: string | undefined;
};

/**
 * One row of the sidebar, whatever it stands for: lead, name, count, marks, caret. Its look comes
 * from its level and flags only (`.side-row` in styles.css), its behaviour from `rowActions`.
 */
export function SideRow({ level, lead, label, labelTitle, count, marks, fold, menu, flags, as, className, onKeyDown, ...rest }: SideRowProps) {
  const cls = [
    "side-item side-row",
    `lv-${level}`,
    fold ? "foldable" : "",
    fold?.open ? "open" : "",
    ...Object.entries(flags ?? {}).map(([k, on]) => (on ? FLAG_CLASS[k as RowFlag] : "")),
    className ?? "",
  ]
    .filter(Boolean)
    .join(" ");
  const caret =
    fold &&
    (fold.caretTitle ? (
      <button
        type="button"
        className="side-caret-btn"
        tabIndex={-1}
        onClick={(e) => {
          e.stopPropagation();
          fold.toggle();
        }}
        onDoubleClick={(e) => e.stopPropagation()}
        title={fold.caretTitle}
        aria-hidden="true"
      >
        <Icon name="chevron" size={13} className="side-caret" />
      </button>
    ) : (
      <Icon name="chevron" size={13} className="side-caret" />
    ));
  const body = (
    <>
      <span className="side-lead" aria-hidden="true">
        {lead}
      </span>
      <span className="side-label" title={labelTitle}>
        {label}
      </span>
      {count != null && (
        <span className="side-count" aria-hidden="true">
          {count}
        </span>
      )}
      {marks}
      {caret}
    </>
  );
  if (as === "button")
    return (
      <button type="button" className={cls} onKeyDown={onKeyDown} onContextMenu={menuAt(menu)} {...rest}>
        {body}
      </button>
    );
  return (
    <div
      role="button"
      tabIndex={0}
      aria-expanded={fold ? fold.open : undefined}
      onContextMenu={menuAt(menu)}
      {...rest}
      className={cls}
      onKeyDown={onKeyDown ?? (fold ? foldKeys(fold.open, fold.toggle) : undefined)}
    >
      {body}
    </div>
  );
}

/** A row that folds open on rows of its own (a group, a kind of server, a connection's buckets). */
export function SideGroup({ name, row, bodyClass, children }: { name: string; row: SideRowProps & { fold: NonNullable<SideRowProps["fold"]> }; bodyClass?: string; children: ReactNode }) {
  return (
    <div className="side-group" role="group" aria-label={name}>
      <SideRow {...row} />
      {row.fold.open && <div className={`side-body ${bodyClass ?? ""}`}>{children}</div>}
    </div>
  );
}
