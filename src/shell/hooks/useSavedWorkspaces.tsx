/**
 * The shell's side of kept workspaces (layouts.ts): the closed ones that wait in the sidebar
 * (opening one, a copy of one, renaming and deleting it), a workspace's starting layout (keeping
 * it, going back to it, opening from it every time), its terminals' startup commands, and the
 * note an empty pane shows when its connection isn't on this device. The shell hands in what it
 * owns through `host` on each render.
 */
import { useEffect, useRef, useState, type Dispatch, type SetStateAction } from "react";
import { baseName } from "../../core/format";
import { LOCAL_PROFILE, type Loc, type PaneId } from "../../browser/types";
import type { Profile } from "../../core/types";
import type { Dialogs } from "./useDialogs";
import type { MenuItem } from "../../ui/components/Dialogs";
import { registerCommands } from "../../palette/lib/commands";
import { newSid, setStartup, terminalBusy } from "../../terminal/api";
import { captureLayout, layoutOnly, matchesLayout, openLayout, summary, terminalPanes, wakeLayout, type OpenedLayout } from "../lib/layouts";
import { copyName, newId, type Layout, type Workspace, type WorkspaceStore } from "../lib/workspaces";
import type { StartView, TerminalView } from "../components/WorkspaceSettings";

export type SavedHost = {
  ws: WorkspaceStore;
  setWs: Dispatch<SetStateAction<WorkspaceStore>>;
  /** a workspace's layout: the one on screen as it is now */
  layoutOf: (id: string) => Layout;
  profiles: Profile[];
  rootLabel: (profileId: string, bucket: string) => string;
  /** shows `l` as workspace `id` in place of what it showed (`empty`: panes that stay empty) */
  show: (id: string, l: Layout, empty: Set<PaneId>) => void;
  /** adds workspace `w` after the others and shows it */
  add: (w: Workspace, empty: Set<PaneId>) => void;
  patch: (id: string, patch: Partial<Pick<Workspace, "start" | "home">>) => void;
  /** the lines terminal `pane` of open workspace `id` types each time its shell starts */
  setStartup: (id: string, pane: PaneId, lines: string[]) => void;
  newEmpty: () => void;
  /** a copy of the workspace on screen, its layout and places */
  duplicate: () => void;
  confirm: Dialogs["confirm"];
  prompt: Dialogs["prompt"];
  menu: Dialogs["menu"];
  toast: Dialogs["toast"];
};

type Notes = Partial<Record<PaneId, string>>;

/** The startup lines of terminals just opened go to their sessions, typed once each shell is up. */
const arm = (startups: [string, string[]][]) => startups.forEach(([sid, lines]) => setStartup(sid, lines));

/** What a workspace opens from: its starting layout when it is set to, else as it was left. */
const opensFrom = (w: Workspace): Layout => (w.start === "saved" && w.home ? w.home : w);

