/**
 * The actions of one pane as menus and commands: the context menus of items and of empty
 * space, the toolbar's "…" menu, share links, Move to…, Go to folder, favorites, and the command
 * ids the keyboard and the menu bar run (see desktop/useShortcuts).
 */
import { keys } from "../../ui/lib/osText";
import { asExport } from "../../connections/lib/native";
import { createElement, useEffect, useRef } from "react";
import { registerCommands, type PaletteCommand } from "../../palette/lib/commands";
import { api, errMessage } from "../../core/api";
import { peekSyncMappings, reloadSync, syncApi, type SyncMapping } from "../../sync/sync";
import { deviceName } from "../../jobs/components/LocationPicker";
import { baseName, parentPrefix } from "../../core/format";
import { destLabel, entryParent } from "../../transfers/lib/moving";
import { expiryLabel, type Favorite } from "../../settings/settings";
import { tidyMenu } from "../../desktop/lib/menus";
import { openInItems } from "../../desktop/lib/openWith";
import { OS, trashName } from "../../core/osNames";
import { runChoices } from "../../desktop/lib/runAs";
import { canTerminal, terminalShell } from "../../terminal/api";
import { parseLocation } from "../../desktop/lib/paths";
import { addressKind, goToText, isAbsolutePath, itemAddress, openNote, resolveLocalPath } from "../../connections/lib/itemText";
import { GoToDialog } from "../../desktop/components/GoToDialog";
import { SyncThisFolder } from "../../desktop/components/SyncThisFolder";
import { MountDialog } from "../../mount/MountDialog";
import { driveItems } from "../../mount/driveMenu";
import { findMount, useMounts } from "../../mount/useMounts";
import { MoveDialog } from "../../desktop/components/MoveDialog";
import type { MenuItem } from "../../ui/components/Dialogs";
import { bringInItems } from "../lib/bringIn";
import type { Entry } from "../../core/types";
import { itemClipboard } from "../../desktop/lib/clipboard";
import { actionCommandMap, actionsMenu, type ActionContext } from "../../actions/lib/customActions";
import { serverActions } from "../../perms/serverActions";
import { mirrorItems, placeEnd } from "../../mirror";
import type { PaneCore, PaneEnv } from "./usePane";
import { isArchiveName } from "../../archive/archive";
import { readOnlyMenu } from "../../archive/archiveOps";
import { canDiff, notePanePick, openDiff, otherPanePick } from "../../viewers/lib/diff";

/** localStorage: the first "Keep on this device" explained what two-way sync means */
const KEEP_EXPLAINED = "kybl.keepExplained";

