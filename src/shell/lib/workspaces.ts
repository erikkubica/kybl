/**
 * Workspaces: named pane layouts the window switches between, like a browser's windows as tabs
 * ("Client work", "Backups", "Photos"). Each keeps its tree of splits, every pane's place and view
 * choices, its synchronized browsing links and which pane was active.
 *
 * A workspace is kept until it is deleted: its tab is only the open one. Closing the tab moves it
 * to `closed` (the sidebar lists those), where it waits as it was left, its terminals' startup
 * commands included; opening it again starts its terminals anew. A workspace may also keep a
 * starting layout (`home`) to go back to, or to open from every time.
 *
 * The window has a fixed set of pane slots (usePane hooks can't come and go), so a workspace isn't
 * a set of live panes: it is a snapshot. The one on screen lives in the slots; switching takes a
 * snapshot of it and points the slots at the other one's places (listings are cached, so that is
 * quick). Transfers and jobs belong to the app, not to a workspace.
 *
 * Kept per device in localStorage, like the layout before it. A first launch with workspaces
 * makes "Default workspace" out of the layout, links and panes of last time, so nothing is lost.
 * Everything here is pure apart from load / save.
 */
import { LS, PANE_IDS, paneKeys, type Loc, type PaneId, type PaneView } from "../../browser/types";
import { leaf, leaves, parseLinks, parseTree, type PaneNode, type SyncLink } from "./paneLayout";
import { parseStartup, parseTermPlace, type TermPlace } from "../../terminal/api";
import { adoptRecipes, type OldRecipe } from "./layouts";

export const WS_KEY = "s3b.workspaces";
const KEY = WS_KEY;

/** One pane of a workspace: where it is and how it shows it. */
export type PaneSnap = {
  /** the place, or null for a pane with no folder open */
  loc: Loc | null;
  view: PaneView;
  /** how far down its list was (not kept between launches) */
  scroll?: number;
  /** what was selected, and the filter typed (not kept between launches either) */
  selected?: string[];
  query?: string;
  /** a terminal pane (src/terminal) in this folder; `loc` is null then */
  term?: TermPlace;
  /** a file pane opened over a terminal (this session only): Back past its first place brings the terminal back */
  behind?: TermPlace;
  /** in a closed workspace or a starting layout: the connection's name when it was kept (said when it is gone) */
  conn?: string;
};

/** What a workspace shows: the part a switch takes in and gives back. */
export type Layout = {
  tree: PaneNode;
  links: SyncLink[];
  /** its panes by when they were last active, the active one first */
  recent: PaneId[];
  panes: Partial<Record<PaneId, PaneSnap>>;
};

export type StartMode = "restore" | "saved";

export type Workspace = Layout & {
  id: string;
  name: string;
  /** a dot on its tab (WS_COLORS), or none */
  color: string | null;
  /** when it opens (Kybl starting, or from the sidebar): where it was left, or ("saved") anew from its starting layout */
  start: StartMode;
  /** its starting layout (layouts.ts): what "Back to starting layout" brings back */
  home: Layout | null;
  /** the project it belongs to (projects.ts), or none */
  project: string | null;
};

/** `list`: the open ones, as tabs; `closed`: the ones waiting in the sidebar. */
export type WorkspaceStore = { list: Workspace[]; active: string; closed: Workspace[] };

/** The colours a workspace can wear: as strong in the dark as in the light. */
export const WS_COLORS: { id: string; label: string; value: string }[] = [
  { id: "red", label: "Red", value: "#e5484d" },
  { id: "orange", label: "Orange", value: "#f07c2a" },
  { id: "yellow", label: "Yellow", value: "#e6b012" },
  { id: "green", label: "Green", value: "#30a46c" },
  { id: "teal", label: "Teal", value: "#12a594" },
  { id: "blue", label: "Blue", value: "#3e7bfa" },
  { id: "purple", label: "Purple", value: "#8e4ec6" },
  { id: "pink", label: "Pink", value: "#d6409f" },
  { id: "gray", label: "Gray", value: "#8b8d98" },
];
export const colorValue = (id: string | null) => WS_COLORS.find((c) => c.id === id)?.value ?? null;

