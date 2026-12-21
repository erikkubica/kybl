/**
 * A workspace's settings, in a popover under its tab (the tab's cog, or "Settings…" in its menu):
 * its name, a colour for its tab, what each of its terminals runs when it starts, its starting
 * layout (layouts.ts: kept to go back to, or to open from every time), and Duplicate / Close.
 */
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { Icon } from "../../ui/components/Icons";
import type { PaneId } from "../../browser/types";
import { WS_COLORS } from "../lib/workspaces";

/** One of the workspace's terminals: where it opens, and its startup commands as typed (one per line). */
export type TerminalView = { id: PaneId; label: string; startup: string };

/** A workspace's starting layout as the popover shows it. */
export type StartView = {
  /** what it opens, in a few words ("3 panes · acme, public_html, terminal") */
  summary: string;
  /** the workspace opens from it every time, not where it was left */
  always: boolean;
  /** the layout on screen is the starting layout (nothing to update) */
  matches: boolean;
};

export type WorkspaceSettingsProps = {
  name: string;
  color: string | null;
  terminals: TerminalView[];
  /** its starting layout, or null before one is kept */
  start: StartView | null;
  canClose: boolean;
  anchor: DOMRect;
  onRename: (name: string) => void;
  onColor: (color: string | null) => void;
  /** the layout on screen becomes the starting layout */
  onKeepStart: () => void;
  onBackToStart: () => void;
  onForgetStart: () => void;
  onAlwaysStart: (on: boolean) => void;
  onStartup: (pane: PaneId, text: string) => void;
  onDuplicate: () => void;
  onClose: () => void;
  onDismiss: () => void;
};

const WIDTH = 300;

