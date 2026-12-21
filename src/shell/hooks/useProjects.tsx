/**
 * The shell's side of projects (projects.ts): the list kept per device, and what the sidebar and
 * the menus do with it: a new project, renaming, colouring and deleting one, moving a workspace
 * into one, adding and removing its places, and making one of a group of connections. The shell
 * hands in what it owns through `host` on each render.
 */
import { useEffect, useRef, useState, type Dispatch, type SetStateAction } from "react";
import { baseName } from "../../core/format";
import { LS, type Loc } from "../../browser/types";
import type { Profile } from "../../core/types";
import type { MenuItem } from "../../ui/components/Dialogs";
import type { Dialogs } from "./useDialogs";
import { registerCommands } from "../../palette/lib/commands";
import { WS_COLORS, type WorkspaceStore } from "../lib/workspaces";
import { PROJECTS_KEY, parseProjects, projectId, projectOfGroup, samePlace, withPlace, withoutPlace, type Place, type Project } from "../lib/projects";

export type ProjectsHost = {
  ws: WorkspaceStore;
  setWs: Dispatch<SetStateAction<WorkspaceStore>>;
  profiles: Profile[];
  rootLabel: (profileId: string, bucket: string) => string;
  /** where the file pane in use is, or null */
  here: () => Loc | null;
  /** an empty workspace in project `id`, its name ready to type over */
  newWorkspace: (project: string | null) => void;
  prompt: Dialogs["prompt"];
  menu: Dialogs["menu"];
  toast: Dialogs["toast"];
};

/** after a menu closes it puts the keyboard back where it was: a dialog that opens from it waits a moment */
const afterMenu = (fn: () => void) => () => window.setTimeout(fn, 40);