export function useSavedWorkspaces() {
  /** panes on screen left empty because their connection is gone: its name */
  const [notes, setNotes] = useState<Notes>({});
  const host = useRef<SavedHost | null>(null);
  const known = () => {
    const ids = new Set([LOCAL_PROFILE, ...(host.current?.profiles ?? []).map((p) => p.id)]);
    return (id: string) => ids.has(id);
  };
  const emptyOf = (o: OpenedLayout) => new Set(Object.keys(o.missing) as PaneId[]);
  const connName = (id: string) => host.current?.profiles.find((p) => p.id === id)?.name;

  /**
   * On launch (before the connections are read): each workspace set to open from its starting
   * layout does, and every terminal types its startup commands once its shell is up.
   */
  const atLaunch = (s: WorkspaceStore): WorkspaceStore => ({
    ...s,
    list: s.list.map((w) => {
      if (w.start === "saved" && w.home) {
        const o = openLayout(w.home, newSid, null);
        arm(o.startups);
        return { ...w, ...o.layout };
      }
      const woke = wakeLayout(w, newSid);
      arm(woke.startups);
      return woke.layout;
    }),
  });
  /** Once the connections are read at launch: the panes of workspace `w` (opened from its starting layout) whose connection is gone. */
  const missingAtLaunch = (w: Workspace, isKnown: (id: string) => boolean): Notes => {
    if (w.start !== "saved" || !w.home) return {};
    const o = openLayout(w.home, () => "", isKnown);
    setNotes(o.missing);
    return o.missing;
  };

  // ---------------------------------------------------------------- the starting layout

  /** The layout on screen becomes workspace `wsId`'s starting layout. */
  const keepHome = (wsId: string) => {
    const h = host.current;
    const w = h?.ws.list.find((x) => x.id === wsId);
    if (!h || !w) return;
    h.patch(wsId, { home: captureLayout(h.layoutOf(wsId), connName) });
    h.toast("success", w.home ? `Updated the starting layout of “${w.name}”` : `Kept this as the starting layout of “${w.name}”`);
  };

  /** "Back to starting layout": what workspace `wsId` shows closes and its starting layout opens anew (asking first when terminals would end). */
  const reset = async (wsId: string) => {
    const h = host.current;
    const w = h?.ws.list.find((x) => x.id === wsId);
    const home = w?.home;
    if (!h || !w || !home) return;
    // (layout only: an Undo must not take back a rename or recolor made meanwhile)
    const now = layoutOnly(h.layoutOf(wsId));
    const terms = terminalPanes(now);
    if (terms.length) {
      const busy = (await Promise.all(terms.map((id) => (now.panes[id]?.term?.sid ? terminalBusy(now.panes[id]!.term!.sid!) : null)))).filter((b) => b).length;
      const n = terms.length;
      const ok = await h.confirm({
        title: `Take “${w.name}” back to its starting layout?`,
        label: "Go back",
        message: (
          <p>
            {n === 1 ? "Its terminal closes" : `Its ${n} terminals close`}
            {busy ? (busy === 1 && n === 1 ? ", and what runs in it stops" : `, and what runs in ${busy === 1 ? "one of them" : busy === n ? "them" : `${busy} of them`} stops`) : ""}.{" "}
            {wsId === h.ws.active ? "The starting layout’s panes and terminals open again" : "It opens with the starting layout’s panes and terminals"}, and their startup commands run.
          </p>
        ),
      });
      if (!ok) return;
    }
    const o = openLayout(home, newSid, known());
    arm(o.startups);
    host.current!.show(wsId, o.layout, emptyOf(o));
    setNotes(o.missing);
    // without terminals nothing was asked: Undo brings the layout back as it was (ended shells can't come back)
    const undo = terms.length
      ? undefined
      : {
          label: "Undo",
          run: () => {
            if (host.current?.ws.list.some((x) => x.id === wsId)) host.current.show(wsId, now, new Set());
          },
        };
    h.toast("info", `“${w.name}” is back at its starting layout`, undo);
  };

  /** Workspace `wsId` has no starting layout any more (it stays as it is); Undo brings it back. */
  const forgetHome = (wsId: string) => {
    const h = host.current;
    const w = h?.ws.list.find((x) => x.id === wsId);
    if (!h || !w?.home) return;
    const was = { home: w.home, start: w.start };
    h.patch(wsId, { home: null, start: "restore" });
    h.toast("info", `“${w.name}” has no starting layout now`, { label: "Undo", run: () => host.current?.patch(wsId, was) });
  };

  const setLines = (wsId: string, pane: PaneId, text: string) => host.current?.setStartup(wsId, pane, text ? text.split("\n") : []);

  /** How a place reads in a few words: its folder, else its root or connection (one that is gone: by the name it had). */
  const where = (at: Loc, conn?: string) => {
    const h = host.current!;
    const sub = at.prefix.replace(/\/+$/, "");
    if (sub) return baseName(sub);
    if (at.profileId !== LOCAL_PROFILE && !h.profiles.some((p) => p.id === at.profileId)) return conn || "gone";
    return h.rootLabel(at.profileId, at.bucket) || h.profiles.find((p) => p.id === at.profileId)?.name || conn || at.bucket || "/";
  };

  /** What workspace `wsId`'s settings show of its terminals and its starting layout. */
  const view = (wsId: string): { terminals: TerminalView[]; start: StartView | null } => {
    const h = host.current;
    const w = h?.ws.list.find((x) => x.id === wsId);
    if (!h || !w) return { terminals: [], start: null };
    const now = h.layoutOf(wsId);
    const terminals = terminalPanes(now).map((id) => ({ id, label: `Terminal · ${where(now.panes[id]!.term!)}`, startup: (now.panes[id]!.term!.startup ?? []).join("\n") }));
    return { terminals, start: w.home ? { summary: summary(w.home, where), always: w.start === "saved", matches: matchesLayout(now, w.home) } : null };
  };

  // ---------------------------------------------------------------- closed workspaces

  /** Opens closed workspace `id` in a tab again: as it was left, or from its starting layout when set to; its terminals start anew. */
  const openClosed = (id: string) => {
    const h = host.current;
    const w = h?.ws.closed.find((x) => x.id === id);
    if (!h || !w) return;
    const o = openLayout(opensFrom(w), newSid, known());
    arm(o.startups);
    h.setWs((cur) => ({ ...cur, closed: cur.closed.filter((x) => x.id !== id) }));
    h.add({ ...w, ...o.layout }, emptyOf(o));
    setNotes(o.missing);
  };

  /** A new workspace like closed workspace `id`, which stays where it is (a layout used as a template). */
  const openCopy = (id: string) => {
    const h = host.current;
    const w = h?.ws.closed.find((x) => x.id === id);
    if (!h || !w) return;
    const o = openLayout(opensFrom(w), newSid, known());
    arm(o.startups);
    h.add({ ...w, ...o.layout, id: newId(), name: copyName([...h.ws.list, ...h.ws.closed], w.name) }, emptyOf(o));
    setNotes(o.missing);
  };

  const renameClosed = (id: string) => {
    const h = host.current;
    const w = h?.ws.closed.find((x) => x.id === id);
    if (!h || !w) return;
    h.prompt({
      title: "Rename workspace",
      label: "Name",
      initial: w.name,
      confirmLabel: "Rename",
      selectAll: true,
      run: (raw) => {
        const name = raw.trim().slice(0, 80);
        if (name) host.current?.setWs((cur) => ({ ...cur, closed: cur.closed.map((x) => (x.id === id ? { ...x, name } : x)) }));
      },
    });
  };

  /** Deletes closed workspace `id` for good (no files are touched); Undo brings it back. */
  const deleteClosed = (id: string) => {
    const h = host.current;
    const i = h?.ws.closed.findIndex((x) => x.id === id) ?? -1;
    const w = h?.ws.closed[i];
    if (!h || !w) return;
    h.setWs((cur) => ({ ...cur, closed: cur.closed.filter((x) => x.id !== id) }));
    h.toast("info", `Deleted the workspace “${w.name}”`, {
      label: "Undo",
      run: () =>
        host.current?.setWs((cur) => {
          if ([...cur.list, ...cur.closed].some((x) => x.id === id)) return cur;
          const closed = [...cur.closed];
          closed.splice(Math.min(i, closed.length), 0, w);
          return { ...cur, closed };
        }),
    });
  };

  const closedMenu = (id: string, x: number, y: number, extra: MenuItem[] = []) =>
    host.current?.menu(x, y, [
      { type: "item", label: "Open", icon: "columns", onClick: () => openClosed(id) },
      { type: "item", label: "Open a copy", icon: "copy", onClick: () => openCopy(id) },
      ...extra,
      { type: "sep" },
      { type: "item", label: "Rename…", icon: "edit", onClick: () => window.setTimeout(() => renameClosed(id), 40) },
      { type: "item", label: "Delete workspace", icon: "trash", danger: true, onClick: () => deleteClosed(id) },
    ]);

  /** "+": an empty workspace, a copy of this one, and the closed workspaces to open again. */
  const newMenu = (anchor?: DOMRect) => {
    const h = host.current;
    if (!h) return;
    if (!anchor) return h.newEmpty();
    h.menu(anchor.left, anchor.bottom + 4, [
      { type: "item", label: "Empty workspace", icon: "plus", hint: "⌘T", onClick: h.newEmpty },
      { type: "item", label: "Copy of this workspace", icon: "copy", onClick: h.duplicate },
      ...(h.ws.closed.length
        ? [
            { type: "sep" as const },
            { type: "label" as const, label: "Open again" },
            ...h.ws.closed.map((w) => ({ type: "item" as const, label: w.name, icon: "columns" as const, onClick: () => openClosed(w.id) })),
          ]
        : []),
    ]);
  };

  // ⌘K: each closed workspace, and the starting layout of the one on screen
  const latest = useRef({ openClosed, reset, keepHome });
  latest.current = { openClosed, reset, keepHome };
  useEffect(
    () =>
      registerCommands("saved-workspaces", () => {
        const { openClosed: open, reset: back, keepHome: keep } = latest.current;
        const h = host.current;
        const now = h?.ws.list.find((w) => w.id === h.ws.active);
        return [
          ...(h?.ws.closed ?? []).map((w) => ({
            id: `workspace:open:${w.id}`,
            title: `Open Workspace “${w.name}”`,
            group: "Workspaces",
            icon: "columns" as const,
            keywords: "closed saved reopen layout recipe template",
            run: () => open(w.id),
          })),
          {
            id: "workspace:home:reset",
            title: "Back to Starting Layout",
            group: "Workspaces",
            icon: "refresh" as const,
            keywords: "reset restore layout recipe",
            disabled: now?.home ? null : "This workspace has no starting layout. Keep one in its settings first",
            run: () => void (now && back(now.id)),
          },
          {
            id: "workspace:home:keep",
            title: now?.home ? "Update Starting Layout from This Layout" : "Keep This Layout as Starting Layout",
            group: "Workspaces",
            icon: "columns" as const,
            keywords: "save layout recipe template startup",
            disabled: now?.home && h && matchesLayout(h.layoutOf(now.id), now.home) ? "The starting layout already matches this layout" : null,
            run: () => void (now && keep(now.id)),
          },
        ];
      }),
    [],
  );

  return {
    host,
    notes,
    clearNotes: () => setNotes((cur) => (Object.keys(cur).length ? {} : cur)),
    clearNote: (id: PaneId) => setNotes((cur) => (cur[id] ? { ...cur, [id]: undefined } : cur)),
    atLaunch,
    missingAtLaunch,
    keepHome,
    reset,
    forgetHome,
    setLines,
    view,
    openClosed,
    openCopy,
    renameClosed,
    deleteClosed,
    closedMenu,
    newMenu,
    connName,
  };
}
