import { keys } from "../../../ui/lib/osText";
import { Icon } from "../../../ui/components/Icons";

/** Back and Forward, at the start of a pane's header (⌘[ / ⌘]): one joined control, like a button group. */
export function HistoryNav({ onBack, onForward, canBack, canForward }: { onBack: () => void; onForward: () => void; canBack: boolean; canForward: boolean }) {
  return (
    <span className="nav-group" role="group" aria-label="History">
      <button type="button" className="icon-btn nav-btn" onClick={onBack} disabled={!canBack} title={keys("Back (⌘[)")} aria-label="Back">
        <Icon name="arrow-left" size={14} />
      </button>
      <button type="button" className="icon-btn nav-btn" onClick={onForward} disabled={!canForward} title={keys("Forward (⌘])")} aria-label="Forward">
        <Icon name="arrow-right" size={14} />
      </button>
    </span>
  );
}