export function useProjects() {
  const [projects, setProjects] = useState<Project[]>(() => parseProjects(LS.get(PROJECTS_KEY), WS_COLORS.map((c) => c.id)));
  useEffect(() => LS.set(PROJECTS_KEY, JSON.stringify({ list: projects })), [projects]);
  const host = useRef<ProjectsHost | null>(null);
  const latest = useRef(projects);
  latest.current = projects;

  const setWsProject = (wsId: string, project: string | null) => {
    const put = <T extends { id: string; project: string | null }>(w: T): T => (w.id === wsId ? { ...w, project } : w);
    host.current?.setWs((cur) => ({ ...cur, list: cur.list.map(put), closed: cur.closed.map(put) }));
  };

  /** Asks for a name and makes a project, with `places` in it and workspace `wsId` moved into it. */
  const newProject = (o: { wsId?: string; places?: Place[]; initial?: string } = {}) => {
    const h = host.current;
    if (!h) return;
    h.prompt({
      title: "New project",
      label: "Project name",
      initial: o.initial ?? "",
      confirmLabel: "Create",
      selectAll: true,
      note: "A project keeps its workspaces and places together in the sidebar. Connections stay where they are.",
      run: (raw) => {
        const name = raw.trim().slice(0, 80);
        if (!name) return;
        const p: Project = { id: projectId(), name, color: null, places: o.places ?? [] };
        setProjects((cur) => [...cur, p]);
        if (o.wsId) setWsProject(o.wsId, p.id);
      },
    });
  };

  const rename = (id: string) => {
    const p = latest.current.find((x) => x.id === id);
    if (!p) return;
    host.current?.prompt({
      title: "Rename project",
      label: "Project name",
      initial: p.name,
      confirmLabel: "Rename",
      selectAll: true,
      run: (raw) => {
        const name = raw.trim().slice(0, 80);
        if (name) setProjects((cur) => cur.map((x) => (x.id === id ? { ...x, name } : x)));
      },
    });
  };

  /** Deletes project `id`: its workspaces stay, in no project; connections and files are not touched. Undo brings it back. */
  const remove = (id: string) => {
    const h = host.current;
    const i = latest.current.findIndex((x) => x.id === id);
    const p = latest.current[i];
    if (!h || !p) return;
    const had = [...h.ws.list, ...h.ws.closed].filter((w) => w.project === id).map((w) => w.id);
    setProjects((cur) => cur.filter((x) => x.id !== id));
    const put = (to: string | null) => (w: WorkspaceStore["list"][number]) => (had.includes(w.id) ? { ...w, project: to } : w);
    h.setWs((cur) => ({ ...cur, list: cur.list.map(put(null)), closed: cur.closed.map(put(null)) }));
    h.toast("info", had.length ? `Deleted the project “${p.name}”. Its workspaces stay.` : `Deleted the project “${p.name}”`, {
      label: "Undo",
      run: () => {
        setProjects((cur) => {
          if (cur.some((x) => x.id === id)) return cur;
          const next = [...cur];
          next.splice(Math.min(i, next.length), 0, p);
          return next;
        });
        host.current?.setWs((cur) => ({ ...cur, list: cur.list.map(put(id)), closed: cur.closed.map(put(id)) }));
      },
    });
  };

  const addPlace = (id: string, place: Place) => {
    const p = latest.current.find((x) => x.id === id);
    if (!p) return;
    if (p.places.some((q) => samePlace(q, place))) return host.current?.toast("info", `“${place.name}” is in “${p.name}” already`);
    setProjects((cur) => withPlace(cur, id, place));
    host.current?.toast("success", `Added “${place.name}” to “${p.name}”`);
  };
  const removePlace = (id: string, place: Place) => setProjects((cur) => withoutPlace(cur, id, place));

  /** The folder the pane in use shows, as a place. */
  const placeHere = (): Place | null => {
    const h = host.current;
    const at = h?.here();
    if (!h || !at) return null;
    const sub = at.prefix.replace(/\/+$/, "");
    const name = (sub ? baseName(sub) : "") || h.rootLabel(at.profileId, at.bucket) || h.profiles.find((p) => p.id === at.profileId)?.name || at.bucket || "Place";
    return { profileId: at.profileId, bucket: at.bucket, prefix: at.prefix, name };
  };

  /** Group `path` of connections `conns` as a project of the same name. */
  const fromGroup = (path: string, conns: Profile[]) => {
    const p = projectOfGroup(path, conns, projectId());
    setProjects((cur) => [...cur, p]);
    host.current?.toast("success", `Made the project “${p.name}” of ${conns.length === 1 ? "1 connection" : `${conns.length} connections`}. The group stays as it is.`);
  };

  // ---------------------------------------------------------------- menus

  /** "Move to project ▸" for workspace `wsId` (open or closed). */
  const moveItem = (wsId: string): MenuItem => ({
    type: "submenu",
    label: "Move to project",
    icon: "folder",
    items: () => {
      const h = host.current;
      const now = h ? ([...h.ws.list, ...h.ws.closed].find((w) => w.id === wsId)?.project ?? null) : null;
      const inOne = !!now && latest.current.some((p) => p.id === now);
      return [
        ...latest.current.map((p): MenuItem => ({ type: "item", label: p.name, checked: p.id === now || undefined, onClick: () => setWsProject(wsId, p.id) })),
        ...(latest.current.length ? [{ type: "sep" as const }] : []),
        { type: "item", label: "No project", checked: !inOne || undefined, onClick: () => setWsProject(wsId, null) },
        { type: "item", label: "New project…", icon: "plus", onClick: afterMenu(() => newProject({ wsId })) },
      ];
    },
  });

  /** "Add to project ▸" for `place` (a sidebar row's, or the folder on screen). */
  const addItem = (place: Place): MenuItem => ({
    type: "submenu",
    label: "Add to project",
    icon: "folder-plus",
    items: () => [
      ...latest.current.map((p): MenuItem => ({ type: "item", label: p.name, checked: p.places.some((q) => samePlace(q, place)) || undefined, onClick: () => (p.places.some((q) => samePlace(q, place)) ? removePlace(p.id, place) : addPlace(p.id, place)) })),
      ...(latest.current.length ? [{ type: "sep" as const }] : []),
      { type: "item", label: "New project…", icon: "plus", onClick: afterMenu(() => newProject({ places: [place] })) },
    ],
  });

  const projectMenu = (id: string, x: number, y: number) => {
    const h = host.current;
    const p = latest.current.find((q) => q.id === id);
    if (!h || !p) return;
    const here = placeHere();
    h.menu(x, y, [
      { type: "item", label: "New workspace", icon: "plus", onClick: () => h.newWorkspace(id) },
      {
        type: "item",
        label: here ? `Add “${here.name}” as a place` : "Add the folder on screen as a place",
        icon: "folder-plus",
        disabled: !here || p.places.some((q) => samePlace(q, here)),
        onClick: () => here && addPlace(id, here),
      },
      { type: "sep" },
      { type: "item", label: "Rename…", icon: "edit", onClick: afterMenu(() => rename(id)) },
      {
        type: "submenu",
        label: "Color",
        items: () => [
          { type: "item", label: "No color", checked: !p.color || undefined, onClick: () => setProjects((cur) => cur.map((q) => (q.id === id ? { ...q, color: null } : q))) },
          ...WS_COLORS.map((c): MenuItem => ({ type: "item", label: c.label, checked: p.color === c.id || undefined, onClick: () => setProjects((cur) => cur.map((q) => (q.id === id ? { ...q, color: c.id } : q))) })),
        ],
      },
      { type: "sep" },
      { type: "item", label: "Delete project", icon: "trash", danger: true, onClick: () => remove(id) },
    ]);
  };

  // ⌘K: a new project, and the workspace on screen into one
  const fns = useRef({ newProject, setWsProject });
  fns.current = { newProject, setWsProject };
  useEffect(
    () =>
      registerCommands("projects", () => {
        const h = host.current;
        return [
          { id: "project:new", title: "New Project…", group: "Workspaces", icon: "folder-plus" as const, keywords: "project group client site", run: () => fns.current.newProject() },
          ...latest.current.map((p) => ({
            id: `project:move:${p.id}`,
            title: `Move Workspace to Project “${p.name}”`,
            group: "Workspaces",
            icon: "folder" as const,
            keywords: "project file organize",
            disabled: h?.ws.list.find((w) => w.id === h.ws.active)?.project === p.id ? "This workspace is in that project already" : null,
            run: () => void (h && fns.current.setWsProject(host.current!.ws.active, p.id)),
          })),
        ];
      }),
    [],
  );

  return { projects, host, newProject, rename, remove, addPlace, removePlace, fromGroup, moveItem, addItem, projectMenu, setWsProject };
}
