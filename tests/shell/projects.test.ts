// Projects (src/shell/lib/projects.ts): what is kept, places added once, a group made a project. Run: pnpm test
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseProjects, projectOfGroup, samePlace, withPlace, withoutPlace, type Project } from "../../src/shell/lib/projects.ts";

const site = { profileId: "local", bucket: "/home/me", prefix: "Sites/acme/", name: "acme" };
const live = { profileId: "ftp1", bucket: null, prefix: "", name: "Acme live" };
const acme: Project = { id: "p1", name: "Acme", color: "green", places: [site, live] };

test("projects are read back as kept; junk, repeats and unknown colours are left out", () => {
  const raw = JSON.stringify({ list: [acme, { ...acme, name: "again" }, { id: "p2", name: "  ", color: "neon", places: [site, site, { bucket: "x" }, null] }, "junk", { name: "no id" }] });
  const list = parseProjects(raw, ["green"]);
  assert.deepEqual(list[0], acme);
  assert.deepEqual(list[1], { id: "p2", name: "Project", color: null, places: [site] });
  assert.equal(list.length, 2);
  assert.deepEqual(parseProjects("{oops", []), []);
  assert.deepEqual(parseProjects(null, []), []);
});

test("a whole connection is one place whatever folder is named", () => {
  assert.ok(samePlace(live, { profileId: "ftp1", bucket: null, prefix: "x/" }));
  assert.ok(!samePlace(live, { profileId: "ftp1", bucket: "", prefix: "" }));
  assert.ok(!samePlace(site, { ...site, prefix: "Sites/" }));
});

test("a place is added once and taken out again", () => {
  const extra = { profileId: "s3", bucket: "assets", prefix: "", name: "assets" };
  const more = withPlace([acme], "p1", extra);
  assert.equal(more[0].places.length, 3);
  assert.equal(withPlace(more, "p1", { ...extra, name: "other name" })[0].places.length, 3);
  assert.deepEqual(withoutPlace(more, "p1", extra)[0].places, [site, live]);
  // another project is left alone
  assert.equal(withPlace([acme], "p9", extra)[0], acme);
});

test("a group becomes a project of its connections", () => {
  const p = projectOfGroup("Clients/Acme", [{ id: "ftp1", name: "Acme live" }, { id: "s3", name: "Acme assets" }], "p7");
  assert.equal(p.name, "Acme");
  assert.deepEqual(p.places, [live, { profileId: "s3", bucket: null, prefix: "", name: "Acme assets" }]);
});