export function useEntryActions(pane: PaneCore, env: PaneEnv) {
  const { profile, bucket, prefix, ent, sel, ops, relBase } = pane;
  const { search, entries } = ent;
  const { selected, selectedEntries } = sel;
  const { settings, dialogs, conns } = env;
  const { toast } = dialogs;
  // what this connection can do: actions it can't take stay out of the menus
  const { caps } = pane;
  // an archive opened like a folder: read-only, so nothing that writes shows up
  const ro = pane.archive.inArchive ? readOnlyMenu : <T,>(m: T[]) => m;
  // "Compare with…" in another pane needs to know the one file selected here
  const pick = selectedEntries.length === 1 && selectedEntries[0].kind === "file" && profile && bucket != null ? selectedEntries[0] : null;
  notePanePick(pane.id, pick && profile && bucket != null ? { profileId: profile.id, bucket, key: pick.key, name: pick.name, size: pick.size, modified: pick.modified, where: pane.bucketLabel ?? bucket } : null);
  useEffect(() => () => notePanePick(pane.id, null), [pane.id]);
  // ⌘K: Compress, Extract, Compare files for the active pane's selection
  const paletteRef = useRef<() => PaletteCommand[]>(() => []);
  paletteRef.current = () => {
    if (!profile || bucket == null || document.querySelector("[data-active-pane]")?.getAttribute("data-pane") !== pane.id) return [];
    const list = selectedEntries;
    const archives = list.filter((x) => x.kind === "file" && isArchiveName(x.name));
    const inside = pane.archive.inArchive;
    const none = !list.length && "Select files first";
    const compare = compareFor(list);
    return [
      { id: "files:compress", title: "Compress to .zip", group: "Files", keywords: "zip archive", icon: "archive", disabled: none || (inside && "Archives open read-only") || (!!search && "Not in search results"), run: () => pane.archive.compress(list) },
      {
        id: "files:extract",
        title: "Extract here",
        group: "Files",
        keywords: "unzip untar archive",
        icon: "archive",
        disabled: inside ? none : archives.length !== list.length || !list.length ? "Select .zip, .tar or .tar.gz files" : false,
        run: () => (inside ? pane.archive.extractEntries(list) : pane.archive.extractFiles(archives)),
      },
      { id: "files:compare", title: compare?.title ?? "Compare files", group: "Files", keywords: "diff", icon: "compare", disabled: !compare && "Select two text files (here, or one in each pane)", run: () => compare?.run() },
    ];
  };
  useEffect(() => registerCommands(`files:${pane.id}`, () => paletteRef.current()), [pane.id]);
  // drives: a folder that is one offers Show in Finder / Eject instead of "Mount as drive…"
  const { mounts } = useMounts();
  const canShare = caps?.share !== "none";
  // servers: permissions and links (src/perms)
  const server = serverActions(pane, env);
  const isS3 = !profile?.kind || profile.kind === "s3";
  /** this computer's own disk: no folder sync (it is the local side), hidden files to toggle */
  const onDisk = !!caps?.localPaths;
  const toggleHidden = () => {
    if (!onDisk) return;
    // this pane only: the other one keeps showing (or hiding) them
    const show = !pane.showHidden;
    pane.setShowHidden(show);
    toast("info", show ? "Showing hidden files" : "Hiding hidden files");
  };

  /** Enter / ⌘O / ⌘↓: a folder opens in the list; files open in their apps (a few at most). */
  const openSelection = (list: Entry[] = selectedEntries) => {
    if (list.length === 1 && list[0].kind === "folder") return pane.navigate(list[0].key);
    if (list.length === 1 && isArchiveName(list[0].name)) return void pane.archive.open(list[0]);
    const files = list.filter((e) => e.kind === "file");
    // folders in a selection of several are left (one opens at a time): said, never silently
    const note = openNote(files.length, list.length - files.length);
    if (note) toast("info", note);
    if (!files.length) return;
    // one document opens in the app's editor; several go to their own apps
    if (files.length === 1 && env.openDocument?.(files[0])) return;
    // one question about the programs among them, for all of them
    void ops.openFiles(files.slice(0, 10));
  };

  const doSearch = (q: string) => {
    if (pane.here) void ent.sr.run(pane.here, q);
    sel.setSelected(new Set());
  };
  const clearSearch = () => {
    ent.sr.clear();
    ent.setQuery("");
  };

  const copyText = async (text: string, what: string) => {
    try {
      await navigator.clipboard.writeText(text);
      toast("success", `${what} copied`);
    } catch {
      toast("error", "Could not access the clipboard");
    }
  };

  const copyLink = async (entry: Entry, secs: number) => {
    if (!profile || bucket == null) return;
    try {
      const url = await api.presign(profile.id, bucket, entry.key, secs);
      await navigator.clipboard.writeText(url);
      const n = secs >= 86400 ? Math.round(secs / 86400) : Math.round(secs / 3600);
      const label = `${n} ${secs >= 86400 ? "day" : "hour"}${n === 1 ? "" : "s"}`;
      toast("success", `Link copied. It expires in ${label}`);
    } catch (e) {
      toast("error", errMessage(e));
    }
  };

  const askMove = (list: Entry[], mode: "move" | "copy" = "move") => {
    if (!list.length || !profile || bucket == null) return;
    const startPrefix = search ? entryParent(list[0]) : prefix;
    const pid = profile.id;
    const roots = conns.bucketsBy[pid]?.names ?? [bucket];
    // one picker for every destination: a tree of all connections, opened at this folder; folders
    // this connection reaches are copied or moved on the spot, anywhere else becomes a job
    if (env.openMigration) {
      env.openMigration(
        { profileId: pid, root: bucket, items: list.map((e) => ({ path: e.key, isDir: e.kind === "folder", size: e.kind === "folder" ? undefined : e.size })) },
        mode,
        { profileId: pid, root: bucket, dir: startPrefix },
        { roots: roots.includes(bucket) ? roots : [...roots, bucket], run: (dest, m) => ops.relocate(list, dest.dir, m, { destBucket: dest.root }) },
      );
      return;
    }
    dialogs.show((close) =>
      createElement(MoveDialog, {
        profileId: pid,
        bucket,
        buckets: conns.bucketsBy[pid]?.names,
        items: list,
        initialMode: mode,
        startPrefix,
        onSubmit: (dest, m, destBucket) => ops.relocate(list, dest, m, { destBucket }),
        onClose: close,
      }),
    );
  };

  const addr = addressKind({ roots: caps?.roots, localPaths: caps?.localPaths, kind: profile?.kind });
  /** "Copy path": where the items are, as text (full path on this computer, path in the root elsewhere). S3 has its URI item instead. */
  const copyPathOf = (keysList: string[]) => {
    if (bucket == null) return;
    const label = caps?.roots === "drives" ? (pane.bucketLabel ?? undefined) : undefined;
    void copyText(keysList.map((k) => itemAddress(addr, bucket, k, label)).join("\n"), keysList.length > 1 ? "Paths" : "Path");
  };
  const whereRef = useRef("");
  whereRef.current = `${profile?.id}\u0000${bucket}\u0000${prefix}`;
  /** what Go to folder starts with and says, for this kind of connection */
  const goTo = goToText(addr, bucket ?? "", prefix, pane.bucketLabel ?? bucket ?? "");
  /** Go to folder: a path in this bucket, `bucket/path` or an s3:// address; on this computer a full path. */
  const goToPath = async (input: string) => {
    if (!profile) return;
    // where the pane was when asked: a slow check must not pull it back after the user moved on
    const asked = `${profile.id}\u0000${bucket}\u0000${prefix}`;
    const stillHere = () => whereRef.current === asked;
    const names = conns.bucketsBy[profile.id]?.names ?? [];
    let loc = parseLocation(input, names);
    if (addr === "local" && isAbsolutePath(input)) {
      const at = resolveLocalPath(input, names.length ? names : bucket ? [bucket] : []);
      if (!at) return void toast("error", "That path isn’t in any folder Kybl can open.");
      loc = { bucket: at.root, prefix: at.prefix };
    }
    const b = loc?.bucket ?? bucket;
    // "" is a real root: a server's (or a single container's) one root
    if (!loc || b == null) return;
    if (loc.bucket != null && loc.bucket !== bucket) pane.rememberAfterListing.current = { profileId: profile.id, bucket: loc.bucket };
    let pre = loc.prefix;
    if (pre && !pre.endsWith("/")) {
      // the path of a file opens its folder with the file selected
      try {
        const r = await api.existing(profile.id, b, [pre], [`${pre}/`]);
        if (!stillHere()) return;
        if (!r.prefixes.length && r.keys.length) return pane.go(profile, b, parentPrefix(pre), { selectKey: pre });
      } catch {
        /* treat it as a folder */
      }
      if (!stillHere()) return;
      pre += "/";
    }
    pane.go(profile, b, pre);
  };
  const askGoTo = () => {
    if (bucket == null) return;
    // the pane's own path bar turns into a text field; the dialog only when it isn't on screen
    const bar = pane.searchInput.current?.closest(".chrome")?.querySelector(".crumbs.can-edit");
    if (bar) {
      bar.dispatchEvent(new Event("kybl-edit-path"));
      return;
    }
    dialogs.show((close) => createElement(GoToDialog, { ...goTo, onGo: goToPath, onClose: close }));
  };
  /** "Keep on this device": a two-way synced copy in ~/Kybl/…, opened in Finder when ready */
  const keepOffline = async (pre: string) => {
    if (!profile || bucket == null) return;
    const name = destLabel(pre, bucket, profile.id);
    const show = (m: SyncMapping) => ({ label: "Show", run: () => void api.revealLocal(m.localPath).catch(() => {}) });
    const kept = keptMapping(pre);
    if (kept) return void toast("info", `Already kept on this device: “${name}”.`, show(kept));
    try {
      const m = await syncApi.keepOffline(profile.id, bucket, pre);
      void reloadSync();
      // the first time, say what two-way means (deleting on this device deletes online too)
      let first = false;
      try {
        first = !localStorage.getItem(KEEP_EXPLAINED);
        localStorage.setItem(KEEP_EXPLAINED, "1");
      } catch {
        /* storage off: say it every time */
        first = true;
      }
      toast(
        "success",
        `Keeping “${name}” on this device. ` + (first ? "Changes sync both ways: deleting it here deletes it online too." : "The first sync starts in a moment."),
        show(m),
      );
    } catch (err) {
      toast("error", errMessage(err));
    }
  };
  /** The two-way mapping that keeps this folder of the bucket on screen on this device, if any. */
  const keptMapping = (pre: string) =>
    profile && bucket != null ? peekSyncMappings().find((m) => m.direction === "twoway" && m.profileId === profile.id && m.bucket === bucket && m.prefix === pre) : undefined;
  /** "Kept on this device" (ticked) stops keeping it, after asking; the copy on disk stays. */
  const stopKeeping = async (m: SyncMapping, pre: string) => {
    if (!profile || bucket == null) return;
    const name = destLabel(pre, bucket, profile.id);
    const device = deviceName().replace(/^This /, "this ");
    const ok = await dialogs.confirm({
      title: `Stop keeping “${name}” on this device?`,
      label: "Stop keeping",
      message: createElement("p", null, `The copy on ${device} stays; it just stops syncing.`),
    });
    if (!ok) return;
    try {
      await syncApi.remove(m.id);
      await reloadSync();
      toast("success", `“${name}” is no longer kept on this device.`, { label: "Show", run: () => void api.revealLocal(m.localPath).catch(() => {}) });
    } catch (err) {
      toast("error", errMessage(err));
    }
  };
  const keepItem = (pre: string): MenuItem => {
    const kept = keptMapping(pre);
    return kept
      ? { type: "item", label: "Kept on this device", icon: "download", checked: true, onClick: () => void stopKeeping(kept, pre) }
      : { type: "item", label: "Keep on this device", icon: "download", onClick: () => void keepOffline(pre) };
  };

  /** "Mount as drive…": the folder (or the whole bucket) in Finder through a local WebDAV drive */
  const askMount = (pre: string) => {
    if (!profile || bucket == null) return;
    const [p, b] = [profile, bucket];
    dialogs.show((close) => createElement(MountDialog, { profileId: p.id, connection: p.name, bucket: b, prefix: pre, onClose: close, onToast: (k, t) => toast(k, t), onOpenSettings: env.openDriveSettings }));
  };

  /** "Mount as drive…" for a folder, or once it's a drive: Show in Finder, Eject */
  const driveFor = (pre: string): MenuItem[] =>
    !profile || bucket == null
      ? []
      : driveItems(findMount(mounts, profile.id, bucket, pre), { ask: () => askMount(pre), toast: (k, t) => toast(k, t), openSettings: env.openDriveSettings });

  const askSync = (pre: string) => {
    if (!profile || bucket == null) return;
    const [pid, b] = [profile.id, bucket];
    dialogs.show((close) =>
      createElement(SyncThisFolder, {
        profiles: env.profiles,
        profileId: pid,
        bucket: b,
        prefix: pre,
        onDone: () => toast("success", "Folder added. The first sync starts in a moment."),
        onClose: close,
      }),
    );
  };

  /** "Copy to another connection…": a background job to any connection or this computer. */
  const migrate = (list: Entry[], mode: "copy" | "move") => {
    if (!profile || bucket == null || !list.length || !env.openMigration) return;
    env.openMigration(
      {
        profileId: profile.id,
        root: bucket,
        items: list.map((e) => ({ path: e.key, isDir: e.kind === "folder", size: e.kind === "folder" ? undefined : e.size })),
      },
      mode,
    );
  };
  /** The folder on screen, or the whole root at its top, to another connection. */
  const migrateHere = () => {
    if (!profile || bucket == null || !env.openMigration) return;
    env.openMigration({ profileId: profile.id, root: bucket, items: [{ path: prefix, isDir: true }] }, "copy");
  };

  /** "Mirror to…" and the saved mirrors from this folder (src/mirror) */
  const mirrorFor = (dir: string) => mirrorItems(placeEnd(profile, bucket, dir, pane.bucketLabel), dialogs, () => env.showActivity());

  // ------------------------------------------------------------ favorites
  const favoriteOf = (pid: string, b: string, pre: string) => settings.favorites.find((f) => f.profileId === pid && f.bucket === b && f.prefix === pre);
  const removeFavorite = (f: Favorite) =>
    env.updateSettings({ favorites: settings.favorites.filter((x) => !(x.profileId === f.profileId && x.bucket === f.bucket && x.prefix === f.prefix)) });
  const toggleFavorite = (b: string, pre: string) => {
    if (!profile) return;
    const have = favoriteOf(profile.id, b, pre);
    if (have) {
      removeFavorite(have);
      return;
    }
    const name = pre ? baseName(pre) : (env.rootLabel?.(profile.id, b) ?? b);
    env.updateSettings({ favorites: [...settings.favorites, { profileId: profile.id, bucket: b, prefix: pre, name }] });
    toast("success", `Added “${name}” to favorites`);
  };
  const favoriteItem = (b: string, pre: string): MenuItem => ({
    type: "item",
    label: profile && favoriteOf(profile.id, b, pre) ? "Remove from favorites" : "Add to favorites",
    icon: "star",
    onClick: () => toggleFavorite(b, pre),
  });

  // custom actions (Settings → Actions): "Actions ▸" and their shortcuts
  const actionCtx: ActionContext = {
    profile,
    bucket,
    prefix,
    onDisk,
    dialogs,
    transfers: env.transfers,
    jobs: env.jobs,
    refresh: ent.refresh,
    selection: () => sel.selectedEntries,
  };

  // ------------------------------------------------------------ context menus
  const calcSizes = (keys: string[]) => pane.folderSizes.calc(keys);
  const clipFor = () => {
    const c = itemClipboard.get();
    return c && profile && c.profileId === profile.id ? c : null;
  };

  /**
   * The rarely used ones (Sync, Keep on this device, Mount, Copy to another connection, Mirror)
   * in one submenu so the menus stay short. Inside an archive the ones that write drop out, and
   * with nothing left there is no submenu.
   */
  const keepSyncMenu = (items: (MenuItem | false)[]): MenuItem | false => {
    const kept = ro(items.filter((x): x is MenuItem => !!x));
    return kept.length > 0 && { type: "submenu", label: "Keep & sync", icon: "sync", items: () => kept };
  };

  /** What applies to the folder on screen: from the empty-space menu and the toolbar's "…". */
  const placeItems = (): (MenuItem | false)[] =>
    !profile || bucket == null
      ? []
      : [
          isS3
            ? { type: "item", label: "Copy S3 URI", icon: "text", onClick: () => copyText(`s3://${bucket}/${prefix}`, "S3 URI") }
            : { type: "item", label: "Copy path", icon: "text", onClick: () => copyPathOf([prefix]) },
          { type: "sep" },
          { type: "item", label: "Calculate folder size", icon: "gauge", onClick: () => calcSizes([prefix]) },
          onDisk && { type: "item", label: "Show hidden files", icon: "eye", hint: "⇧⌘.", checked: pane.showHidden, onClick: toggleHidden },
          ...(env.terminalItems?.(prefix) ?? []),
          ...(env.tunnelItems?.() ?? []),
          { type: "sep" },
          keepSyncMenu([
            !onDisk && { type: "item", label: "Sync this folder…", icon: "sync", onClick: () => askSync(prefix) },
            !onDisk && keepItem(prefix),
            ...(onDisk ? [] : driveFor(prefix)),
            !!env.openMigration && { type: "item", label: "Copy / Move to…", icon: "copy-to", onClick: migrateHere },
            ...mirrorFor(prefix),
          ]),
          ...(env.extraPlaceItems?.() ?? []),
        ];

  const selectAll = () => sel.setSelected(new Set(entries.map((e) => e.key)));
  /** one item: the plain rename; several: the Batch rename dialog, counting in the list's order */
  const rename = (list: Entry[]) => (list.length === 1 ? ops.askRename(list[0]) : list.length > 1 && ops.askBatchRename(list, entries, ent.allEntries));

  const onBackgroundContext = (ev: React.MouseEvent) => {
    if (!profile || bucket == null) return;
    const clip = clipFor();
    dialogs.menu(
      ev.clientX,
      ev.clientY,
      tidyMenu(ro([
        { type: "item", label: "New folder…", icon: "folder-plus", hint: "⇧⌘N", onClick: () => ops.askNewFolder() },
        { type: "item", label: "New file…", icon: "file-plus", hint: "⌥⌘N", onClick: () => ops.askNewFile() },
        ...bringInItems(onDisk, ops),
        { type: "sep" },
        {
          type: "item",
          label: clip ? `Paste ${clip.items.length === 1 ? `“${clip.items[0].name}”` : `${clip.items.length} items`}` : "Paste",
          icon: "clipboard",
          hint: "⌘V",
          disabled: !clip,
          onClick: () => ops.paste(),
        },
        { type: "item", label: "Select all", icon: "check", hint: "⌘A", disabled: !entries.length, onClick: selectAll },
        { type: "item", label: search ? "Search again" : "Refresh", icon: "refresh", hint: "⌘R", onClick: ent.refresh },
        search && { type: "item", label: "Clear search", icon: "x", onClick: clearSearch },
        { type: "sep" },
        ...placeItems(),
        { type: "sep" },
        ...(env.splitItems?.() ?? []),
      ])),
    );
  };

  /** "Compare files" (the diff viewer): two text files here, or one and the file selected in another pane. */
  const compareFor = (list: Entry[]): { title: string; run: () => void } | null => {
    if (!profile || bucket == null) return null;
    const here = pane.bucketLabel ?? bucket;
    const side = (x: { key: string; name: string }, where: string, pid = profile.id, b = bucket) => ({ profileId: pid, bucket: b, key: x.key, name: x.name, label: `${x.name} · ${where}` });
    const files = list.filter((x) => x.kind === "file");
    // the older file goes on the left, so additions read as what changed since
    const newer = (a: { modified: number | null }, b: { modified: number | null }) => a.modified != null && b.modified != null && a.modified > b.modified;
    if (list.length === 2 && files.length === 2 && files.every((f) => canDiff(f))) {
      const [a, b] = newer(files[0], files[1]) ? [files[1], files[0]] : files;
      return { title: "Compare files", run: () => void openDiff(side(a, here), side(b, here)) };
    }
    const other = list.length === 1 && files.length === 1 ? otherPanePick(pane.id) : null;
    const same = other && other.profileId === profile.id && other.bucket === bucket && other.key === files[0].key;
    if (other && !same && canDiff(files[0]) && canDiff(other))
      return {
        title: `Compare with “${other.name}”`,
        run: () => {
          const mine = side(files[0], here);
          const theirs = side(other, other.where, other.profileId, other.bucket);
          void (newer(files[0], other) ? openDiff(theirs, mine) : openDiff(mine, theirs));
        },
      };
    return null;
  };

  /**
   * Run ▸ items for a program, script or installer (desktop/lib/runAs.ts): run it as its system
   * does, as administrator, or in a terminal in its folder; none for a file of another system.
   */
  const runItems = (e: Entry): MenuItem[] => {
    if (!profile || bucket == null || e.kind !== "file" || pane.archive.inArchive) return [];
    const choices = runChoices(e.name, { local: onDisk, os: OS, terminal: !!env.runInTerminal && canTerminal(profile), winShell: terminalShell() });
    const pathOf = () => api.localPath(profile.id, bucket, e.key);
    return choices.map((c): MenuItem => {
      if (c.how === "terminal") return { type: "item", label: c.label, icon: /administrator/.test(c.label) ? "shield" : "terminal", onClick: () => env.runInTerminal?.(entryParent(e), c.line) };
      const run = c.how === "open" ? (p: string) => api.openLocal(p) : (p: string) => api.runElevated(p);
      return {
        type: "item",
        label: c.label,
        icon: c.how === "elevate" ? "shield" : "play",
        onClick: () =>
          void pathOf()
            .then((p) => (p ? run(p) : Promise.reject(`${e.name} isn’t on this computer’s disk.`)))
            .catch((err) => toast("error", errMessage(err))),
      };
    });
  };

  const onContext = (ev: React.MouseEvent, e: Entry) => {
    if (!profile || bucket == null) return;
    const list = selected.has(e.key) ? selectedEntries : [e];
    if (!selected.has(e.key)) sel.selectOnly(e.key);
    const one = list.length === 1;
    const folder = one && e.kind === "folder";
    const files = list.filter((x) => x.kind === "file");
    const folders = list.filter((x) => x.kind === "folder");
    const clip = clipFor();
    const compare = compareFor(list);
    const openIn = one ? openInItems({ profileId: profile.id, bucket, onDisk, ops, toast }, e) : [];
    const runs = one ? runItems(e) : [];
    // a program the system runs on Open: Run says it, so Open and Open in default app step aside
    const runsOnOpen = runs.some((r) => r.type === "item" && (r.label === "Run" || r.label === "Install"));
    const sep = { type: "sep" as const };
    // Grouped like Finder or Explorer; tidyMenu drops a line that would end up first, last or doubled.
    const items = tidyMenu(ro([
      // 1. open
      folder
        ? { type: "item", label: "Open", icon: "folder", hint: "↵", onClick: () => pane.navigate(e.key) }
        : !runsOnOpen && { type: "item", label: files.length > 1 ? `Open ${files.length} files` : "Open", icon: "reveal", hint: "⌘O", disabled: !files.length, onClick: () => openSelection(list) },
      !runsOnOpen && one && e.kind === "file" && env.canOpenDocument?.(e) && { type: "item", label: "Open in default app", icon: "external", onClick: () => void ops.openInApp(e) },
      // Run, Run as administrator, Run in terminal (a program, script or installer)
      ...runs,
      // Open with ▸ (desktop/openWith.ts)
      ...openIn.filter((i) => i.type === "submenu"),
      // Edit, Edit with ▸, Edit in Kybl: saves upload back (src/edit)
      ...(one && e.kind === "file" && !pane.archive.inArchive ? (env.editItems?.(e, true) ?? []) : []),
      one && e.kind === "file" && { type: "item", label: "Quick Look", icon: "eye", hint: "Space", onClick: () => pane.setQuick(e.key) },
      search && one && { type: "item", label: "Show in folder", icon: "folder", onClick: () => pane.navigate(entryParent(e), e.key) },
      sep,
      // 2. edit it: the clipboard, Duplicate and Rename
      { type: "item", label: "Cut", icon: "scissors", hint: "⌘X", onClick: () => ops.clip(list, "cut") },
      { type: "item", label: "Copy", icon: "copy", hint: "⌘C", onClick: () => ops.clip(list, "copy") },
      folder && clip && { type: "item", label: `Paste into “${e.name}”`, icon: "clipboard", onClick: () => ops.paste(e.key) },
      { type: "item", label: "Duplicate", icon: "duplicate", hint: "⌘D", onClick: () => void ops.duplicate(list) },
      { type: "item", label: one ? "Rename…" : `Rename ${list.length} items…`, icon: "edit", hint: "F2", onClick: () => rename(list) },
      sep,
      // 3. send it elsewhere: Copy to ▸ / Move to ▸ (the other panes, any folder), one level up
      ...(env.extraItemItems?.(list) ?? []),
      // one picker for any folder: this connection's (any bucket or drive), or another connection
      !env.extraItemItems && { type: "item", label: "Copy or move to…", icon: "copy-to", onClick: () => askMove(list, "copy") },
      !!prefix && !search && {
        type: "item",
        label: `Move to “${destLabel(parentPrefix(prefix), bucket, profile.id)}”`,
        icon: "arrow-up",
        onClick: () => ops.relocate(list, parentPrefix(prefix), "move"),
      },
      !onDisk && { type: "item", label: one && e.native?.exports.length ? `Download as ${e.native.exports[0].label}` : "Download", icon: "download", hint: "⇧⌘D", onClick: () => ops.downloadEntries(list, relBase) },
      // a Google Doc / Sheet / Slides: its other formats (PDF…)
      ...(one ? (e.native?.exports.slice(1) ?? []) : []).map((x) => ({ type: "item" as const, label: `Download as ${x.label}`, icon: "download" as const, onClick: () => ops.downloadEntries([asExport(e, x.ext) ?? e], relBase) })),
      sep,
      // 4. make something of it: Compress, Extract (src/archive), Compare, custom Actions ▸
      ...pane.archive.items(list),
      !!compare && { type: "item", label: compare.title, icon: "compare", onClick: compare.run },
      ...actionsMenu(actionCtx, list),
      sep,
      // 5. about it: info, size, where it is
      { type: "item", label: "Get Info", icon: "info", hint: "⌘I", onClick: () => pane.getInfo(e) },
      folders.length > 0 && {
        type: "item",
        label: folders.length > 1 ? `Calculate sizes of ${folders.length} folders` : "Calculate size",
        icon: "gauge",
        onClick: () => calcSizes(folders.map((f) => f.key)),
      },
      isS3
        ? { type: "item", label: "Copy S3 URI", icon: "text", disabled: !one, onClick: () => copyText(`s3://${bucket}/${e.key}`, "S3 URI") }
        : { type: "item", label: list.length > 1 ? "Copy paths" : "Copy path", icon: "text", onClick: () => copyPathOf(list.map((x) => x.key)) },
      canShare && { type: "item", label: `Copy share link (${expiryLabel(settings.linkExpiry)})`, icon: "link", disabled: !(one && e.kind === "file"), onClick: () => copyLink(e, settings.linkExpiry) },
      // Show in Finder (desktop/openWith.ts)
      ...openIn.filter((i) => i.type !== "submenu"),
      ...(folder ? (env.terminalItems?.(e.key, "Open in terminal") ?? []) : []),
      // Show original, Permissions…, Make link… (src/perms)
      ...server.itemsFor(list, e),
      sep,
      // 6. keep it: favorites, Keep & sync ▸
      folder && favoriteItem(bucket, e.key),
      folder &&
        keepSyncMenu([
          !onDisk && { type: "item", label: "Sync this folder…", icon: "sync", onClick: () => askSync(e.key) },
          !onDisk && keepItem(e.key),
          ...(!onDisk ? driveFor(e.key) : []),
          ...mirrorFor(e.key),
        ]),
      sep,
      // 7. last, and red where it can't be undone (Refresh is ⌘R and in the pane's "…")
      caps?.trash
        ? { type: "item", label: `Move to ${trashName(onDisk)}${settings.confirmDelete ? "…" : ""}`, icon: "trash", hint: "⌘⌫", onClick: () => ops.askDelete(list) }
        : { type: "item", label: list.length > 1 ? `Delete ${list.length} items…` : "Delete…", icon: "trash", hint: "⌘⌫", danger: true, onClick: () => ops.askDelete(list) },
    ]));
    dialogs.menu(ev.clientX, ev.clientY, items);
  };

  /** The toolbar's "…": `lead` is what the toolbar puts first (refresh, the other pane's items). */
  const onMoreMenu = (x: number, y: number, lead: (MenuItem | false)[] = []) =>
    // (inside an archive, read-only: no Sync, Keep on this device, Copy this folder to…)
    dialogs.menu(x, y, tidyMenu(ro([...lead, { type: "sep" }, ...placeItems(), { type: "sep" }, { type: "item", label: "Show activity", icon: "transfers", onClick: env.showActivityPanel }])));

  const focusSearch = () => {
    pane.searchInput.current?.focus();
    pane.searchInput.current?.select();
  };

  /** This pane's part of the commands the keyboard and the menu bar run, by menu id. */
  const commands: Record<string, () => void> = {
    "new-folder": () => ops.askNewFolder(),
    "new-file": () => ops.askNewFile(),
    "upload-files": () => void ops.pickAndUpload(false),
    "upload-folder": () => void ops.pickAndUpload(true),
    download: () =>
      onDisk ? toast("info", keys("These files are already on this computer. Copy (⌘C) or Copy or move to… puts them somewhere else.")) : void ops.downloadEntries(selectedEntries, relBase),
    refresh: ent.refresh,
    "go-up": () => void pane.goUp(),
    back: () => pane.historyStep(-1),
    forward: () => pane.historyStep(1),
    "go-to": () => bucket != null && askGoTo(),
    search: focusSearch,
    "select-all": selectAll,
    delete: () => selectedEntries.length && ops.askDelete(selectedEntries),
    rename: () => rename(selectedEntries),
    open: () => openSelection(),
    "quick-look": pane.quickLook,
    "get-info": () => pane.getInfo(),
    edit: () => {
      const files = selectedEntries.filter((x) => x.kind === "file");
      if (files.length === 1) env.editFile?.(files[0]);
      else toast("info", files.length ? "Edit one file at a time." : "Select a file to edit.");
    },
    copy: () => ops.clip(selectedEntries, "copy"),
    cut: () => ops.clip(selectedEntries, "cut"),
    duplicate: () => selectedEntries.length > 0 && void ops.duplicate(selectedEntries),
    paste: () => ops.paste(),
    deselect: () => sel.clear(),
    "toggle-hidden": toggleHidden,
    ...actionCommandMap(actionCtx),
  };
  // an archive opens read-only: the keys that would write say so instead of failing later
  if (pane.archive.inArchive)
    for (const id of ["new-folder", "new-file", "upload-files", "upload-folder", "delete", "rename", "edit", "cut", "duplicate", "paste"])
      commands[id] = () => toast("info", "Archives open read-only. Extract the files to change them.");

  /** Quick Look's Edit button: the edit menu at `at` (src/edit) */
  const editMenuAt = env.editItems && !pane.archive.inArchive ?(e: Entry, at: { x: number; y: number }) => dialogs.menu(at.x, at.y, env.editItems!(e)) : undefined;

  return {
    commands,
    editMenuAt,
    openSelection,
    doSearch,
    clearSearch,
    copyText,
    copyLink,
    canShare,
    askMove,
    migrate,
    askGoTo,
    goToPath,
    goTo,
    toggleFavorite,
    isFavorite: !!(profile && bucket != null && favoriteOf(profile.id, bucket, prefix)),
    calcSizes,
    removeFavorite,
    onContext,
    onBackgroundContext,
    onMoreMenu,
    /** custom actions' view of this pane (the palette runs them on its selection) */
    actionCtx,
    askPermissions: server.askPermissions,
    showOriginal: server.showOriginal,
  };
}

export type EntryActions = ReturnType<typeof useEntryActions>;