export const DEFAULT_NAME = "Default workspace";

export const newId = () => `w${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

/** "Workspace 2", "Workspace 3"…: the lowest number not taken. */
export function nextName(list: Workspace[]): string {
  const taken = new Set(list.map((w) => w.name.toLowerCase()));
  for (let n = 2; ; n++) if (!taken.has(`workspace ${n}`)) return `Workspace ${n}`;
}

/** "Photos copy", "Photos copy 2"… */
export function copyName(list: Workspace[], name: string): string {
  const taken = new Set(list.map((w) => w.name.toLowerCase()));
  const base = `${name} copy`;
  if (!taken.has(base.toLowerCase())) return base;
  for (let n = 2; ; n++) if (!taken.has(`${base} ${n}`.toLowerCase())) return `${base} ${n}`;
}

/** A workspace of one pane at `snap` (a new workspace opens where the active pane is). */
export function oneLayout(snap: PaneSnap | null): Layout {
  return { tree: leaf("left"), links: [], recent: ["left"], panes: snap ? { left: { ...snap, scroll: undefined, selected: undefined, query: undefined } } : {} };
}

/** A deep copy (duplicating, saving the start): nothing shared with the one on screen. */
export function copyLayout(l: Layout): Layout {
  const c = JSON.parse(JSON.stringify({ ...l, panes: stripScroll(l.panes) })) as Layout;
  // a copy's terminals start shells of their own
  for (const p of Object.values(c.panes)) if (p?.term) delete p.term.sid;
  return c;
}

function stripScroll(panes: Layout["panes"]): Layout["panes"] {
  const out: Layout["panes"] = {};
  for (const id of PANE_IDS) {
    const p = panes[id];
    if (p) out[id] = { loc: p.loc, view: p.view, ...(p.term ? { term: p.term } : {}), ...(p.conn ? { conn: p.conn } : {}) };
  }
  return out;
}

/** Moves the workspace at `from` to index `to`. */
export function reorder<T>(list: T[], from: number, to: number): T[] {
  if (from === to || from < 0 || from >= list.length) return list;
  const next = [...list];
  const [x] = next.splice(from, 1);
  next.splice(Math.max(0, Math.min(next.length, to)), 0, x);
  return next;
}

/** How many panes a layout has (closing one of several asks first). */
export const paneCount = (l: Layout) => leaves(l.tree).length;

// ---------------------------------------------------------------- storage

const isLoc = (v: unknown): v is Loc => {
  const x = v as Loc | null;
  return !!x && typeof x === "object" && typeof x.profileId === "string" && typeof x.bucket === "string" && typeof x.prefix === "string";
};

function parseView(v: unknown): PaneView {
  const x = (v && typeof v === "object" ? v : {}) as Record<string, unknown>;
  const sort = x.sort as PaneView["sort"];
  return {
    view: x.view === "grid" ? "grid" : "list",
    sort: sort && typeof sort === "object" && typeof sort.by === "string" ? { by: sort.by, desc: !!sort.desc } : null,
    hidden: typeof x.hidden === "boolean" ? x.hidden : null,
    compact: typeof x.compact === "boolean" ? x.compact : null,
    tile: typeof x.tile === "number" && x.tile > 0 ? x.tile : null,
    group: typeof x.group === "string" ? (x.group as PaneView["group"]) : null,
    info: x.info === true ? true : null,
    infoW: typeof x.infoW === "number" && x.infoW > 0 ? x.infoW : null,
  };
}

export function parseLayout(v: unknown): Layout | null {
  if (!v || typeof v !== "object") return null;
  const x = v as Record<string, unknown>;
  const tree = parseTree(x.tree);
  if (!tree) return null;
  const ids = leaves(tree);
  const panes: Layout["panes"] = {};
  const rawPanes = (x.panes && typeof x.panes === "object" ? x.panes : {}) as Record<string, unknown>;
  for (const id of ids) {
    const p = rawPanes[id] as Record<string, unknown> | undefined;
    if (p && typeof p === "object") {
      const term = parseTermPlace(p.term);
      // (recipes kept a terminal's startup commands beside it: they are the terminal's own now)
      const old = term && !term.startup ? parseStartup(p.startup) : undefined;
      if (term && old) term.startup = old;
      panes[id] = {
        loc: isLoc(p.loc) && !term ? p.loc : null,
        view: parseView(p.view),
        ...(term ? { term } : {}),
        ...(typeof p.conn === "string" && p.conn ? { conn: p.conn.slice(0, 120) } : {}),
      };
    }
  }
  const recent = Array.isArray(x.recent) ? (x.recent as PaneId[]).filter((id) => ids.includes(id)) : [];
  return {
    tree,
    links: parseLinks(x.links),
    recent: [...recent, ...ids.filter((id) => !recent.includes(id))],
    // (a "details" field saved by older versions, for the details panel since folded into
    // Quick Look's Get Info, is left behind here)
    panes,
  };
}

function parseWorkspace(v: unknown): Workspace | null {
  const l = parseLayout(v);
  if (!l) return null;
  const x = v as Record<string, unknown>;
  const name = typeof x.name === "string" && x.name.trim() ? x.name.trim().slice(0, 80) : DEFAULT_NAME;
  const id = typeof x.id === "string" && x.id ? x.id : newId();
  return {
    ...l,
    id,
    name,
    color: typeof x.color === "string" && WS_COLORS.some((c) => c.id === x.color) ? x.color : null,
    start: x.start === "saved" ? "saved" : "restore",
    home: parseLayout(x.home),
    project: typeof x.project === "string" && x.project ? x.project : null,
  };
}

// ---------------------------------------------------------------- recipes, from before workspaces were kept

const RECIPES_KEY = "s3b.workspaceRecipes";

function parseOldRecipe(v: unknown): OldRecipe | null {
  const x = v as Record<string, unknown> | null;
  if (!x || typeof x !== "object" || typeof x.id !== "string" || !x.id) return null;
  const layout = parseLayout(x.layout);
  if (!layout) return null;
  const name = typeof x.name === "string" && x.name.trim() ? x.name.trim().slice(0, 80) : "Workspace";
  return { id: x.id, name, color: typeof x.color === "string" && WS_COLORS.some((c) => c.id === x.color) ? x.color : null, layout };
}

/** The recipes of last time; before recipes, each workspace's "Always at these folders" (`saved`) as one. */
function loadOldRecipes(rawList: unknown[]): OldRecipe[] {
  try {
    const raw = LS.get(RECIPES_KEY);
    if (raw != null) {
      const v = JSON.parse(raw) as { list?: unknown };
      return (Array.isArray(v.list) ? v.list : []).map(parseOldRecipe).filter((r): r is OldRecipe => !!r);
    }
  } catch {
    return [];
  }
  return (rawList as Record<string, unknown>[]).flatMap((w) => {
    const layout = w && typeof w.id === "string" ? parseLayout(w.saved) : null;
    return layout ? [{ id: `r-${w.id}`, name: typeof w.name === "string" ? w.name : "Workspace", color: null, layout }] : [];
  });
}

/** What a slot shows now, by its own keys (paneKeys): an old layout's panes, on the first launch with workspaces. */
export function readSlot(id: PaneId): PaneSnap {
  const k = paneKeys(id);
  const json = (key: string): unknown => {
    const raw = LS.get(key);
    if (raw == null || raw === "") return null;
    try {
      return JSON.parse(raw);
    } catch {
      return null;
    }
  };
  const loc = json(k.last);
  return { loc: isLoc(loc) ? loc : null, view: parseView({ view: LS.get(k.view), sort: json(k.sort), hidden: json(k.hidden), compact: json(k.compact), tile: json(k.tile), group: json(k.group), info: json(k.info), infoW: json(k.infoW) }) };
}

/** Puts a workspace's pane into its slot's keys, so the slot opens there (a launch). */
export function writeSlot(id: PaneId, s: PaneSnap | undefined) {
  const k = paneKeys(id);
  const v = s?.view;
  LS.set(k.last, JSON.stringify(s?.loc ?? null));
  LS.set(k.view, v?.view ?? "list");
  LS.set(k.sort, v?.sort ? JSON.stringify(v.sort) : "");
  LS.set(k.hidden, v?.hidden != null ? JSON.stringify(v.hidden) : "");
  LS.set(k.compact, v?.compact != null ? JSON.stringify(v.compact) : "");
  LS.set(k.tile, v?.tile != null ? JSON.stringify(v.tile) : "");
  LS.set(k.group, v?.group ? JSON.stringify(v.group) : "");
  LS.set(k.info, v?.info ? "true" : "");
  LS.set(k.infoW, v?.infoW ? JSON.stringify(v.infoW) : "");
}

/**
 * The workspaces from last time; on the first launch with workspaces, "Default workspace" made of
 * the layout as it was (`old`), with each of its panes where its slot was.
 */
export function loadWorkspaces(old: () => Omit<Layout, "panes">): WorkspaceStore {
  try {
    const raw = LS.get(KEY);
    if (raw) {
      const v = JSON.parse(raw) as { list?: unknown; active?: unknown };
      dropOldCompact(v);
      const rawList = Array.isArray(v.list) ? v.list : [];
      let list = rawList.map(parseWorkspace).filter((w): w is Workspace => !!w);
      let closed = (Array.isArray((v as { closed?: unknown }).closed) ? ((v as { closed: unknown[] }).closed) : []).map(parseWorkspace).filter((w): w is Workspace => !!w);
      // saved before workspaces were kept: their recipes come along
      if (!Array.isArray((v as { closed?: unknown }).closed)) {
        const ids = new Map((rawList as Record<string, unknown>[]).map((w) => [w?.id, typeof w?.recipe === "string" && w.recipe ? w.recipe : parseLayout(w?.saved) ? `r-${String(w?.id)}` : null]));
        ({ list, closed } = adoptRecipes(list, (id) => (ids.get(id) as string | null | undefined) ?? null, loadOldRecipes(rawList), newId));
      }
      // the same id twice (a hand-edited file): the later one gets its own
      const seen = new Set<string>();
      for (const w of [...list, ...closed]) {
        if (seen.has(w.id)) w.id = newId();
        seen.add(w.id);
      }
      if (list.length) return { list, closed, active: list.some((w) => w.id === v.active) ? (v.active as string) : list[0].id };
    }
  } catch {
    /* unreadable: start over from the old layout below */
  }
  const l = old();
  const panes: Layout["panes"] = {};
  for (const id of leaves(l.tree)) panes[id] = readSlot(id);
  const w: Workspace = { ...l, panes, id: newId(), name: DEFAULT_NAME, color: null, start: "restore", home: null, project: null };
  return { list: [w], closed: [], active: w.id };
}

/**
 * One-time: Compact layout in Settings used to switch each pane on screen for itself, so panes
 * kept a choice of their own nobody made; they follow the default now (settings.ts `compact`).
 */
function dropOldCompact(v: { list?: unknown }) {
  if (LS.get(COMPACT_V2)) return;
  for (const w of Array.isArray(v.list) ? v.list : [])
    for (const snap of Object.values((w as { panes?: Record<string, { view?: { compact?: unknown } } | null> })?.panes ?? {})) if (snap?.view) delete snap.view.compact;
  // saved at once: the next read (React runs the first one twice in development) sees it done
  LS.set(KEY, JSON.stringify(v));
  for (const id of PANE_IDS) LS.set(paneKeys(id).compact, "");
  LS.set(COMPACT_V2, "1");
}
const COMPACT_V2 = "kybl.compactDefault";

export function saveWorkspaces(s: WorkspaceStore) {
  const keep = (w: Workspace) => ({ ...w, panes: stripScroll(w.panes) });
  LS.set(KEY, JSON.stringify({ active: s.active, list: s.list.map(keep), closed: s.closed.map(keep) }));
}
