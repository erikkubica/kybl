import { plural } from "../core/format";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Icon } from "../ui/components/Icons";
import { KYBL } from "../connections/lib/kybl";
import { useCaps } from "../core/useCaps";
import { deviceIcon, rootIcon, rootsMode } from "../connections/lib/roots";
import { addressOf } from "../connections/lib/kinds";
import { KyblMark } from "../ui/components/KyblMark";
import { providerMeta } from "../connections/lib/providers";
import type { Profile } from "../core/types";
import { LS } from "../browser/types";
import type { SyncState } from "../sync/sync";
import type { Favorite } from "../settings/settings";
import type { MountInfo } from "../core/api";
import { findMount } from "../mount/useMounts";
import { driveBadgeTitle } from "../mount/driveMenu";
import { TunnelBadge } from "../tunnels/TunnelBadge";
import { keys } from "../ui/lib/osText";
import { useConnectionDrag } from "./useConnectionDrag";
import { onActivate, placeActions, type Choice } from "./rowActions";
import { SideGroup, SideRow } from "./components/SideRow";
import { SideNavSection } from "./components/SideNavSection";
import { isDevice } from "../connections/lib/organize";
import type { MenuItem } from "../ui/components/Dialogs";
import { SORT_CHOICES, sortConnections, sortFavorites, sortTree, useSideSort, type SideSection } from "./sideSort";
import {
  FILTER_MIN,
  findConnections,
  groupLabel,
  groupOf,
  openKey,
  scopeOf,
  sidebarLayout,
  type Found,
  type GroupNode,
  type KindSection,
  type Range,
  RECENT_SHOWN,
} from "../connections/lib/groups";

const SYNC_LABEL: Record<SyncState, string> = {
  idle: "Synced folders are up to date",
  scanning: "Checking synced folders…",
  syncing: "Syncing…",
  error: "A synced folder has a problem",
  paused: "Syncing is paused",
};

/** Small coloured monogram that identifies a storage provider. */
export function ProviderBadge({ provider, large }: { provider: string | undefined; large?: boolean }) {
  const meta = providerMeta(provider);
  return (
    // three or four letters (DAV, SFTP) get a smaller size, so they keep the badge's padding
    <span className={`pbadge ${large ? "lg" : ""} ${meta.id === "kybl" ? "kybl" : ""} ${meta.mono.length > 2 ? `m${Math.min(meta.mono.length, 4)}` : ""}`} style={{ "--pc": meta.color } as React.CSSProperties} aria-hidden="true">
      {meta.id === "kybl" ? <KyblMark size={large ? 22 : 17} sun /> : meta.id === "local" ? <Icon name={deviceIcon} size={large ? 15 : 12} /> : meta.mono}
    </span>
  );
}

const NO_PICKS = new Set<string>();

/**
 * A place that is mounted as a drive: a small eject mark at the row's end, like a disk in
 * Finder's sidebar (a warning while it can't mount). A click opens the drive's menu.
 */
function DriveBadge({ m, onMenu }: { m: MountInfo | undefined; onMenu?(m: MountInfo, x: number, y: number): void }) {
  const title = m && driveBadgeTitle(m);
  if (!m || !title) return null;
  return (
    <button
      className={`drive-badge ${m.state}`}
      onClick={(e) => {
        e.stopPropagation();
        const r = e.currentTarget.getBoundingClientRect();
        onMenu?.(m, Math.round(r.left), Math.round(r.bottom + 2));
      }}
      onKeyDown={(e) => e.stopPropagation()}
      title={title}
      aria-label={title}
    >
      {m.state === "mounting" ? <span className="spinner" /> : <Icon name={m.state === "error" ? "alert" : "eject"} size={11} />}
    </button>
  );
}

/** A connection's badge: its provider's, or this computer's. */
function ConnBadge({ p, own, large }: { p: Profile; own: boolean; large?: boolean }) {
  return own ? (
    <span className={`pbadge local ${large ? "lg" : ""}`} aria-hidden="true">
      <Icon name={deviceIcon} size={large ? 15 : 12} />
    </span>
  ) : (
    <ProviderBadge provider={p.provider} large={large} />
  );
}

/** `text` with the typed words marked. */
function Marked({ text, hits }: { text: string; hits: Range[] }) {
  if (!hits.length) return <>{text}</>;
  const out: React.ReactNode[] = [];
  let at = 0;
  for (const [a, b] of hits) {
    if (a > at) out.push(text.slice(at, a));
    out.push(<mark key={a}>{text.slice(a, b)}</mark>);
    at = b;
  }
  if (at < text.length) out.push(text.slice(at));
  return <>{out}</>;
}

/** What the filter field found: one row per connection, its group (or what matched) beneath. */
function FindResults({
  found,
  query,
  cursor,
  activeId,
  builtIn,
  onHover,
  onOpen,
  onConnectionMenu,
}: {
  found: Found[];
  query: string;
  cursor: number;
  activeId: string | null;
  builtIn: (p: Profile) => boolean;
  onHover: (i: number) => void;
  onOpen: (p: Profile) => void;
  onConnectionMenu?(p: Profile, x: number, y: number): void;
}) {
  if (!found.length)
    return (
      <p className="side-note find-none">
        No connection matches “{query.trim()}”. Names, servers, user names, kinds and groups are searched.
      </p>
    );
  return (
    <div id="side-find-results" role="listbox" aria-label="Connections found">
      <div className="side-head">
        <span>{found.length === 1 ? "1 connection" : `${found.length} connections`}</span>
        <span className="side-count">↩ opens</span>
      </div>
      {found.map((f, i) => (
        <SideRow
          key={f.p.id}
          level={1}
          id={`side-find-${f.p.id}`}
          className={`find-row ${i === cursor ? "cursor" : ""}`}
          flags={{ active: f.p.id === activeId }}
          role="option"
          tabIndex={undefined}
          aria-selected={i === cursor}
          // the field keeps the keyboard; a click opens without taking it
          onMouseDown={(e) => e.preventDefault()}
          onMouseMove={() => i !== cursor && onHover(i)}
          onClick={() => onOpen(f.p)}
          menu={onConnectionMenu && ((x, y) => onConnectionMenu(f.p, x, y))}
          title={builtIn(f.p) ? f.p.name : `${f.p.name} · ${addressOf(f.p)}`}
          lead={<ConnBadge p={f.p} own={builtIn(f.p)} />}
          label={
            <span className="find-text">
              <span className="find-name">
                <Marked text={f.p.name} hits={f.nameHits} />
              </span>
              {f.detail && (
                <span className="find-detail">
                  <Marked text={f.detail} hits={f.detailHits} />
                </span>
              )}
            </span>
          }
        />
      ))}
    </div>
  );
}

