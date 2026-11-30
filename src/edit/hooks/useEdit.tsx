/**
 * Opening a connection's file in another app: a private copy, opened in the app, and each save
 * uploaded back (files/edit.rs), so there is one Open, never an Open and an Edit. A save goes up
 * only if the server's copy hasn't changed since; if it has, EditConflict asks. Files of this
 * computer open where they are (nothing to upload). "Kybl" in Open with ▸ opens the same
 * full-window editor as Open does for text files.
 */
import { createElement, useEffect, useRef } from "react";
import { api, errMessage, errSummary } from "../../core/api";
import { okToRun, openFromConnection, type OpenApp } from "../../desktop/components/openGuard";
import { EDIT_MAX } from "../../viewers/lib/registry";
import { editableInKybl } from "../lib/editable";
import { formatBytes } from "../../core/format";
import type { MenuItem } from "../../ui/components/Dialogs";
import type { Dialogs } from "../../shell/hooks/useDialogs";
import type { FileOps } from "../../desktop/components/fileOps";
import type { TransferActions } from "../../transfers/hooks/useTransfers";
import type { Entry } from "../../core/types";
import { editApi, findSession, onUploaded, startEditing, type EditSession } from "../lib/editStore";

/** Where a file is: its connection and root, and how its pane opens files. */
export type EditPlace = {
  profileId: string;
  bucket: string;
  /** this computer's own disk: files open where they are, nothing to upload */
  onDisk: boolean;
  ops: Pick<FileOps, "openInApp" | "openWith">;
  /** the pane it's shown in (Kybl's editor goes back to its list when closed) */
  pane?: string;
};

export function useEdit({
  dialogs,
  transfers,
  openInKybl,
  reloadIfShowing,
}: {
  dialogs: Dialogs;
  transfers: TransferActions;
  /** shows Kybl's editor on this file */
  openInKybl: (place: EditPlace, e: Entry) => void;
  reloadIfShowing: (profileId: string, bucket: string) => boolean;
}) {
  const { toast } = dialogs;
  const reload = useRef(reloadIfShowing);
  reload.current = reloadIfShowing;
  /** which app each session was opened in, for "Open it again" */
  const appOf = useRef(new Map<string, OpenApp>());

  useEffect(() => {
    void startEditing(transfers);
    // size and date changed: the folders showing it list again
    return onUploaded((s) => void reload.current(s.profileId, s.root));
  }, [transfers]);

  /** The private copy in its app; `asked`: about running it, already. */
  const openCopy = async (s: EditSession, app: OpenApp, asked = false) => {
    await openFromConnection(s.local, dialogs.confirm, app, s.name, asked);
  };

  /**
   * A connection's file in an app: a private copy, the app, then an upload on each save. Opened
   * again while it's open, the same copy comes back. `asked`: about running it, already.
   */
  const openIn = async (place: EditPlace, e: Entry, app: OpenApp, asked = false) => {
    if (place.onDisk) return app === undefined ? place.ops.openInApp(e) : place.ops.openWith(e, app);
    // a program or script opened in its default app (or any app but a known text editor) may
    // run: asked first; a script going to a text editor is only read, so it isn't
    if (!asked && !(await okToRun([e.name], dialogs.confirm, app))) return;
    const had = findSession(place.profileId, place.bucket, e.key);
    const dl = crypto.randomUUID();
    const row = { id: dl, kind: "download" as const, name: e.name, profileId: place.profileId, bucket: place.bucket, key: e.key, local: "", total: e.size };
    if (!had) transfers.track({ ...row, state: "running", bytes: 0 });
    try {
      const s = await editApi.start(place.profileId, place.bucket, e.key, "ifUnchanged");
      if (!had) transfers.track({ ...row, local: s.local, state: "done", bytes: e.size });
      appOf.current.set(s.id, app);
      await openCopy(s, app, true);
    } catch (err) {
      const msg = errMessage(err);
      if (!had) transfers.track({ ...row, state: "error", bytes: 0, error: msg });
      toast("error", `Couldn't open “${e.name}”. ${errSummary(msg)}`);
    }
  };

  /** "Kybl" at the top of Open with ▸: Kybl's own editor, for text, code, Markdown, CSV. */
  const kyblItem = (place: EditPlace, e: Entry): MenuItem | null => {
    if (!editableInKybl(e)) return null;
    const big = e.size > EDIT_MAX;
    return { type: "item", label: "Kybl", icon: "text", disabled: big, hint: big ? `over ${formatBytes(EDIT_MAX)}` : undefined, onClick: () => openInKybl(place, e) };
  };

  /** Stops editing, asking first when a copy has changes the server doesn't have. */
  const stop = async (list: EditSession[]) => {
    const unsent = list.filter((s) => s.pending);
    if (unsent.length) {
      const ok = await dialogs.confirm({
        title: unsent.length === 1 ? `Stop editing “${unsent[0].name}”?` : `Stop editing ${list.length} files?`,
        label: "Stop editing",
        danger: true,
        message: createElement(
          "p",
          null,
          unsent.length === 1 ? "Your last changes to it weren't uploaded. Stopping deletes the copy on this computer, and those changes with it." : `${unsent.length} of them have changes that weren't uploaded. Stopping deletes the copies on this computer, and those changes with them.`,
        ),
      });
      if (!ok) return;
    }
    for (const s of list) {
      appOf.current.delete(s.id);
      await editApi.stop(s.id).catch((err) => toast("error", errMessage(err)));
    }
  };

  const reopen = (s: EditSession) => void openCopy(s, appOf.current.get(s.id)).catch((err) => toast("error", errMessage(err)));
  const reveal = (s: EditSession) => void api.revealLocal(s.local).catch((err) => toast("error", errMessage(err)));

  return { openIn, kyblItem, stop, reopen, reveal };
}

export type EditActions = ReturnType<typeof useEdit>;
