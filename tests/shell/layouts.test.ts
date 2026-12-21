// Kept layouts (src/shell/lib/layouts.ts): closed workspaces and starting layouts, and recipes becoming them. Run: pnpm test
import { test } from "node:test";
import assert from "node:assert/strict";
import { adoptRecipes, captureLayout, dropPlace, freeName, isBlank, layoutOnly, matchesLayout, openLayout, startupLines, summary, terminalPanes, wakeLayout } from "../../src/shell/lib/layouts.ts";
import type { Layout, Workspace } from "../../src/shell/lib/workspaces.ts";

const view = { view: "list" as const, sort: null, hidden: null, compact: null, tile: null };
const site = { profileId: "local", bucket: "/home/me", prefix: "Sites/acme/" };
const live = { profileId: "ftp1", bucket: "/", prefix: "public_html/" };
// left: This Mac, right: FTP, below left: a terminal (running), below that another
const layout: Layout = {
  tree: {
    t: "split",
    dir: "row",
    sizes: [50, 50],
    kids: [
      { t: "split", dir: "col", sizes: [60, 20, 20], kids: [{ t: "pane", id: "left" }, { t: "pane", id: "c" }, { t: "pane", id: "d" }] },
      { t: "pane", id: "right" },
    ],
  },
  links: [],
  recent: ["left", "right", "c", "d"],
  panes: {
    left: { loc: site, view, scroll: 120 },
    right: { loc: live, view: { ...view, view: "grid" } },
    c: { loc: null, view, term: { ...site, sid: "t-old", from: "left", follow: true, startup: ["  npm run dev ", "", "echo ok"] } },
    d: { loc: null, view, term: { ...site, sid: "t-old2", from: "left" } },
  },
};
const names: Record<string, string> = { local: "This Mac", ftp1: "Acme live" };

test("a kept layout has places, views, terminal folders and startup commands, not sessions or scroll", () => {
  const r = captureLayout(layout, (id) => names[id]);
  assert.deepEqual(r.panes.left, { loc: site, view, conn: "This Mac" });
  assert.equal(r.panes.right?.view.view, "grid");
  assert.equal(r.panes.right?.conn, "Acme live");
  assert.deepEqual(r.panes.c?.term, { ...site, from: "left", follow: true, startup: ["npm run dev", "echo ok"] });
  assert.deepEqual(r.panes.d?.term, { ...site, from: "left" });
  assert.deepEqual(terminalPanes(r), ["c", "d"]);
  assert.ok(matchesLayout(layout, r));
  // nothing shared with the layout it came from
  r.panes.left!.loc!.prefix = "x/";
  assert.equal(layout.panes.left?.loc?.prefix, "Sites/acme/");
});

test("a changed place or startup command no longer matches", () => {
  const r = captureLayout(layout, (id) => names[id]);
  assert.ok(!matchesLayout({ ...layout, panes: { ...layout.panes, d: { loc: site, view } } }, r));
  assert.ok(!matchesLayout({ ...layout, panes: { ...layout.panes, d: { loc: null, view, term: { ...site, startup: ["claude"] } } } }, r));
});

test("opening a kept layout makes fresh sessions with their startup lines", () => {
  const r = captureLayout(layout, (id) => names[id]);
  let n = 0;
  const o = openLayout(r, () => `s${++n}`, () => true);
  assert.equal(o.layout.panes.c?.term?.sid, "s1");
  assert.equal(o.layout.panes.d?.term?.sid, "s2");
  assert.deepEqual(o.startups, [["s1", ["npm run dev", "echo ok"]]]);
  assert.deepEqual(o.missing, {});
  // the commands stay with the terminal, for the next time it opens
  assert.deepEqual(o.layout.panes.c?.term?.startup, ["npm run dev", "echo ok"]);
  assert.equal(o.layout.panes.left?.conn, undefined);
});

test("a pane whose connection is gone opens empty, named in a note", () => {
  const r = captureLayout(layout, (id) => names[id]);
  const o = openLayout(r, () => "s", (id) => id !== "ftp1");
  assert.deepEqual(o.missing, { right: "Acme live" });
  assert.deepEqual(o.layout.panes.right, { loc: null, view: { ...view, view: "grid" } });
  // not known yet (launch): nothing is missing
  assert.deepEqual(openLayout(r, () => "s", null).missing, {});
});

