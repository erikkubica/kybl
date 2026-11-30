// Menu-bar accelerators handed back as keydowns (src/desktop/lib/menus.ts). Run: pnpm test
import { test } from "node:test";
import assert from "node:assert/strict";
import { MENU_ACCELERATORS, menuByKey, menuKeydown, tidyMenu } from "../../src/desktop/lib/menus.ts";

test("letters, with and without Shift", () => {
  assert.deepEqual(pick(menuKeydown("duplicate")), { key: "d", code: "KeyD", metaKey: true, shiftKey: false, altKey: false });
  assert.deepEqual(pick(menuKeydown("swap-panes")), { key: "S", code: "KeyS", metaKey: true, shiftKey: true, altKey: false });
  assert.deepEqual(pick(menuKeydown("toggle-sidebar")), { key: "s", code: "KeyS", metaKey: true, shiftKey: false, altKey: true });
});

test("brackets, backslash, period, plus and minus", () => {
  assert.equal(menuKeydown("back")?.code, "BracketLeft");
  assert.equal(menuKeydown("forward")?.key, "]");
  assert.equal(menuKeydown("split-down")?.key, "|");
  assert.equal(menuKeydown("toggle-hidden")?.code, "Period");
  assert.equal(menuKeydown("tiles-bigger")?.code, "Equal");
  assert.equal(menuKeydown("tiles-smaller")?.key, "-");
});

test("every accelerator maps, click-only items don't", () => {
  for (const id of Object.keys(MENU_ACCELERATORS)) assert.ok(menuKeydown(id), id);
  assert.equal(menuKeydown("refresh"), null);
});

test("a menu event is the key while ⌘ is held or just let go, else a click", () => {
  assert.equal(menuByKey(true, 0, 50_000), true);
  assert.equal(menuByKey(false, 49_800, 50_000), true);
  assert.equal(menuByKey(false, 49_600, 50_000), false);
  assert.equal(menuByKey(false, 40_000, 50_000), false);
  assert.equal(menuByKey(false, 0, 50_000), false);
});

function pick(e: KeyboardEventInit | null) {
  assert.ok(e);
  return { key: e.key, code: e.code, metaKey: e.metaKey, shiftKey: e.shiftKey, altKey: e.altKey };
}

test("tidyMenu drops a separator at the top, a second one in a row, one under the find field, and one at the end", () => {
  const item = (label: string) => ({ type: "item" as const, label, onClick: () => {} });
  const search = { type: "search" as const, find: () => [] };
  const kinds = (items: ReturnType<typeof tidyMenu>) => items.map((it) => (it.type === "item" ? it.label : it.type));
  assert.deepEqual(kinds(tidyMenu([{ type: "sep" }, item("a"), { type: "sep" }, { type: "sep" }, item("b"), { type: "sep" }])), ["a", "sep", "b"]);
  // a connection's top level has nothing between the find field and the connections
  assert.deepEqual(kinds(tidyMenu([search, { type: "sep" }, item("This Mac")])), ["search", "This Mac"]);
});
