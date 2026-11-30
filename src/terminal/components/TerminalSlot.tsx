/**
 * A terminal pane on screen: a compact header like a file pane's (a terminal badge, the
 * connection › folder, ⋯ on the right; its empty part is the grip to drag the pane), and the
 * terminal itself, loaded with xterm.js as a chunk of its own the first time one shows.
 * `data-own-keys` keeps app-wide shortcuts that a shell needs (⌘K) out of it.
 */
import "./terminal.css";
import { lazy, Suspense, type CSSProperties } from "react";
import { Icon } from "../../ui/components/Icons";
import type { MenuItem } from "../../ui/components/Dialogs";
import { Header } from "../../browser/components/header/Header";
import { HistoryNav } from "../../browser/components/header/HistoryNav";
import { Breadcrumb } from "../../browser/components/header/Breadcrumb";
import type { PaneId } from "../../browser/types";
import { terminalAction, type TermSpec } from "../api";

const TermView = lazy(() => import("./TermView"));

const MAC = /Mac/i.test(navigator.platform || navigator.userAgent);
const K = (k: string) => (MAC ? `⌘${k}` : `Ctrl+Shift+${k}`);

export type TerminalSlotProps = {
  id: PaneId;
  spec: TermSpec;
  /** the connection's name, and the folder's path as shown */
  connName: string;
  path: string;
  active: boolean;
  dual: boolean;
  lifted?: boolean;
  /** files from Finder over it: "paste" types their paths in, "refuse" (a server's shell) takes none */
  drop?: "paste" | "refuse" | null;
  style?: CSSProperties;
  onActivate: () => void;
  onGrip?: (e: React.PointerEvent<HTMLElement>) => void;
  onClose: () => void;
  /** ⌃` inside the terminal: back to the file pane */
  onToggle: () => void;
  /** the folders of this terminal's connection, in a file pane */
  onFolders: () => void;
  /** the connection badge: another connection's shell in this pane */
  onSwitch: (x: number, y: number) => void;
  /** it `cd`s wherever the file pane it opened from goes; `canFollow`: that pane is on screen */
  follow: boolean;
  canFollow: boolean;
  onFollow: () => void;
  /** why it didn't follow last time ("not following: busy"), or null */
  note: string | null;
  menu: (x: number, y: number, items: MenuItem[]) => void;
  /** split, move, size and close the other panes, as a file pane's panes menu has them */
  paneItems: () => MenuItem[];
  /** the split button: where a new pane goes, as a file pane's panes button */
  onPanes: (x: number, y: number) => void;
  /** Back brought this terminal back over files: Forward goes to them again */
  onForward?: () => void;
};

export function TerminalSlot(p: TerminalSlotProps) {
  const { spec } = p;
  const act = (a: Parameters<typeof terminalAction>[1]) => () => terminalAction(spec.sid, a);
  const more = (e: React.MouseEvent) => {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    moreAt(r.left, r.bottom + 4);
  };
  const moreAt = (x: number, y: number) =>
    p.menu(x, y, [
      { type: "item", label: "Clear", icon: "x", hint: K("K"), onClick: act("clear") },
      { type: "item", label: "Restart shell", icon: "refresh", onClick: act("restart") },
      { type: "sep" },
      { type: "item", label: "Follow the folder above", checked: p.follow, disabled: !p.canFollow && !p.follow, onClick: p.onFollow },
      { type: "sep" },
      { type: "item", label: "Copy", icon: "copy", hint: K("C"), onClick: act("copy") },
      { type: "item", label: "Paste", icon: "copy", hint: K("V"), onClick: act("paste") },
      { type: "sep" },
      { type: "item", label: "Bigger text", icon: "plus", hint: K("+"), onClick: act("font+") },
      { type: "item", label: "Smaller text", hint: K("−"), onClick: act("font-") },
      { type: "item", label: "Actual size", hint: K("0"), onClick: act("font0") },
      { type: "sep" },
      ...p.paneItems(),
      { type: "sep" },
      { type: "item", label: "Close terminal", icon: "x", hint: MAC ? "⌘W" : undefined, onClick: p.onClose },
    ]);
  return (
    <section
      className={`browser-pane term-pane ${p.dual ? (p.active ? "is-active" : "is-inactive") : ""} ${p.lifted ? "lifted" : ""}`}
      data-pane={p.id}
      data-drop-pane=""
      data-own-keys=""
      data-active-pane={p.active ? "" : undefined}
      aria-label={`Terminal, ${p.connName} ${p.path}`}
      onMouseDownCapture={p.onActivate}
      onFocusCapture={p.onActivate}
      style={p.style}
    >
      <Header onGrip={p.onGrip} onMenuAt={moreAt}>
        {p.onForward && <HistoryNav onBack={() => {}} onForward={p.onForward} canBack={false} canForward />}
        <Breadcrumb
          // its folder: a click shows that folder's files (as the folder button does)
          crumbs={[{ label: p.connName }, { label: p.path, go: p.onFolders }]}
          source={{
            badge: (
              <span className="pbadge term-badge" aria-hidden>
                <Icon name="terminal" size={12} />
              </span>
            ),
            title: `${p.connName} · switch connection`,
            label: `${p.connName}, switch connection`,
            onClick: p.onSwitch,
          }}
          after={
            p.follow && (
              <span
                className={`term-follow ${p.note ? "off" : ""}`}
                title={
                  p.note
                    ? "Kybl types into a shell only while it waits at its prompt. It follows again on the next folder change."
                    : "Goes wherever the folder of the pane it opened from goes"
                }
              >
                {p.note ?? "following"}
              </span>
            )
          }
        />
        <div className="spacer" />
        <button className="icon-btn" onClick={p.onFolders} title={`Folders on ${p.connName}`} aria-label={`Folders on ${p.connName}`}>
          <Icon name="folder" />
        </button>
        <button
          className="icon-btn"
          onClick={(e) => {
            const r = e.currentTarget.getBoundingClientRect();
            p.onPanes(r.left, r.bottom + 4);
          }}
          title="Split or arrange panes"
          aria-label="Split or arrange panes"
          aria-haspopup="menu"
        >
          <Icon name="dual-pane" />
        </button>
        <button className="icon-btn" onClick={more} title="Terminal actions" aria-label="Terminal actions" aria-haspopup="menu">
          <Icon name="more" />
        </button>
      </Header>
      <div className="content term-content">
        <Suspense fallback={null}>
          <TermView spec={spec} onToggle={p.onToggle} />
        </Suspense>
        {p.drop && (
          <div className="drop-overlay">
            {p.drop === "paste" ? (
              <div className="drop-card">
                <Icon name="terminal" size={34} />
                <strong>Drop to paste the paths</strong>
                <span>into this terminal</span>
              </div>
            ) : (
              <div className="drop-card refused">
                <Icon name="alert" size={34} />
                <strong>Can't drop here</strong>
                <span>This terminal runs on a server</span>
              </div>
            )}
          </div>
        )}
      </div>
    </section>
  );
}
