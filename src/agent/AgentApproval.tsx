/**
 * What AI agents do, as it happens: the question before an agent deletes or replaces files (Allow
 * / Decline, declined by itself after 5 minutes), panes reloading where an agent changed files,
 * the transfer list picking up the agent's uploads and downloads, and a line in the Log for each
 * change it made.
 */
import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { Modal } from "../ui/components/Dialogs";
import { Icon } from "../ui/components/Icons";
import { logMessage } from "../log/activityLog";
import { adoptAgentTransfers } from "../transfers/hooks/useTransfers";
import { agentApi, describeActivity, type AgentQuestion } from "./agentApi";

function useSecondsLeft(until: number | undefined): number {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    if (until == null) return;
    // counted from now for each new question, not from when the last one was shown
    setNow(Date.now());
    const t = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(t);
  }, [until]);
  return until == null ? 0 : Math.max(0, Math.round((until - now) / 1000));
}

export function AgentApproval({ reloadIfShowing }: { reloadIfShowing: (profileId: string, bucket: string) => boolean }) {
  const [queue, setQueue] = useState<AgentQuestion[]>([]);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const add = (q: AgentQuestion) => setQueue((cur) => (cur.some((x) => x.id === q.id) ? cur : [...cur, q]));
    // a question asked before this page loaded (the window was closed to the menu bar)
    agentApi
      .pending()
      .then((list) => list.forEach(add))
      .catch(() => {});
    const offs = [
      listen<AgentQuestion>("agent-approval", (e) => add(e.payload)),
      listen<string>("agent-approval-closed", (e) => setQueue((cur) => cur.filter((q) => q.id !== e.payload))),
      listen<{ profileId: string; bucket: string }>("agent-changed", (e) => void reloadIfShowing(e.payload.profileId, e.payload.bucket)),
      listen("agent-transfers", () => adoptAgentTransfers()),
      listen<{ client: string; method: string; target: string }>("agent-activity", (e) => {
        const { client, method, target } = e.payload;
        logMessage("info", `${client} ${describeActivity(method)} ${target} (through Kybl)`);
      }),
    ];
    return () => offs.forEach((o) => void o.then((f) => f()));
  }, [reloadIfShowing]);

  const q = queue[0];
  const left = useSecondsLeft(q?.expires);
  // a click meant for something else (or for the question before) can't land on a question that
  // just appeared: Allow wakes up after a moment
  const [armed, setArmed] = useState<string | null>(null);
  useEffect(() => {
    if (!q) return;
    const t = window.setTimeout(() => setArmed(q.id), 600);
    return () => window.clearTimeout(t);
  }, [q?.id]);
  if (!q) return null;

  const answer = (allow: boolean) => {
    if (busy || (allow && armed !== q.id)) return;
    setBusy(true);
    agentApi
      .answer(q.id, allow)
      .catch(() => false)
      .then((reached) => {
        if (allow && !reached) logMessage("error", `${q.client}: the request had already ended, so nothing was done.`);
        logMessage("info", `${allow ? "Allowed" : "Declined"}: ${q.client} — ${q.title}`);
      })
      .finally(() => {
        setQueue((cur) => cur.filter((x) => x.id !== q.id));
        setBusy(false);
      });
  };

  return (
    <Modal
      key={q.id}
      title={`“${q.client}” asks through Kybl`}
      onClose={() => answer(false)}
      width={480}
      icon={
        <div className={q.destructive ? "confirm-icon" : "confirm-icon warn"}>
          <Icon name={q.destructive ? "trash" : "alert"} size={19} />
        </div>
      }
    >
      <div className="modal-body agent-ask">
        <p>
          <strong>{q.title}</strong>
        </p>
        {q.lines.length > 0 && (
          <ul className="agent-ask-list">
            {q.lines.map((l, i) => (
              <li key={i}>{l}</li>
            ))}
          </ul>
        )}
        {q.warning && (
          <p>
            <strong>{q.warning}</strong>
          </p>
        )}
        <p className="agent-ask-note">
          An AI agent on this computer (it calls itself “{q.client}”) asked Kybl to do this. Only allow it if you asked for it. Declined by itself in {Math.floor(left / 60)}:{String(left % 60).padStart(2, "0")}
          {queue.length > 1 ? ` · ${queue.length - 1} more waiting` : ""}.
        </p>
      </div>
      <div className="modal-foot">
        {/* starts on Decline, so Return never allows by accident */}
        <button className="btn" onClick={() => answer(false)} autoFocus data-autofocus="" disabled={busy}>
          Decline
        </button>
        <button className={`btn ${q.destructive ? "btn-danger" : "btn-primary"}`} onClick={() => answer(true)} disabled={busy || armed !== q.id}>
          Allow
        </button>
      </div>
    </Modal>
  );
}
