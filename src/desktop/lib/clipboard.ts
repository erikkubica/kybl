/**
 * Items copied or cut with ⌘C / ⌘X, waiting to be pasted with ⌘V into another folder, bucket or
 * connection. Kept in memory: S3 objects can't go on the system clipboard as files.
 */
import type { Entry } from "../../core/types";

export type ItemClip = {
  mode: "copy" | "cut";
  profileId: string;
  bucket: string;
  items: Entry[];
  /** the system clipboard's change counter right after these were copied: when it moved on, something
   *  newer was copied elsewhere (a file in Finder, a screenshot) and ⌘V pastes that instead */
  change?: number | null;
};

let clip: ItemClip | null = null;

export const itemClipboard = {
  get: () => clip,
  set(c: ItemClip) {
    clip = c;
  },
  clear() {
    clip = null;
  },
};