type GroupCtx = {
  open: Set<string>;
  /** "" at the top level, a kind section's key inside one: group keys and menus are per scope */
  scope: string;
  /** the group of the connection on screen, when it is in this scope ("" at its top; null: elsewhere) */
  activeGroup: string | null;
  onToggle: (key: string) => void;
  onMenu?: (path: string, scope: string, x: number, y: number) => void;
  /** the group a connection drag is over right now (null: not dragging, or over none) */
  dropOver: string | null;
};

/**
 * A level of a kind section or a group: its groups first (like folders in a folder), then its
 * connections, so a section of a hundred loose servers doesn't bury its folders at the bottom.
 */
function GroupBody({ node, depth, ctx, renderConnection }: { node: GroupNode; depth: number; ctx: GroupCtx; renderConnection: (p: Profile) => React.ReactNode }) {
  const groups = node.groups.map((g) => <GroupRow key={g.path} node={g} depth={depth} ctx={ctx} renderConnection={renderConnection} />);
  const items = node.items.map(renderConnection);
  return <>{[groups, items]}</>;
}

/**
 * The servers of one kind ("FTP", "SFTP", "WebDAV"): a row like a connection's that folds open on
 * its connections instead of buckets, groups and all.
 */
function KindSectionRow({
  section,
  ctx,
  onMenu,
  renderConnection,
}: {
  section: KindSection;
  ctx: GroupCtx;
  onMenu?: (s: KindSection, x: number, y: number) => void;
  renderConnection: (p: Profile) => React.ReactNode;
}) {
  const open = ctx.open.has(section.key);
  const holdsActive = !open && ctx.activeGroup !== null;
  const toggle = () => ctx.onToggle(section.key);
  const n = section.tree.count;
  return (
    <SideGroup
      name={section.label}
      bodyClass="kind-body"
      row={{
        level: 1,
        className: "kind-row",
        fold: { open, toggle },
        flags: { holdsActive },
        onClick: toggle,
        menu: onMenu && ((x, y) => onMenu(section, x, y)),
        "aria-label": `${section.label}, ${plural(n, "connection")}`,
        title: holdsActive ? `${section.label}: the connection on screen is in here` : `${n} ${section.label} ${n === 1 ? "connection" : "connections"}`,
        lead: <ProviderBadge provider={section.kind} />,
        label: section.label,
        count: n,
      }}
    >
      <GroupBody node={section.tree} depth={0} ctx={ctx} renderConnection={renderConnection} />
    </SideGroup>
  );
}

function GroupRow({ node, depth, ctx, renderConnection }: { node: GroupNode; depth: number; ctx: GroupCtx; renderConnection: (p: Profile) => React.ReactNode }) {
  const key = openKey(ctx.scope, node.path);
  const open = ctx.open.has(key);
  // folded shut over the connection on screen: the folder says it's in there
  const holdsActive = !open && ctx.activeGroup !== null && (ctx.activeGroup === node.path || ctx.activeGroup.startsWith(`${node.path}/`));
  const toggle = () => ctx.onToggle(key);
  return (
    <SideGroup
      name={node.name}
      bodyClass="group-body"
      row={{
        level: 1,
        className: "group-row",
        fold: { open, toggle },
        flags: { holdsActive, dropOver: !node.virtual && ctx.dropOver === node.path },
        // connections dragged here are filed in this group (useConnectionDrag)
        ...(node.virtual ? {} : { "data-conn-drop": node.path }),
        onClick: toggle,
        menu: ctx.onMenu && !node.virtual ? (x, y) => ctx.onMenu!(node.path, ctx.scope, x, y) : undefined,
        "aria-label": `${node.name}, ${node.count} ${node.count === 1 ? "connection" : "connections"}`,
        title: holdsActive ? `${groupLabel(node.virtual ? node.name : node.path)}: the connection on screen is in here` : groupLabel(node.virtual ? node.name : node.path),
        lead: <Icon name="folder" size={16} />,
        label: node.name,
        count: node.count,
      }}
    >
      <GroupBody node={node} depth={depth + 1} ctx={ctx} renderConnection={renderConnection} />
    </SideGroup>
  );
}

export type BucketList = {
  names: string[];
  note: string | null;
  loading: boolean;
  /** a Kybl Storage key that no longer works: offer to connect again */
  reconnect?: boolean;
  /** the whole error behind `note` (a server certificate to trust, say) */
  error?: string | null;
};

/** A workspace as the sidebar lists it: `open` has a tab, `active` is the one on screen. */
export type SideWorkspace = { id: string; name: string; color: string | null; open: boolean; active: boolean; panes: number };

/** A project's place: a folder or root of a connection, or (`bucket` null) the whole connection. */
export type SidePlace = { profileId: string; bucket: string | null; prefix: string; name: string };
/** A project as the sidebar lists it: its workspaces (open and closed) and its places. */
/** `active`: the project the tabs show */
export type SideProject = { id: string; name: string; color: string | null; active: boolean; workspaces: SideWorkspace[]; places: SidePlace[] };

/** "1": the sidebar lists every connection under its group, as before the Connections page */
const EVERY_CONN_KEY = "kybl.sidebar.everyConnection";
const PROJECTS_SHUT_KEY = "kybl.sidebar.projectsShut";

