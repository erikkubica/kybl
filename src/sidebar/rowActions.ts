/**
 * What the sidebar's rows do on a click, a key or a right-click: one set of behaviours that every
 * row (connection, group, bucket, folder, favorite) picks from, by what it supports.
 */
import type React from "react";

/** Enter and Space run `fn` (on the row itself, not a button inside it). */
export const onActivate = (fn: () => void) => (e: React.KeyboardEvent) => {
  if (e.target !== e.currentTarget) return;
  if (e.key === "Enter" || e.key === " ") {
    e.preventDefault();
    fn();
  }
};

/** Arrow keys fold a row open and shut; Enter and Space toggle it. */
export const foldKeys = (open: boolean, toggle: () => void) => (e: React.KeyboardEvent) => {
  if (e.target !== e.currentTarget) return;
  if (e.key === "ArrowRight" && !open) (e.preventDefault(), toggle());
  else if (e.key === "ArrowLeft" && open) (e.preventDefault(), toggle());
  else onActivate(toggle)(e);
};

/** A right-click that opens a menu at the pointer (nothing when the row has no menu). */
export const menuAt = (fn: ((x: number, y: number) => void) | undefined) =>
  fn &&
  ((e: React.MouseEvent) => {
    e.preventDefault();
    fn(e.clientX, e.clientY);
  });

/**
 * What a click does on a place (a server, a bucket, a folder, a favorite): it only marks the row,
 * so a stray click never replaces what the pane shows; a double click, ↵ or the menu's Open opens
 * it, and into an empty pane a click opens at once.
 */
export type Choice = { chosen: string | null; choose: (key: string) => void; paneEmpty: boolean };

/**
 * a place row's click and ↵; `showing`: the pane shows it already (nothing to do); `local`: on this
 * computer, which opens on a click (nothing to connect to, nothing lost)
 */
export function placeActions(c: Choice, key: string, open: () => void, showing: boolean, local = false) {
  return {
    onClick: (e: React.MouseEvent) => {
      if (showing) return;
      if (e.detail > 1 || c.paneEmpty || local) return open();
      c.choose(key);
    },
    onKeyDown: onActivate(() => !showing && open()),
  };
}
