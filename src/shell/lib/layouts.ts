/**
 * Layouts kept to be opened again: a closed workspace (it waits in the sidebar as it was left) and
 * a workspace's starting layout ("Acme dev": This Mac's site folder on the left, the live server
 * on the right, a terminal below running `npm run dev`). Both keep the tree of splits, each pane's
 * place and view, and each terminal's folder with the commands it types once its shell is up; no
 * sessions, scroll or selection.
 *
 * Everything here is pure (the tests run it under node).
 */
import type { Loc, PaneId } from "../../browser/types";
import type { PaneNode } from "./paneLayout";
import type { Layout, PaneSnap, StartMode, Workspace } from "./workspaces";

const ids = (n: PaneNode): PaneId[] => (n.t === "pane" ? [n.id] : n.kids.flatMap(ids));
const clone = <T>(v: T): T => JSON.parse(JSON.stringify(v)) as T;

/**
 * Layout `l` as it is kept: its splits, its panes' places and views, its terminals' folders and
 * startup commands, and the connections' names (said if one is gone later).
 */
export function captureLayout(l: Layout, connName: (profileId: string) => string | undefined): Layout {
  const panes: Layout["panes"] = {};
  for (const id of ids(l.tree)) {
    const p = l.panes[id];
    if (!p) continue;
    const t = p.term;
    const profileId = t?.profileId ?? p.loc?.profileId;
    const conn = profileId ? connName(profileId) : undefined;
    const startup = startupLines(t?.startup);
    const term = t
      ? { profileId: t.profileId, bucket: t.bucket, prefix: t.prefix, ...(t.from ? { from: t.from } : {}), ...(t.follow ? { follow: true } : {}), ...(startup.length ? { startup } : {}) }
      : null;
    panes[id] = {
      loc: t || !p.loc ? null : { profileId: p.loc.profileId, bucket: p.loc.bucket, prefix: p.loc.prefix },
      view: clone(p.view),
      ...(term ? { term } : {}),
      ...(conn ? { conn } : {}),
    };
  }
  return { tree: clone(l.tree), links: clone(l.links), recent: [...l.recent], panes };
}

/** The lines a terminal types: trimmed, blank ones left out. */
export const startupLines = (lines: string[] | undefined) => (lines ?? []).map((l) => l.trim()).filter(Boolean);

export type OpenedLayout = {
  layout: Layout;
  /** panes whose connection isn't on this device: its name, for the note the empty pane shows */
  missing: Partial<Record<PaneId, string>>;
  /** each terminal's new session, with the lines it types once its shell is up */
  startups: [string, string[]][];
};

/**
 * A kept layout as one to show: each terminal a fresh session (`sid` makes one) with its startup
 * lines, and each pane whose connection `known` doesn't know empty (null: not known yet, as on
 * launch before the connections are read; the shell checks once they are).
 */
export function openLayout(r: Layout, sid: () => string, known: ((profileId: string) => boolean) | null): OpenedLayout {
  const missing: OpenedLayout["missing"] = {};
  const startups: OpenedLayout["startups"] = [];
  const panes: Layout["panes"] = {};
  for (const id of ids(r.tree)) {
    const p = r.panes[id];
    if (!p) continue;
    const profileId = p.term?.profileId ?? p.loc?.profileId;
    if (profileId && known && !known(profileId)) {
      missing[id] = p.conn || "A connection";
      panes[id] = { loc: null, view: clone(p.view) };
      continue;
    }
    const snap: PaneSnap = { loc: p.loc ? { ...p.loc } : null, view: clone(p.view) };
    if (p.term) {
      const s = sid();
      snap.term = { ...clone(p.term), sid: s };
      const lines = startupLines(p.term.startup);
      if (lines.length) startups.push([s, lines]);
    }
    panes[id] = snap;
  }
  return { layout: { tree: clone(r.tree), links: clone(r.links), recent: [...r.recent], panes }, missing, startups };
}

/**
 * The terminals of a layout that comes back with Kybl (their shells ended with it): each with a
 * session, and the lines it types once its shell is up.
 */
export function wakeLayout<L extends Layout>(l: L, sid: () => string): { layout: L; startups: [string, string[]][] } {
  const startups: [string, string[]][] = [];
  const panes: Layout["panes"] = {};
  for (const [id, p] of Object.entries(l.panes) as [PaneId, PaneSnap | undefined][]) {
    if (!p?.term) {
      if (p) panes[id] = p;
      continue;
    }
    const s = p.term.sid ?? sid();
    panes[id] = { ...p, term: { ...p.term, sid: s } };
    const lines = startupLines(p.term.startup);
    if (lines.length) startups.push([s, lines]);
  }
  return { layout: { ...l, panes }, startups };
}

/** The panes of a layout that are terminals, in the order they sit. */
export const terminalPanes = (l: Layout): PaneId[] => ids(l.tree).filter((id) => !!l.panes[id]?.term);