export function Sidebar({
  profiles,
  activeId,
  expanded,
  bucketsBy,
  bucket,
  onToggleProfile,
  onFoldProfile,
  onLoadRoots,
  onMenu,
  onNewProfile,
  onOpenSettings,
  syncState,
  onOpenSync,
  onTerminal,
  onSelectBucket,
  onOpenBucketByName,
  onNewBucket,
  hiddenBuckets,
  onReconnect,
  favorites,
  onOpenFavorite,
  onRemoveFavorite,
  rootLabel = (_p, r) => r,
  builtIn = () => false,
  authNeeded,
  onSignInAgain,
  onConnectionMenu,
  onBucketMenu,
  mounts,
  onDriveMenu,
  onHide,
  peek,
  recent = [],
  openGroups,
  onToggleGroup,
  onGroupMenu,
  onSectionMenu,
  onOpenConnection,
  paneEmpty = false,
  findSignal = 0,
  findOnMount,
  onFindDone,
  picked,
  onTogglePick,
  onClearPicks,
  onMoveToGroup,
  onMoveMenu,
  onTogglePin,
  workspaces,
  onOpenWorkspace,
  onWorkspaceMenu,
  onDeleteWorkspace,
  projects,
  onProjectMenu,
  onOpenProject,
  onOpenManager,
  inUse,
  onNewProject,
  onOpenPlace,
  onRemovePlace,
}: {
  profiles: Profile[];
  /** connection of the bucket on screen */
  activeId: string | null;
  /** connections folded open in the sidebar (any number of them) */
  expanded: Set<string>;
  bucketsBy: Record<string, BucketList>;
  bucket: string | null;
  onToggleProfile: (p: Profile) => void;
  /** folds a connection open or shut on its buckets, and nothing else (else `onToggleProfile`) */
  onFoldProfile?: (p: Profile) => void;
  /** fetches a connection's roots: this computer's folders, listed as a section of their own */
  onLoadRoots?: (p: Profile) => void;
  /** a menu at x, y (a section header's order) */
  onMenu?: (x: number, y: number, items: MenuItem[]) => void;
  onNewProfile: () => void;
  onOpenSettings: () => void;
  syncState: SyncState | null;
  onOpenSync: () => void;
  /** a terminal on this computer, from wherever you are (none where terminals can't run) */
  onTerminal?: () => void;
  onSelectBucket: (p: Profile, b: string) => void;
  onOpenBucketByName: (p: Profile) => void;
  /** Kybl Storage only: make a bucket in the account */
  onNewBucket: (p: Profile) => void;
  /** buckets left out of the list, per connection */
  hiddenBuckets: Record<string, string[]>;
  onReconnect: (p: Profile) => void;
  /** pinned places, listed above the connections */
  favorites?: Favorite[];
  onOpenFavorite?(f: Favorite): void;
  onRemoveFavorite?(f: Favorite): void;
  /** what to call a root on screen (this computer's folders: "Desktop" for its path) */
  rootLabel?: (profileId: string, root: string) => string;
  /** a connection that comes with the app (This Mac): no edit button, no "Open bucket by name" */
  builtIn?: (p: Profile) => boolean;
  /** sign-in connections whose access ended (connections/authNeeded) */
  authNeeded?: Set<string>;
  /** "Sign in again" on one of those */
  onSignInAgain?: (p: Profile) => void;
  /** right-click on a connection / a bucket (at the pointer) */
  onConnectionMenu?(p: Profile, x: number, y: number): void;
  onBucketMenu?(p: Profile, bucket: string, x: number, y: number): void;
  /** drives ("Mount as drive"): mounted connections and buckets get a badge that opens `onDriveMenu` */
  mounts?: MountInfo[];
  onDriveMenu?(m: MountInfo, x: number, y: number): void;
  /** folds the sidebar away (its button sits by the window controls) */
  onHide?: () => void;
  /** shown over the panes from the folded rail: its button opens it for good */
  peek?: boolean;
  /** connections opened last, newest first (ids): "Recent" once the list is long */
  recent?: string[];
  /** groups folded open (paths) */
  openGroups?: Set<string>;
  /** folds a group (or kind section) open or shut, by its key (`openKey`) */
  onToggleGroup?(key: string): void;
  /** right-click on a group's row (at the pointer); `scope` is its kind section's key, "" at the top level */
  onGroupMenu?(path: string, scope: string, x: number, y: number): void;
  /** right-click on a kind section's row */
  onSectionMenu?(s: KindSection, x: number, y: number): void;
  /** opens a connection in the pane in use (a found or recent connection) */
  onOpenConnection?(p: Profile): void;
  /** the pane in use shows nothing: a click on a server opens it at once (else it marks it first) */
  paneEmpty?: boolean;
  /** goes up by one each time ⌥⌘F asks for the filter field */
  findSignal?: number;
  /** the filter field takes the keyboard as soon as this sidebar shows */
  findOnMount?: boolean;
  /** finding is over (opened one, or Esc with nothing typed): the keyboard goes back to the pane */
  onFindDone?(): void;
  /** connections picked to organize together (⌘-click): Move to group… and Pin act on them */
  picked?: Set<string>;
  onTogglePick?(p: Profile): void;
  onClearPicks?(): void;
  /** connections were dropped on a group ("" = the top level) */
  onMoveToGroup?(ids: string[], group: string): void;
  /** "Move to group…" for these connections, its menu at the point */
  onMoveMenu?(ids: string[], x: number, y: number): void;
  /** pins these connections, or unpins them when all are pinned */
  onTogglePin?(ids: string[]): void;
  /** every workspace, the open ones (tabs) first; the section shows once one is closed */
  workspaces?: SideWorkspace[];
  /** shows an open workspace, or opens a closed one in a tab again */
  onOpenWorkspace?(id: string): void;
  onWorkspaceMenu?(w: SideWorkspace, x: number, y: number): void;
  /** deletes a closed workspace */
  onDeleteWorkspace?(id: string): void;
  /** the projects, each with its workspaces and places (`workspaces` above are then the ones in no project) */
  projects?: SideProject[];
  onProjectMenu?(id: string, x: number, y: number): void;
  /** shows a project's workspaces in the tabs (null: the ones in no project) */
  onOpenProject?(id: string | null): void;
  /** the Connections page; with it the sidebar lists only the connections in use (see `slim`) */
  onOpenManager?(): void;
  /** the connections the panes on screen show */
  inUse?: Set<string>;
  onNewProject?(): void;
  onOpenPlace?(place: SidePlace): void;
  onRemovePlace?(projectId: string, place: SidePlace): void;
}) {
  // connections whose hidden buckets are on show (to pick which to bring back)
  const [showHidden, setShowHidden] = useState<Set<string>>(new Set());

  // ---- finding a connection by typing
  const [query, setQuery] = useState("");
  // the row clicked once: marked (a double click, ↵ or its menu's Open opens it)
  const [chosenId, setChosenId] = useState<string | null>(null);
  const choice: Choice = { chosen: chosenId, choose: setChosenId, paneEmpty };
  // something else opened (Open on another row, a double click, ⌘K, the pane switched): the mark goes
  useEffect(() => setChosenId(null), [activeId, bucket]);
  const [cursor, setCursor] = useState(0);
  // ⌥⌘F shows the field even for a short list, until it's left empty
  const [findAsked, setFindAsked] = useState(false);
  const findRef = useRef<HTMLInputElement>(null);
  const many = profiles.length > FILTER_MIN;
  const showFind = many || findAsked || !!query;
  const found = useMemo(() => findConnections(profiles, query), [profiles, query]);
  // a stray space alone doesn't swap the list for "no match"
  const searching = query.trim() !== "";
  // the overlay from the folded rail, brought up by ⌥⌘F or the rail's "All connections": it
  // takes the request that opened it
  // at once when the field is there (keys typed straight after ⌥⌘F land in it), else as soon as
  // it has rendered (a short list shows it only on request)
  const wantFocus = useRef(false);
  const focusFind = () => {
    const el = findRef.current;
    if (!wantFocus.current || !el) return;
    wantFocus.current = false;
    el.focus();
    el.select();
  };
  useLayoutEffect(focusFind);
  const seenSignal = useRef(findOnMount ? -1 : findSignal);
  useEffect(() => {
    if (findSignal === seenSignal.current) return;
    seenSignal.current = findSignal;
    setFindAsked(true);
    wantFocus.current = true;
    focusFind();
  }, [findSignal]);
  const openFound = (p: Profile) => {
    setQuery("");
    setFindAsked(false);
    findRef.current?.blur();
    onOpenConnection?.(p);
  };
  const onFindKey = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (!found.length) return;
      const d = e.key === "ArrowDown" ? 1 : -1;
      setCursor((c) => (c + d + found.length) % found.length);
    } else if (e.key === "Enter" && !e.nativeEvent.isComposing) {
      e.preventDefault();
      const hit = found[cursor];
      if (hit) openFound(hit.p);
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      if (query) setQuery("");
      else {
        setFindAsked(false);
        findRef.current?.blur();
        onFindDone?.();
      }
    }
  };
  // the keyboard's row stays in view as it moves
  useEffect(() => {
    if (!searching) return;
    const hit = found[cursor];
    if (hit) document.getElementById(`side-find-${hit.p.id}`)?.scrollIntoView({ block: "nearest" });
  }, [cursor, searching, found]);

  // ---- groups and recent
  const layout = useMemo(() => sidebarLayout(profiles), [profiles]);
  // where the connection on screen sits: its section ("" at the top level) and group
  const here = useMemo(() => {
    const p = profiles.find((x) => x.id === activeId);
    return p ? { scope: scopeOf(profiles, p), group: groupOf(p) } : null;
  }, [profiles, activeId]);
  // dragging connections onto groups; a connection in the picked set takes the others along
  const pickedSet = picked ?? NO_PICKS;
  const drag = useConnectionDrag((ids, group) => onMoveToGroup?.(ids, group));
  const dragProps = (p: Profile) => {
    const ids = pickedSet.has(p.id) ? [...pickedSet] : [p.id];
    return onMoveToGroup && !isDevice(p) ? drag.rowProps(ids, p.name) : {};
  };
  // the sections, in their orders: favorites, this computer's folders, the groups, then the
  // connections in no group (pinned ones first in their list)
  const side = useSideSort();
  const device = profiles.find(isDevice) ?? null;
  const deviceList = device ? bucketsBy[device.id] : undefined;
  useEffect(() => {
    if (device && !deviceList) onLoadRoots?.(device);
  }, [device, deviceList, onLoadRoots]);
  // projects folded shut (a new one shows what is in it)
  const [projectsShut, setProjectsShut] = useState<Set<string>>(() => {
    try {
      const v = JSON.parse(LS.get(PROJECTS_SHUT_KEY) ?? "[]");
      return new Set(Array.isArray(v) ? v.filter((x) => typeof x === "string") : []);
    } catch {
      return new Set();
    }
  });
  const foldProject = (id: string) =>
    setProjectsShut((cur) => {
      const next = new Set(cur);
      if (!next.delete(id)) next.add(id);
      LS.set(PROJECTS_SHUT_KEY, JSON.stringify([...next]));
      return next;
    });
  const sortedProjects = useMemo(
    () => (side.sort.projects === "name" ? [...(projects ?? [])].sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" })) : (projects ?? [])),
    [projects, side.sort.projects],
  );
  /** a workspace's row: in its project, or under Workspaces */
  const workspaceRow = (w: SideWorkspace) => {
    const open = () => onOpenWorkspace?.(w.id);
    return (
      <SideRow
        key={`w:${w.id}`}
        level={2}
        className={`ws-row ${w.open ? "" : "closed"}`}
        flags={{ active: w.active }}
        onClick={open}
        onKeyDown={onActivate(open)}
        menu={onWorkspaceMenu && ((x, y) => onWorkspaceMenu(w, x, y))}
        title={w.open ? (w.active ? `${w.name}: on screen` : `${w.name}: open in a tab. Click to show it.`) : `${w.name}: closed. Click to open it again as it was left.`}
        lead={
          <span className="ws-row-lead" style={w.color ? { color: w.color } : undefined}>
            <Icon name="columns" size={16} />
          </span>
        }
        label={w.name}
        marks={
          w.open ? (
            <span className="ws-row-open" aria-label="open in a tab" />
          ) : (
            onDeleteWorkspace && (
              <button
                className="icon-btn side-hide"
                onClick={(e) => {
                  e.stopPropagation();
                  onDeleteWorkspace(w.id);
                }}
                onKeyDown={(e) => e.stopPropagation()}
                title="Delete workspace"
                aria-label={`Delete the workspace ${w.name}`}
              >
                <Icon name="x" size={12} />
              </button>
            )
          )
        }
      />
    );
  };
  /** a project's place: one click opens it in the pane in use (it was put here to be opened) */
  const placeRow = (proj: SideProject, f: SidePlace) => {
    const p = profiles.find((x) => x.id === f.profileId);
    const where = [p?.name ?? "Removed connection", ...(f.bucket == null || f.bucket === "" ? [] : [rootLabel(f.profileId, f.bucket)]), ...f.prefix.split("/").filter(Boolean)].join(" › ");
    const key = `pp:${proj.id}|${f.profileId}|${f.bucket ?? "\u0000"}|${f.prefix}`;
    const local = !!p && isDevice(p);
    const open = () => p && onOpenPlace?.(f);
    return (
      <SideRow
        key={key}
        level={2}
        className="fav-row"
        flags={{ dim: !p }}
        onClick={open}
        onKeyDown={onActivate(open)}
        aria-disabled={!p || undefined}
        title={p ? `Open ${where}` : `${where}. The connection for this place was removed.`}
        lead={<Icon name={f.bucket == null ? (local ? "laptop" : "server") : f.prefix ? "folder" : rootIcon(f.profileId, f.bucket)} size={16} />}
        label={f.name}
        marks={
          onRemovePlace && (
            <button
              className="icon-btn side-hide"
              onClick={(e) => {
                e.stopPropagation();
                onRemovePlace(proj.id, f);
              }}
              onKeyDown={(e) => e.stopPropagation()}
              title={`Take out of ${proj.name}`}
              aria-label={`Take ${f.name} out of ${proj.name}`}
            >
              <Icon name="x" size={12} />
            </button>
          )
        }
      />
    );
  };
  const sortedWorkspaces = useMemo(() => {
    const list = workspaces ?? [];
    // without projects, only once a workspace waits closed: the tabs already show the open ones.
    // With projects the tabs show one project at a time, so this is the way back to these
    if (!list.some((w) => !w.open) && !projects?.length) return [];
    return side.sort.workspaces === "name" ? [...list].sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" })) : list;
  }, [workspaces, side.sort.workspaces, projects?.length]);
  const sortedFavorites = useMemo(() => sortFavorites(favorites ?? [], side.sort.favorites), [favorites, side.sort.favorites]);
  const tree = useMemo(() => sortTree(layout.top, side.sort.groups, side.sort.connections, recent), [layout, side.sort.groups, side.sort.connections, recent]);
  const loose = useMemo(() => sortConnections(layout.top.items.filter((p) => !isDevice(p)), side.sort.connections, recent), [layout, side.sort.connections, recent]);
  const deviceRoots = useMemo(() => {
    const names = deviceList?.names ?? [];
    return device && side.sort.device === "name" ? [...names].sort((a, b) => rootLabel(device.id, a).localeCompare(rootLabel(device.id, b))) : names;
  }, [device, deviceList, side.sort.device, rootLabel]);
  /** a section header's order menu, under its button */
  const sortMenu = (k: SideSection, x: number, y: number, extra: MenuItem[] = []) =>
    onMenu?.(x, y, [
      { type: "label", label: "Sort by" },
      ...SORT_CHOICES[k].map((c): MenuItem => ({ type: "item", label: c.label, checked: side.sort[k] === c.value || undefined, onClick: () => side.set(k, c.value as never) })),
      ...extra,
    ]);
  const ctxFor = (scope: string): GroupCtx => ({
    open: openGroups ?? new Set(),
    scope,
    activeGroup: here?.scope === scope ? here.group : null,
    onToggle: (key) => onToggleGroup?.(key),
    onMenu: onGroupMenu,
    dropOver: drag.over,
  });
  const topCtx = ctxFor("");
  // With the Connections page the sidebar keeps a short list: the pinned ones, those on screen or
  // folded open here, and the few opened last. The rest are a click away on the page (or typed
  // into Find). "Show every connection here" in the heading's menu brings the whole tree back.
  const [everyConn, setEveryConn] = useState(() => LS.get(EVERY_CONN_KEY) === "1");
  const slim = !!onOpenManager && !everyConn;
  const others = profiles.filter((p) => !isDevice(p));
  const lately = new Set(recent.slice(0, RECENT_SHOWN));
  const short = slim ? sortConnections(others.filter((p) => p.pinned || p.id === activeId || inUse?.has(p.id) || expanded.has(p.id) || lately.has(p.id)), side.sort.connections, recent) : [];
  const connMenu = (k: SideSection, x: number, y: number) =>
    sortMenu(
      k,
      x,
      y,
      onOpenManager
        ? [
            { type: "sep" },
            {
              type: "item",
              label: "Show every connection here",
              checked: everyConn || undefined,
              onClick: () => {
                LS.set(EVERY_CONN_KEY, everyConn ? "0" : "1");
                setEveryConn(!everyConn);
              },
            },
            { type: "item", label: "All connections…", icon: "server", onClick: () => onOpenManager() },
          ]
        : [],
    );
  const allRow = onOpenManager && (
    <SideRow
      as="button"
      level={1}
      flags={{ link: true }}
      onClick={onOpenManager}
      title={keys("Every connection, on its own page (⇧⌘O)")}
      lead={<Icon name="server" size={16} />}
      label="All connections"
      count={others.length || undefined}
    />
  );
  const pickedProfiles = profiles.filter((p) => pickedSet.has(p.id));

  // ---- where am I: the connection on screen scrolls into view when it changes (and once its
  // group has folded open), without moving a list that already shows it
  const scrollRef = useRef<HTMLDivElement>(null);
  const revealed = useRef<string | null>(null);
  useLayoutEffect(() => {
    if (!activeId || searching) return;
    if (revealed.current === activeId) return;
    const row = scrollRef.current?.querySelector(`[data-conn-row="${CSS.escape(activeId)}"]`);
    if (!row) return;
    revealed.current = activeId;
    row.scrollIntoView({ block: "nearest" });
  });

  const renderConnection = (p: Profile) => (
    <SidebarConnection
      key={p.id}
      p={p}
      active={p.id === activeId}
      open={expanded.has(p.id)}
      list={bucketsBy[p.id]}
      bucket={bucket}
      hidden={hiddenBuckets[p.id]}
      revealing={showHidden.has(p.id)}
      onReveal={() =>
        setShowHidden((cur) => {
          const next = new Set(cur);
          if (next.has(p.id)) next.delete(p.id);
          else next.add(p.id);
          return next;
        })
      }
      own={builtIn(p)}
      authNeeded={!!authNeeded?.has(p.id)}
      rootLabel={rootLabel}
      onFold={onFoldProfile ?? onToggleProfile}
      onSelectBucket={onSelectBucket}
      onOpenBucketByName={onOpenBucketByName}
      onNewBucket={onNewBucket}
      onReconnect={onReconnect}
      onSignInAgain={onSignInAgain}
      onConnectionMenu={onConnectionMenu}
      onBucketMenu={onBucketMenu}
      mounts={mounts}
      onDriveMenu={onDriveMenu}
      picked={pickedSet.has(p.id)}
      pickMode={pickedSet.size > 0}
      onPick={onTogglePick}
      dragProps={dragProps(p)}
      choice={choice}
    />
  );

  return (
    // the web view's own menu (Reload, Inspect) means nothing here
    <aside
      className={`sidebar ${drag.active ? "dragging-conn" : ""}`}
      onContextMenu={(e) => e.preventDefault()}
      // Esc lets go of the picked connections (the find field has its own Esc)
      onKeyDown={(e) => {
        if (e.key === "Escape" && pickedSet.size && !(e.target instanceof HTMLInputElement)) {
          e.stopPropagation();
          onClearPicks?.();
        }
      }}
    >
      {drag.ghost}
      <div className="sidebar-drag" data-tauri-drag-region>
        {onHide && <SidebarToggle open={!peek} overlay={peek} onToggle={onHide} />}
      </div>
      {showFind && (
        <div className="side-find">
          <Icon name="search" size={13} />
          <input
            ref={findRef}
            type="text"
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setCursor(0);
            }}
            onKeyDown={onFindKey}
            onBlur={() => !query && setFindAsked(false)}
            placeholder="Find connection"
            aria-label="Find a connection"
            role="combobox"
            aria-expanded={searching}
            aria-controls="side-find-results"
            aria-activedescendant={searching && found[cursor] ? `side-find-${found[cursor].p.id}` : undefined}
            spellCheck={false}
            autoCorrect="off"
            autoCapitalize="off"
          />
          {query ? (
            <button
              type="button"
              className="icon-btn side-find-clear"
              onClick={() => {
                setQuery("");
                findRef.current?.focus();
              }}
              title="Clear (Esc)"
              aria-label="Clear"
            >
              <Icon name="x" size={11} />
            </button>
          ) : (
            <kbd className="side-find-key" aria-hidden="true">
              {keys("⌥⌘F")}
            </kbd>
          )}
        </div>
      )}
      {pickedProfiles.length > 0 && (
        <div className="side-picked" role="toolbar" aria-label="Selected connections">
          <span className="side-picked-n" title="Space picks or lets go of the focused connection. Esc clears.">{pickedProfiles.length} selected</span>
          <button
            type="button"
            className="btn btn-sm"
            onClick={(e) => {
              const r = e.currentTarget.getBoundingClientRect();
              onMoveMenu?.(pickedProfiles.map((p) => p.id), Math.round(r.left), Math.round(r.bottom + 2));
            }}
          >
            Move to group…
          </button>
          <button type="button" className="btn btn-sm" onClick={() => onTogglePin?.(pickedProfiles.map((p) => p.id))}>
            {pickedProfiles.every((p) => p.pinned) ? "Unpin" : "Pin"}
          </button>
          <button type="button" className="icon-btn" onClick={onClearPicks} title="Clear selection (Esc)" aria-label="Clear selection">
            <Icon name="x" size={12} />
          </button>
        </div>
      )}
      <div className="sidebar-scroll" ref={scrollRef}>
        {searching ? (
          <FindResults
            found={found}
            query={query}
            cursor={cursor}
            activeId={activeId}
            builtIn={builtIn}
            onHover={setCursor}
            onOpen={openFound}
            onConnectionMenu={onConnectionMenu}
          />
        ) : (
          <>
        {projects && (
          <SideNavSection className="proj-list" title="Projects" count={sortedProjects.length || undefined} section="projects" side={side} onSort={sortMenu}>
            {sortedProjects.map((pr) => {
              const shut = projectsShut.has(pr.id);
              const openOnes = pr.workspaces.filter((w) => w.open).length;
              return (
                <SideGroup
                  key={`p:${pr.id}`}
                  name={pr.name}
                  bodyClass="proj-body"
                  row={{
                    level: 1,
                    className: "proj-row",
                    flags: { active: pr.active },
                    fold: { open: !shut, toggle: () => foldProject(pr.id), caretTitle: shut ? `Show what is in ${pr.name}` : `Fold ${pr.name} shut` },
                    // a click shows the project (its tabs come up) and what is in it; on the one showing, it folds
                    onClick: () => {
                      if (pr.active) return foldProject(pr.id);
                      onOpenProject?.(pr.id);
                      if (shut) foldProject(pr.id);
                    },
                    menu: onProjectMenu && ((x, y) => onProjectMenu(pr.id, x, y)),
                    title: `${pr.active ? "Showing" : "Show"} ${pr.name}: ${pr.workspaces.length === 1 ? "1 workspace" : `${pr.workspaces.length} workspaces`}${openOnes ? ` (${openOnes} open)` : ""}, ${pr.places.length === 1 ? "1 place" : `${pr.places.length} places`}`,
                    lead: (
                      <span className={`proj-lead ${pr.color ? "" : "plain"}`} style={pr.color ? { color: pr.color } : undefined}>
                        <span className="proj-dot" />
                      </span>
                    ),
                    label: pr.name,
                    marks: shut && openOnes > 0 ? <span className="ws-row-open" aria-label={`${openOnes} open`} /> : undefined,
                  }}
                >
                  {pr.workspaces.map(workspaceRow)}
                  {pr.places.length > 0 && <div className={`proj-places ${pr.workspaces.length ? "after" : ""}`}>{pr.places.map((f) => placeRow(pr, f))}</div>}
                  {!pr.workspaces.length && !pr.places.length && <p className="side-note">Nothing in it yet. Right-click it to add a workspace or the folder on screen.</p>}
                </SideGroup>
              );
            })}
            {onNewProject && <SideRow as="button" level={1} flags={{ link: true }} onClick={onNewProject} lead={<Icon name="plus" size={16} />} label="New project" />}
          </SideNavSection>
        )}
        {sortedWorkspaces.length > 0 && (
          <SideNavSection className="ws-list" title={projects?.length ? "No project" : "Workspaces"} section="workspaces" side={side} onSort={sortMenu}>
            {sortedWorkspaces.map(workspaceRow)}
          </SideNavSection>
        )}
        {sortedFavorites.length > 0 && (
          <SideNavSection className="fav-list" title="Favorites" section="favorites" side={side} onSort={sortMenu}>
            {sortedFavorites.map((f) => {
              const p = profiles.find((x) => x.id === f.profileId);
              // a server's one root ("") is the connection itself: no second name for it
              const where = [p?.name ?? "Removed connection", ...(f.bucket === "" ? [] : [rootLabel(f.profileId, f.bucket)]), ...f.prefix.split("/").filter(Boolean)].join(" › ");
              const open = () => p && onOpenFavorite?.(f);
              const key = `f:${f.profileId}|${f.bucket}|${f.prefix}`;
              const local = !!p && isDevice(p);
              return (
                <SideRow
                  key={key}
                  level={2}
                  className="fav-row"
                  flags={{ accent: true, dim: !p, chosen: chosenId === key && !paneEmpty && !local }}
                  {...placeActions(choice, key, open, false, local)}
                  aria-disabled={!p || undefined}
                  title={p ? where : `${where}. The connection for this favorite was removed.`}
                  lead={<Icon name={f.prefix ? "folder" : rootIcon(f.profileId, f.bucket)} size={16} />}
                  label={f.name}
                  marks={
                    onRemoveFavorite && (
                      <button
                        className="icon-btn side-hide"
                        onClick={(e) => {
                          e.stopPropagation();
                          onRemoveFavorite(f);
                        }}
                        onKeyDown={(e) => e.stopPropagation()}
                        title="Remove from favorites"
                        aria-label={`Remove ${f.name} from favorites`}
                      >
                        <Icon name="x" size={12} />
                      </button>
                    )
                  }
                />
              );
            })}
          </SideNavSection>
        )}
        {device && (
          <SideNavSection
            className="device-list"
            title={device.name}
            section="device"
            side={side}
            onSort={sortMenu}
            onContextMenu={onConnectionMenu && ((x, y) => onConnectionMenu(device, x, y))}
          >
            <DeviceRoots
              p={device}
              roots={deviceRoots}
              list={deviceList}
              active={device.id === activeId}
              bucket={bucket}
              hidden={hiddenBuckets[device.id]}
              revealing={showHidden.has(device.id)}
              onReveal={() =>
                setShowHidden((cur) => {
                  const next = new Set(cur);
                  if (!next.delete(device.id)) next.add(device.id);
                  return next;
                })
              }
              rootLabel={rootLabel}
              onSelectBucket={onSelectBucket}
              onBucketMenu={onBucketMenu}
              mounts={mounts}
              onDriveMenu={onDriveMenu}
              choice={choice}
            />
          </SideNavSection>
        )}
        {slim && (
          <SideNavSection className="loose-list" title="Connections" section="connections" side={side} onSort={connMenu}>
            {short.map(renderConnection)}
            {allRow}
          </SideNavSection>
        )}
        {!slim && (tree.groups.length > 0 || layout.sections.length > 0) && (
          <SideNavSection className="groups-list" title="Groups" count={tree.groups.length} section="groups" side={side} onSort={connMenu}>
            {layout.sections.map((s) => (
              <KindSectionRow key={s.key} section={s} ctx={ctxFor(s.key)} onMenu={onSectionMenu} renderConnection={renderConnection} />
            ))}
            {tree.groups.map((g) => (
              <GroupRow key={g.path} node={g} depth={0} ctx={topCtx} renderConnection={renderConnection} />
            ))}
          </SideNavSection>
        )}
        {!slim && (loose.length > 0 || tree.groups.length > 0) && (
          <SideNavSection
            className="loose-list"
            title="Connections"
            count={many ? loose.length : undefined}
            section="connections"
            side={side}
            onSort={connMenu}
            // dropping connections on this heading takes them out of their group
            dropOver={drag.over === ""}
            drop={!!onMoveToGroup}
          >
            {loose.map(renderConnection)}
            {!loose.length && <p className="side-note">Every connection is in a group.</p>}
            {allRow}
          </SideNavSection>
        )}
          </>
        )}
      </div>
      <div className="side-foot">
        <button className="side-item" onClick={onNewProfile}>
          <Icon name="plus" size={15} />
          <span className="side-label">New connection</span>
        </button>
        {onOpenManager && (
          <button className="icon-btn" onClick={onOpenManager} title={keys("All connections (⇧⌘O)")} aria-label="All connections">
            <Icon name="server" size={15} />
          </button>
        )}
        {onTerminal && (
          <button className="icon-btn" onClick={onTerminal} title="Terminal on this computer" aria-label="Terminal on this computer">
            <Icon name="terminal" size={15} />
          </button>
        )}
        <button
          className={`icon-btn sync-ind ${syncState ?? "none"}`}
          onClick={onOpenSync}
          title={syncState ? SYNC_LABEL[syncState] : "Folder sync"}
          aria-label={syncState ? SYNC_LABEL[syncState] : "Folder sync"}
        >
          <Icon name="sync" size={15} />
        </button>
        <button className="icon-btn" onClick={onOpenSettings} title={keys("Settings (⌘,)")} aria-label="Settings">
          <Icon name="settings" size={16} />
        </button>
      </div>
    </aside>
  );
}