export function WorkspaceSettings(p: WorkspaceSettingsProps) {
  const box = useRef<HTMLDivElement>(null);
  const [name, setName] = useState(p.name);
  const nameRef = useRef(name);
  nameRef.current = name;
  const dismiss = useRef(p.onDismiss);
  dismiss.current = p.onDismiss;
  const rename = useRef(p.onRename);
  rename.current = p.onRename;
  const left = Math.max(8, Math.min(window.innerWidth - WIDTH - 8, p.anchor.left));
  const top = p.anchor.bottom + 6;
  // (taller than the room below: it scrolls, so Duplicate and Close stay in reach)

  // a name typed and then left (a click elsewhere, Escape) is kept
  const commit = () => {
    const n = nameRef.current.trim();
    if (n && n !== p.name) rename.current(n);
  };
  const commitRef = useRef(commit);
  commitRef.current = commit;

  useEffect(() => {
    const down = (e: PointerEvent) => {
      const t = e.target as Element;
      if (box.current?.contains(t) || t.closest?.(".ws-cog, .ctx-menu")) return;
      commitRef.current();
      dismiss.current();
    };
    const key = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      commitRef.current();
      dismiss.current();
    };
    const away = () => {
      commitRef.current();
      dismiss.current();
    };
    window.addEventListener("pointerdown", down, true);
    window.addEventListener("keydown", key, true);
    window.addEventListener("resize", away);
    return () => {
      window.removeEventListener("pointerdown", down, true);
      window.removeEventListener("keydown", key, true);
      window.removeEventListener("resize", away);
    };
  }, []);
  // the name field takes the keyboard when it opens
  useLayoutEffect(() => {
    box.current?.querySelector<HTMLInputElement>("input")?.focus();
  }, []);

  return (
    <div className="ws-pop" ref={box} role="dialog" aria-label="Workspace settings" style={{ left, top, width: WIDTH, maxHeight: `calc(100vh - ${top + 12}px)` }}>
      <label className="field ws-pop-name">
        <span>Name</span>
        <input
          value={name}
          maxLength={80}
          spellCheck={false}
          autoCorrect="off"
          onChange={(e) => setName(e.target.value)}
          onBlur={commit}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.nativeEvent.isComposing) {
              commit();
              (e.target as HTMLInputElement).blur();
            }
          }}
        />
      </label>

      <div className="ws-pop-label">Color</div>
      <div className="ws-colors" role="radiogroup" aria-label="Color">
        <button
          type="button"
          role="radio"
          aria-checked={!p.color}
          className={`ws-swatch none ${!p.color ? "on" : ""}`}
          title="No color"
          aria-label="No color"
          onClick={() => p.onColor(null)}
        />
        {WS_COLORS.map((c) => (
          <button
            key={c.id}
            type="button"
            role="radio"
            aria-checked={p.color === c.id}
            className={`ws-swatch ${p.color === c.id ? "on" : ""}`}
            style={{ background: c.value }}
            title={c.label}
            aria-label={c.label}
            onClick={() => p.onColor(c.id)}
          />
        ))}
      </div>

      {p.terminals.length > 0 && (
        <>
          <div className="ws-pop-label">Terminals</div>
          <div className="ws-start">
            {p.terminals.map((t) => (
              <TerminalStartup key={t.id} t={t} onChange={(text) => p.onStartup(t.id, text)} />
            ))}
          </div>
        </>
      )}

      <div className="ws-pop-label">Starting layout</div>
      {p.start ? (
        <div className="ws-start">
          <div className="ws-start-sum" title={p.start.summary}>
            <Icon name="columns" size={12} />
            <span>{p.start.summary}</span>
          </div>
          <label className="check ws-start-always">
            <input type="checkbox" checked={p.start.always} onChange={(e) => p.onAlwaysStart(e.target.checked)} />
            <span>Always open this way</span>
          </label>
          <div className="ws-start-actions">
            <button type="button" className="btn btn-sm" onClick={p.onBackToStart} disabled={p.start.matches} title={p.start.matches ? "This workspace is at its starting layout" : "Close what this workspace shows and open its starting layout again"}>
              <Icon name="refresh" size={12} />
              Go back to it
            </button>
            <button type="button" className="btn btn-sm" onClick={p.onKeepStart} disabled={p.start.matches} title={p.start.matches ? "The starting layout is what this workspace shows" : "The layout on screen becomes the starting layout"}>
              Update
            </button>
            <button type="button" className="icon-btn ws-start-del" onClick={p.onForgetStart} title="Forget the starting layout" aria-label="Forget the starting layout">
              <Icon name="trash" size={13} />
            </button>
          </div>
        </div>
      ) : (
        <div className="ws-start">
          <p className="ws-start-hint">This workspace opens where you left it. Keep the layout on screen to come back to it later, or to open this way every time.</p>
          <button type="button" className="btn btn-sm" onClick={p.onKeepStart}>
            <Icon name="plus" size={12} />
            Keep this layout
          </button>
        </div>
      )}

      <div className="ws-pop-foot">
        <button type="button" className="btn btn-sm" onClick={p.onDuplicate}>
          <Icon name="copy" size={12} />
          Duplicate
        </button>
        <button
          type="button"
          className="btn btn-sm btn-danger-ghost"
          onClick={p.onClose}
          disabled={!p.canClose}
          title={p.canClose ? undefined : "There is always at least one workspace"}
        >
          Close workspace
        </button>
      </div>
    </div>
  );
}

/** What one terminal types each time it starts: typed freely, kept as it is left (blank lines and all, until then). */
function TerminalStartup({ t, onChange }: { t: TerminalView; onChange: (text: string) => void }) {
  const [text, setText] = useState(t.startup);
  return (
    <label className="ws-start-term">
      <span>
        <Icon name="terminal" size={11} />
        <b>{t.label}</b>
        <small>runs on start</small>
      </span>
      <textarea
        value={text}
        rows={Math.min(4, Math.max(2, text.split("\n").length))}
        placeholder={"One command per line, e.g.\nnpm run dev"}
        spellCheck={false}
        autoCorrect="off"
        autoCapitalize="off"
        onChange={(e) => {
          setText(e.target.value);
          onChange(e.target.value);
        }}
      />
    </label>
  );
}
