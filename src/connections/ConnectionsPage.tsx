/**
 * The Connections page: the connection manager over the whole window (as a site manager is in an
 * FTP client). Every connection under its group; find one by typing and ↵ opens it in the pane in
 * use; edit, file, pin and delete them here. The sidebar keeps only the few in use.
 */
import type { ComponentProps } from "react";
import { ConnectionsSection } from "../settings/ConnectionsSection";
import { Icon } from "../ui/components/Icons";

export default function ConnectionsPage({ onClose, ...list }: { onClose: () => void } & Omit<ComponentProps<typeof ConnectionsSection>, "bare">) {
  return (
    <div className="settings-view conns-view" role="dialog" aria-label="Connections">
      <div className="settings-main">
        <div className="settings-head conns-head" data-tauri-drag-region>
          <button className="btn btn-sm" onClick={onClose} title="Back to app (Esc)">
            <Icon name="arrow-left" size={14} /> Back to app
          </button>
          <span>Connections</span>
          <small>{list.profiles.length === 1 ? "1 connection" : `${list.profiles.length} connections`}</small>
        </div>
        <div className="settings-scroll">
          <div className="settings-page">
            <ConnectionsSection {...list} bare />
          </div>
        </div>
      </div>
    </div>
  );
}