/** This computer's folders (Home, Desktop…) as a section's rows: a click opens one. */
function DeviceRoots({
  p,
  roots,
  list,
  active,
  bucket,
  hidden: hiddenList,
  revealing: revealAsked,
  onReveal,
  rootLabel,
  onSelectBucket,
  onBucketMenu,
  mounts = [],
  onDriveMenu,
  choice,
}: {
  choice: Choice;
  p: Profile;
  roots: string[];
  list: BucketList | undefined;
  active: boolean;
  bucket: string | null;
  hidden: string[] | undefined;
  revealing: boolean;
  onReveal: () => void;
  rootLabel: (profileId: string, root: string) => string;
  onSelectBucket: (p: Profile, b: string) => void;
  onBucketMenu?(p: Profile, bucket: string, x: number, y: number): void;
  mounts?: MountInfo[];
  onDriveMenu?(m: MountInfo, x: number, y: number): void;
}) {
  const hidden = new Set(hiddenList ?? []);
  const hiddenHere = roots.filter((b) => hidden.has(b));
  const revealing = revealAsked && hiddenHere.length > 0;
  const ico = rootIcon(p.id);
  return (
    <>
      {roots.map((b) => {
        const here = active && b === bucket;
        const isHidden = hidden.has(b);
        if (isHidden && !revealing && !here) return null;
        const key = `b:${p.id}|${b}`;
        return (
          <SideRow
            key={b}
            level={2}
            className="bucket-row device-row"
            flags={{ selected: here, dim: isHidden }}
            {...placeActions(choice, key, () => onSelectBucket(p, b), here, true)}
            aria-current={here}
            data-drop-bucket={b}
            data-drop-profile={p.id}
            title={b}
            menu={onBucketMenu && ((x, y) => onBucketMenu(p, b, x, y))}
            lead={<Icon name={ico} size={16} />}
            label={rootLabel(p.id, b)}
            marks={<DriveBadge m={findMount(mounts, p.id, b, "")} onMenu={onDriveMenu} />}
          />
        );
      })}
      {hiddenHere.length > 0 && <RevealRow n={hiddenHere.length} revealing={revealing} onReveal={onReveal} />}
      {list?.loading && !roots.length && <p className="side-note">Loading…</p>}
      {list?.note && <p className="side-note">{list.note}</p>}
    </>
  );
}