test("waking a layout at launch keeps sessions, gives one to a terminal without, and lists what to type", () => {
  const l: Layout = { ...layout, panes: { ...layout.panes, d: { loc: null, view, term: { ...site, startup: ["claude"] } } } };
  const w = wakeLayout(l, () => "s-new");
  assert.equal(w.layout.panes.c?.term?.sid, "t-old");
  assert.equal(w.layout.panes.d?.term?.sid, "s-new");
  assert.deepEqual(w.startups, [["t-old", ["npm run dev", "echo ok"]], ["s-new", ["claude"]]]);
  assert.equal(w.layout.panes.left, l.panes.left);
});

test("a blank layout is one empty pane", () => {
  const one: Layout = { tree: { t: "pane", id: "left" }, links: [], recent: ["left"], panes: {} };
  assert.ok(isBlank(one));
  assert.ok(!isBlank({ ...one, panes: { left: { loc: site, view } } }));
  assert.ok(!isBlank({ ...one, panes: { left: { loc: null, view, term: { ...site } } } }));
  assert.ok(!isBlank(layout));
});

test("summary names what a layout opens", () => {
  const r = captureLayout(layout, (id) => names[id]);
  assert.equal(summary(r, (at, conn) => `${conn}:${at.prefix}`), "4 panes · This Mac:Sites/acme/, Acme live:public_html/, 2 terminals");
});

const ws = (over: Partial<Workspace>): Workspace => ({ ...layout, id: "w1", name: "Acme", color: null, start: "restore", home: null, project: null, ...over });

test("a recipe becomes its workspace's starting layout, and its terminals take its commands", () => {
  // as recipes kept it: the terminal's key, its commands beside it (read into the terminal by parseLayout)
  const recipe: Layout = { ...layout, panes: { ...layout.panes, c: { loc: null, view, term: { ...site, key: "t-old", startup: ["make"] } }, d: { loc: null, view, term: { ...site, key: "t-other", startup: ["nope"] } } } };
  const bare: Layout = { ...layout, panes: { ...layout.panes, c: { loc: null, view, term: { ...site, sid: "t-live", key: "t-old" } } } };
  const out = adoptRecipes([ws({ ...bare, start: "saved" })], () => "r1", [{ id: "r1", name: "Acme dev", color: "red", layout: recipe }], () => "n");
  assert.equal(out.list[0].home, recipe);
  assert.equal(out.list[0].start, "saved");
  assert.deepEqual(out.list[0].panes.c?.term?.startup, ["make"]);
  // another terminal of the recipe: not this one's
  assert.equal(out.list[0].panes.d?.term?.startup, undefined);
  assert.deepEqual(out.closed, []);
});

test("a recipe no open workspace has waits as a closed workspace", () => {
  const recipe = captureLayout(layout, (id) => names[id]);
  const out = adoptRecipes([ws({ start: "saved" })], () => null, [{ id: "r9", name: "Photos", color: "blue", layout: recipe }], () => "n");
  assert.equal(out.list[0].home, null);
  // (nothing to open from any more)
  assert.equal(out.list[0].start, "restore");
  assert.equal(out.closed.length, 1);
  assert.equal(out.closed[0].name, "Photos");
  assert.equal(out.closed[0].color, "blue");
  assert.deepEqual(out.closed[0].tree, recipe.tree);
});

test("startup lines and names", () => {
  assert.deepEqual(startupLines([" a ", "", "  ", "b"]), ["a", "b"]);
  assert.deepEqual(startupLines(undefined), []);
  assert.equal(freeName(["Acme dev"], "Photos"), "Photos");
  assert.equal(freeName(["Acme dev", "acme dev 2"], "Acme dev"), "Acme dev 3");
});

test("layoutOnly: a whole workspace's name, color and start mode stay out of an Undo", () => {
  const l: Layout = { tree: { leaf: "left" } as never, links: [], recent: ["left"], panes: {} };
  const w = { ...l, id: "w1", name: "Old", color: "red", start: "saved", home: null };
  assert.deepEqual(Object.keys(layoutOnly(w)).sort(), ["links", "panes", "recent", "tree"]);
  assert.equal(layoutOnly(w).tree, l.tree);
});

test("dropPlace: a drop on a workspace's tab goes to its last-used file pane, never a terminal's empty place", () => {
  assert.deepEqual(dropPlace(layout), site);
  // the terminal was active when the workspace was left: still the file pane's folder
  assert.deepEqual(dropPlace({ ...layout, recent: ["c", "right", "left", "d"] }), live);
  assert.deepEqual(dropPlace({ ...layout, recent: ["d", "c"] }), site);
  // no file pane with a folder open: nowhere
  assert.equal(dropPlace({ ...layout, panes: { c: layout.panes.c, d: layout.panes.d, left: { loc: null, view }, right: { loc: null, view } } }), null);
});