/** A layout with nothing in it (one pane, no folder, no terminal): closing its workspace keeps nothing. */
export function isBlank(l: Layout): boolean {
  const all = ids(l.tree);
  return all.length === 1 && !l.panes[all[0]]?.loc && !l.panes[all[0]]?.term;
}

/**
 * Where files dropped on a workspace's tab land: its most recently active file pane with a folder
 * open (a terminal pane has no folder of its own), else null.
 */
export function dropPlace(l: Layout): Loc | null {
  const ls = ids(l.tree);
  const order = [...l.recent.filter((id) => ls.includes(id)), ...ls];
  for (const id of order) {
    const p = l.panes[id];
    if (p && !p.term && p.loc) return p.loc;
  }
  return null;
}

/** What a kept layout compares on: splits, links, and each pane's place, view and terminal (folder and startup commands). */
function shape(l: Layout) {
  return JSON.stringify([
    l.tree,
    l.links,
    ids(l.tree).map((id) => {
      const p = l.panes[id];
      const t = p?.term;
      const loc = p?.loc;
      return [loc ? [loc.profileId, loc.bucket, loc.prefix] : null, p?.view ?? null, t ? [t.profileId, t.bucket, t.prefix, !!t.follow, startupLines(t.startup)] : null];
    }),
  ]);
}

/** Whether layout `l` is what kept layout `r` opens (nothing for "Update" to take in). */
export const matchesLayout = (l: Layout, r: Layout) => shape(l) === shape(r);

/** `base`, or "base 2", "base 3"… when a name in `taken` has it already. */
export function freeName(taken: string[], base: string): string {
  const t = new Set(taken.map((n) => n.toLowerCase()));
  if (!t.has(base.toLowerCase())) return base;
  for (let n = 2; ; n++) if (!t.has(`${base} ${n}`.toLowerCase())) return `${base} ${n}`;
}

/** Just the layout of `l` (a whole workspace carries its name, color and start mode too): what an Undo puts back. */
export function layoutOnly(l: Layout): Layout {
  return { tree: l.tree, links: l.links, recent: l.recent, panes: l.panes };
}

/** "3 panes · acme, Acme live, terminal": what a kept layout opens, with `where` naming a place. */
export function summary(l: Layout, where: (at: Loc, conn?: string) => string): string {
  const all = ids(l.tree);
  const terms = terminalPanes(l);
  const files = all.filter((id) => !terms.includes(id)).map((id) => (l.panes[id]?.loc ? where(l.panes[id]!.loc!, l.panes[id]!.conn) : "empty"));
  return `${all.length === 1 ? "1 pane" : `${all.length} panes`} · ${[...files, ...(terms.length ? [terms.length === 1 ? "terminal" : `${terms.length} terminals`] : [])].join(", ")}`;
}

// ---------------------------------------------------------------- recipes, from before workspaces were kept

/** A workspace recipe as versions before kept workspaces saved it. */
export type OldRecipe = { id: string; name: string; color: string | null; layout: Layout };

/**
 * Recipes become part of the workspaces (once): a workspace's recipe is its starting layout, and
 * its terminals take the startup commands the recipe had for them; a recipe no open workspace has
 * waits as a closed workspace. `recipeOf`: each workspace's recipe id as it was saved.
 */
export function adoptRecipes(list: Workspace[], recipeOf: (wsId: string) => string | null, recipes: OldRecipe[], newId: () => string): { list: Workspace[]; closed: Workspace[] } {
  const used = new Set<string>();
  const next = list.map((w) => {
    const r = recipes.find((x) => x.id === recipeOf(w.id));
    if (!r) return { ...w, start: "restore" as StartMode };
    used.add(r.id);
    const panes: Layout["panes"] = {};
    for (const [id, p] of Object.entries(w.panes) as [PaneId, PaneSnap | undefined][]) {
      const t = p?.term;
      if (!p || !t || t.startup) {
        if (p) panes[id] = p;
        continue;
      }
      // the same terminal by its key, else (recipes from before keys) by its slot and connection
      const k = t.key ?? t.sid;
      const same = Object.values(r.layout.panes).find((q) => k && q?.term?.key === k) ?? (!t.key && !r.layout.panes[id]?.term?.key && r.layout.panes[id]?.term?.profileId === t.profileId ? r.layout.panes[id] : undefined);
      panes[id] = same?.term?.startup ? { ...p, term: { ...t, startup: [...same.term.startup] } } : p;
    }
    return { ...w, panes, home: r.layout };
  });
  const closed = recipes.filter((r) => !used.has(r.id)).map((r): Workspace => ({ ...r.layout, id: newId(), name: r.name, color: r.color, start: "restore", home: null, project: null }));
  return { list: next, closed };
}