/**
 * One connection in the sidebar. A server (one root) is a place like a bucket: a click marks it
 * (a click alone never replaces what the pane shows), a double click, ↵ or
 * the menu's Open opens it, and into an empty pane a click opens at once. One with buckets (or drives) never
 * opens itself: its row folds open on them, and each bucket row opens that bucket.
 */
function SidebarConnection({
  p,
  active,
  open,
  list,
  bucket,
  hidden: hiddenList,
  revealing: revealAsked,
  onReveal,
  own,
  authNeeded,
  rootLabel,
  onFold,
  onSelectBucket,
  onOpenBucketByName,
  onNewBucket,
  onReconnect,
  onSignInAgain,
  onConnectionMenu,
  onBucketMenu,
  mounts = [],
  onDriveMenu,
  picked = false,
  pickMode = false,
  onPick,
  dragProps,
  choice,
}: {
  p: Profile;
  active: boolean;
  open: boolean;
  list: BucketList | undefined;
  bucket: string | null;
  hidden: string[] | undefined;
  revealing: boolean;
  onReveal: () => void;
  own: boolean;
  authNeeded: boolean;
  rootLabel: (profileId: string, root: string) => string;
  /** folds it open or shut on its buckets */
  onFold: (p: Profile) => void;
  onSelectBucket: (p: Profile, b: string) => void;
  onOpenBucketByName: (p: Profile) => void;
  onNewBucket: (p: Profile) => void;
  onReconnect: (p: Profile) => void;
  onSignInAgain?: (p: Profile) => void;
  onConnectionMenu?(p: Profile, x: number, y: number): void;
  onBucketMenu?(p: Profile, bucket: string, x: number, y: number): void;
  mounts?: MountInfo[];
  onDriveMenu?(m: MountInfo, x: number, y: number): void;
  /** picked to organize with others (⌘-click) */
  picked?: boolean;
  /** some connection is picked: a click picks this one too */
  pickMode?: boolean;
  onPick?(p: Profile): void;
  /** the row's drag handlers (useConnectionDrag) */
  dragProps?: React.HTMLAttributes<HTMLDivElement>;
  /** clicked once: marked (a click alone doesn't replace what the pane shows) */
  choice?: Choice;
}) {
  const paneEmpty = choice?.paneEmpty ?? false;
  const chosen = choice?.chosen === `c:${p.id}`;
  const caps = useCaps(p.id);
  const mode = rootsMode(p, caps);
  const single = mode === "single";
  const hidden = new Set(hiddenList ?? []);
  const hiddenHere = (list?.names ?? []).filter((b) => hidden.has(b));
  const revealing = revealAsked && hiddenHere.length > 0;
  // making buckets is Kybl Storage's (and whatever else says so); opening one by name is S3's
  const canCreate = caps ? caps.createRoot : p.provider === KYBL;
  const canOpenByName = !own && mode === "buckets" && !canCreate;
  const here = active && single && bucket === "";
  // already what the pane shows: opening it again would only reload it
  // a server (one root) opens like a place; one with buckets only folds: which bucket to open is
  // the bucket row's to say
  const open_ = () => onSelectBucket(p, "");
  const asks = single && !!choice && !paneEmpty && !here;
  // ⌘/Ctrl-click (or any click while some are picked) picks the connection instead of opening it
  const click = (e: React.MouseEvent) => {
    if (onPick && !own && (e.metaKey || e.ctrlKey || e.shiftKey || pickMode)) return onPick(p);
    if (!single) return e.detail < 2 ? onFold(p) : undefined;
    if (here) return;
    if (e.detail > 1 || !asks) return open_();
    choice!.choose(`c:${p.id}`);
  };
  // the error a server gave, as a dot with the message on hover (the pane says it in full)
  const trouble = single && active && list?.note && !list.names.length ? list.note : null;
  const rootIco = rootIcon(p.id);
  // buckets and the like, after the hidden ones' row: notes, then "New bucket" / "Open bucket by name"
  const buckets = (
    <>
      {list?.names.map((b) => {
        const here = active && b === bucket;
        const isHidden = hidden.has(b);
        // the bucket on screen stays listed even when hidden, so you can see where you are
        if (isHidden && !revealing && !here) return null;
        const key = `b:${p.id}|${b}`;
        const openIt = () => onSelectBucket(p, b);
        return (
          <SideRow
            key={b}
            level={2}
            className="bucket-row"
            flags={{ selected: here, dim: isHidden, chosen: !!choice && choice.chosen === key && !paneEmpty && !here }}
            {...(choice ? placeActions(choice, key, openIt, here) : { onClick: openIt, onKeyDown: onActivate(openIt) })}
            aria-current={here}
            // the list's drag (useItemDrag) drops items here: at the bucket's top level
            data-drop-bucket={b}
            data-drop-profile={p.id}
            menu={onBucketMenu && ((x, y) => onBucketMenu(p, b, x, y))}
            lead={<Icon name={rootIco} size={16} />}
            label={rootLabel(p.id, b)}
            labelTitle={own ? b : undefined}
            marks={<DriveBadge m={findMount(mounts, p.id, b, "")} onMenu={onDriveMenu} />}
          />
        );
      })}
      {hiddenHere.length > 0 && <RevealRow n={hiddenHere.length} revealing={revealing} onReveal={onReveal} />}
      {list?.loading && !list.names.length && <p className="side-note">{own || mode === "drives" ? "Loading…" : "Loading buckets…"}</p>}
      {list?.note && (
        <p className="side-note">
          {list.note}
          {list.reconnect && (
            <>
              {" "}
              <button className="link-btn" onClick={() => onReconnect(p)}>
                Connect again
              </button>
            </>
          )}
        </p>
      )}
      {canCreate ? (
        <SideRow as="button" level={2} flags={{ link: true }} onClick={() => onNewBucket(p)} lead={<Icon name="plus" size={16} />} label="New bucket" />
      ) : (
        canOpenByName && <SideRow as="button" level={2} flags={{ link: true }} onClick={() => onOpenBucketByName(p)} lead={<Icon name="plus" size={16} />} label="Open bucket by name" />
      )}
    </>
  );
  const row = {
    level: 1 as const,
    className: single ? "conn single" : "conn",
    flags: { active: active && !single, selected: here, picked, chosen: chosen && asks },
    ...dragProps,
    onClick: click,
    // Space picks (or lets go of) this connection while any are picked; Enter still opens it
    onKeyDown: (e: React.KeyboardEvent) => {
      if (pickMode && onPick && !own && e.key === " " && e.target === e.currentTarget) {
        e.preventDefault();
        return onPick(p);
      }
      if (!single && e.target === e.currentTarget && (e.key === "ArrowRight" ? !open : e.key === "ArrowLeft" && open)) {
        e.preventDefault();
        return onFold(p);
      }
      onActivate(() => (single ? !here && open_() : onFold(p)))(e);
    },
    "aria-current": here || undefined,
    "aria-label": p.name,
    title: trouble ?? (own ? undefined : addressOf(p) + (asks ? " · double-click to open" : "")),
    "data-conn-row": p.id,
    menu: onConnectionMenu && ((x: number, y: number) => onConnectionMenu(p, x, y)),
    // a server's one root takes dropped items at its top level, like a bucket row
    ...(single ? { "data-drop-bucket": "", "data-drop-profile": p.id } : {}),
    lead: <ConnBadge p={p} own={own} />,
    label: p.name,
    labelTitle: p.cloud?.accountEmail && p.cloud.accountEmail !== p.name ? `${p.name} · ${p.cloud.accountEmail}` : undefined,
    marks: (
      <>
        {p.pinned && <Icon name="pin" size={11} className="pin-mark" />}
        {/* before the marks after it, so they stay put when it appears */}
        <DriveBadge m={findMount(mounts, p.id, "", "")} onMenu={onDriveMenu} />
        {p.kind === "sftp" && <TunnelBadge p={p} />}
        {/* an icon, not a word: the sidebar is narrow and the name must stay readable */}
        {authNeeded && onSignInAgain && (
          <button
            className="auth-badge icon"
            onClick={(e) => {
              e.stopPropagation();
              onSignInAgain(p);
            }}
            onKeyDown={(e) => e.stopPropagation()}
            title="Kybl's access to this account ended. Sign in again"
            aria-label={`Sign in to ${p.name} again`}
          >
            <Icon name="alert" size={12} />
          </button>
        )}
        {trouble && <span className="side-trouble" role="img" aria-label={`Couldn't connect: ${trouble}`} />}
      </>
    ),
  };
  if (single) return <SideRow {...row} />;
  return (
    <SideGroup name={p.name} bodyClass="bucket-list" row={{ ...row, fold: { open, toggle: () => onFold(p), caretTitle: open ? "Fold shut" : "Show its buckets" } }}>
      {buckets}
    </SideGroup>
  );
}

/** "2 hidden" under a connection (or This Mac): shows its hidden places, to bring some back */
function RevealRow({ n, revealing, onReveal }: { n: number; revealing: boolean; onReveal: () => void }) {
  return <SideRow as="button" level={2} flags={{ link: true }} onClick={onReveal} lead={<Icon name={revealing ? "eye-off" : "eye"} size={16} />} label={revealing ? "Done choosing" : `${n} hidden`} />;
}

/** the sidebar's show/hide button, just right of the window controls, folded or not */
export function SidebarToggle({ open, overlay, onToggle }: { open: boolean; overlay?: boolean; onToggle: () => void }) {
  return (
    <button
      type="button"
      className={`icon-btn side-toggle ${open || overlay ? "" : "folded"}`}
      onClick={onToggle}
      title={keys(`${open ? "Collapse" : "Expand"} sidebar (⌥⌘S)`)}
      aria-label={open ? "Collapse sidebar" : "Expand sidebar"}
      aria-expanded={open}
    >
      <Icon name="sidebar" size={17} />
    </button>
  );
}
