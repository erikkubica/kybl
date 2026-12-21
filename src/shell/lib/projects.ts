/**
 * Projects: what belongs to one piece of work ("Acme": its site folder, its live server, its
 * assets bucket, and the workspaces that use them). A project has a name, a colour, its places
 * (a folder or root of a connection, or a whole connection) and, by their `project` field, its
 * workspaces (workspaces.ts), open or closed. The sidebar lists projects first; connections stay
 * where they are, a project only points at them.
 *
 * Kept per device in localStorage (useProjects). Everything here is pure (the tests run it under node).
 */

/** A place of a project: a folder or root (`bucket`) of a connection, or (`bucket` null) the whole connection. */
export type Place = { profileId: string; bucket: string | null; prefix: string; name: string };

export type Project = { id: string; name: string; color: string | null; places: Place[] };

export const PROJECTS_KEY = "kybl.projects";

export const projectId = () => `p${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

export const samePlace = (a: Pick<Place, "profileId" | "bucket" | "prefix">, b: Pick<Place, "profileId" | "bucket" | "prefix">) =>
  a.profileId === b.profileId && a.bucket === b.bucket && (a.bucket == null || a.prefix === b.prefix);

function parsePlace(v: unknown): Place | null {
  const x = v as Record<string, unknown> | null;
  if (!x || typeof x !== "object" || typeof x.profileId !== "string" || !x.profileId) return null;
  const bucket = typeof x.bucket === "string" ? x.bucket : null;
  return { profileId: x.profileId, bucket, prefix: bucket != null && typeof x.prefix === "string" ? x.prefix : "", name: typeof x.name === "string" && x.name ? x.name.slice(0, 120) : "Place" };
}

/** The projects as kept (`colors`: the colour ids that exist); anything unreadable is left out. */
export function parseProjects(raw: string | null, colors: string[]): Project[] {
  let v: unknown;
  try {
    v = JSON.parse(raw ?? "null");
  } catch {
    return [];
  }
  const list = (v as { list?: unknown } | null)?.list;
  const seen = new Set<string>();
  const out: Project[] = [];
  for (const x of (Array.isArray(list) ? list : []) as Record<string, unknown>[]) {
    if (!x || typeof x !== "object" || typeof x.id !== "string" || !x.id || seen.has(x.id)) continue;
    seen.add(x.id);
    const places: Place[] = [];
    for (const p of (Array.isArray(x.places) ? x.places : []).map(parsePlace)) if (p && !places.some((q) => samePlace(q, p))) places.push(p);
    out.push({
      id: x.id,
      name: typeof x.name === "string" && x.name.trim() ? x.name.trim().slice(0, 80) : "Project",
      color: typeof x.color === "string" && colors.includes(x.color) ? x.color : null,
      places,
    });
  }
  return out;
}

/** `list` with `place` in project `id` (once: a place it has already stays as it is). */
export function withPlace(list: Project[], id: string, place: Place): Project[] {
  return list.map((p) => (p.id === id && !p.places.some((q) => samePlace(q, place)) ? { ...p, places: [...p.places, place] } : p));
}

export function withoutPlace(list: Project[], id: string, place: Pick<Place, "profileId" | "bucket" | "prefix">): Project[] {
  return list.map((p) => (p.id === id ? { ...p, places: p.places.filter((q) => !samePlace(q, place)) } : p));
}

/** A project made of a group of connections: named after the group's last step, each connection a place. */
export function projectOfGroup(path: string, conns: { id: string; name: string }[], id: string): Project {
  const name = path.split("/").filter(Boolean).pop() ?? path;
  return { id, name: name.slice(0, 80) || "Project", color: null, places: conns.map((c) => ({ profileId: c.id, bucket: null, prefix: "", name: c.name })) };
}
