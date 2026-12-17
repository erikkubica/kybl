/**
 * Settings → AI agents: whether agents may work through Kybl at all, how far on each connection,
 * connecting Claude Code, Codex, Claude Desktop and Cursor, and what agents did lately.
 */
import { useCallback, useEffect, useMemo, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { Row, Seg, Switch } from "../settings/controls";
import { Icon } from "../ui/components/Icons";
import { errMessage, LOCAL_ID } from "../core/api";
import type { Profile } from "../core/types";
import { ACCESS_LABEL, agentApi, describeActivity, type AgentAccess, type AgentActivity, type AgentIntegrations, type AgentSettings } from "./agentApi";
import "./agent.css";

type Toast = (kind: "success" | "error" | "info", text: string) => void;

const LEVELS: AgentAccess[] = ["off", "read", "write", "full"];
const LEVEL_HINT: Record<AgentAccess, string> = {
  off: "Agents can’t see these connections at all.",
  read: "Agents can list, search, read, download and make share links. Nothing changes on the server.",
  write: "Agents can also upload new files, make folders, copy and rename. Before anything is deleted or replaced, Kybl asks you.",
  full: "Agents can do everything, deleting and replacing files included, without asking. Every action is still logged below.",
};

const APP_HINT: Record<string, string> = {
  "claude-code": "Adds the Kybl skill, so Claude Code knows to use the kybl command.",
  codex: "Adds the Kybl skill, so Codex knows to use the kybl command.",
  "claude-desktop": "Adds Kybl to Claude Desktop’s tools (MCP). Restart Claude Desktop afterwards.",
  cursor: "Adds Kybl to Cursor’s tools (MCP).",
};

function when(ms: number): string {
  const d = new Date(ms);
  const today = new Date().toDateString() === d.toDateString();
  return today ? d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }) : d.toLocaleString([], { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
}

export function AgentsSection({ profiles, onToast }: { profiles: Profile[]; onToast: Toast }) {
  const [s, setS] = useState<AgentSettings | null>(null);
  const [apps, setApps] = useState<AgentIntegrations | null>(null);
  const [log, setLog] = useState<AgentActivity[]>([]);
  const [busyApp, setBusyApp] = useState<string | null>(null);

  const loadLog = useCallback(() => {
    agentApi
      .activity(60)
      .then(setLog)
      .catch(() => {});
  }, []);
  useEffect(() => {
    agentApi
      .settings()
      .then(setS)
      .catch((e) => onToast("error", errMessage(e)));
    agentApi
      .integrations()
      .then(setApps)
      .catch(() => {});
    loadLog();
    const off = listen("agent-activity", loadLog);
    // refusals and errors aren't announced as activity: look again now and then while open
    const t = window.setInterval(loadLog, 5000);
    return () => {
      void off.then((f) => f());
      window.clearInterval(t);
    };
  }, [loadLog, onToast]);

  const save = (next: AgentSettings) => {
    const before = s;
    setS(next);
    agentApi
      .save(next)
      .then(setS)
      .catch((e) => {
        setS(before);
        onToast("error", errMessage(e));
      });
  };

  const setApp = (id: string, on: boolean) => {
    setBusyApp(id);
    agentApi
      .setIntegration(id, on)
      .then((r) => {
        setApps(r);
        const name = r.apps.find((a) => a.id === id)?.name ?? id;
        onToast("success", on ? `${name} can now use Kybl${id === "claude-desktop" ? " (restart Claude Desktop)" : ""}` : `Kybl was removed from ${name}`);
      })
      .catch((e) => onToast("error", errMessage(e)))
      .finally(() => setBusyApp(null));
  };

  const copyCommand = async () => {
    try {
      let r = apps;
      if (!r?.launcherReady) {
        r = await agentApi.installLauncher();
        setApps(r);
      }
      if (r?.launcher) {
        await navigator.clipboard.writeText(r.launcher);
        onToast("success", "Copied the command’s path");
      }
    } catch (e) {
      onToast("error", errMessage(e));
    }
  };

  if (!s) return null;
  const conns = profiles.filter((p) => p.id !== LOCAL_ID);

  return (
    <>
      <h3 className="set-title">Access</h3>
      <div className="set-card">
        <Row
          label="Let AI agents use Kybl"
          hint="Claude Code, Codex, Claude Desktop, Cursor and other agents on this computer can work with your connections through Kybl. They never see your keys or passwords: they ask Kybl, and Kybl checks what you allow here."
        >
          <Switch label="Let AI agents use Kybl" on={s.enabled} onChange={(enabled) => save({ ...s, enabled })} />
        </Row>
        {s.enabled && (
          <Row label="For every connection" hint={LEVEL_HINT[s.defaultAccess]}>
            <Seg label="For every connection" value={s.defaultAccess} options={LEVELS.map((l) => ({ value: l, label: ACCESS_LABEL[l] }))} onChange={(defaultAccess) => save({ ...s, defaultAccess })} />
          </Row>
        )}
      </div>

      {s.enabled && conns.length > 0 && <ConnectionAccess conns={conns} s={s} save={save} />}

      <h3 className="set-title">Agent apps</h3>
      <div className="set-card">
        {apps?.apps.map((a) => (
          <Row key={a.id} label={a.name} hint={`${APP_HINT[a.id] ?? ""}${a.detected ? "" : " Not found on this computer."}${a.installed ? ` (${a.path})` : ""}`}>
            {a.installed ? (
              <button className="btn btn-sm" disabled={busyApp === a.id} onClick={() => setApp(a.id, false)}>
                Remove
              </button>
            ) : (
              <button className="btn btn-sm" disabled={busyApp === a.id || !a.detected} onClick={() => setApp(a.id, true)}>
                Connect
              </button>
            )}
          </Row>
        ))}
        <Row
          label="Command line"
          hint={`Other agents and scripts can run ${apps?.launcher ?? "~/.kybl/bin/kybl"} (try “kybl help”). In Kybl’s terminal it is also in $KYBL_CLI. It starts Kybl in the background when needed.`}
        >
          <button className="btn btn-sm" onClick={copyCommand}>
            <Icon name="copy" size={13} /> Copy path
          </button>
        </Row>
      </div>

      <h3 className="set-title">Recent activity</h3>
      <div className="set-card">
        {log.length === 0 ? (
          <Row label="Nothing yet" hint="What agents change, and anything refused or declined, is listed here. Kept on this computer only." />
        ) : (
          <>
            <ul className="agent-log">
              {log.map((e, i) => (
                <li key={`${e.at}-${i}`} className={`agent-log-${e.outcome}`}>
                  <span className="agent-log-time">{when(e.at)}</span>
                  <span className="agent-log-text">
                    <b>{e.client}</b> {describeActivity(e.method, e.outcome === "ok")} <span className="agent-log-target">{e.target}</span>
                    {e.outcome !== "ok" && <span className={`chip agent-chip-${e.outcome}`}>{e.outcome}</span>}
                    {e.detail && e.outcome !== "ok" && <small>{e.detail}</small>}
                  </span>
                </li>
              ))}
            </ul>
            <Row label="Clear activity" hint="Removes this list from this computer.">
              <button
                className="btn btn-sm"
                onClick={() =>
                  agentApi
                    .clearActivity()
                    .then(() => setLog([]))
                    .catch(() => {})
                }
              >
                Clear
              </button>
            </Row>
          </>
        )}
      </div>
    </>
  );
}

/** How many rows a filter or "Show all" draws at once: hundreds of connections stay quick. */
const PAGE = 50;

const fold = (t: string) => t.normalize("NFKD").replace(/\p{M}/gu, "").toLowerCase();

/**
 * Per-connection access. People with many connections set a few differently, so the list shows only
 * those (the exceptions), and a filter finds any other one to change; "Show all" lists everything.
 */
function ConnectionAccess({ conns, s, save }: { conns: Profile[]; s: AgentSettings; save: (next: AgentSettings) => void }) {
  const [query, setQuery] = useState("");
  const [all, setAll] = useState(false);
  const [limit, setLimit] = useState(PAGE);
  // a connection changed while filtering stays in view even when it no longer matches what's shown
  const [touched, setTouched] = useState<Set<string>>(() => new Set());

  const sorted = useMemo(() => [...conns].sort((a, b) => Number(!!b.pinned) - Number(!!a.pinned) || a.name.localeCompare(b.name)), [conns]);
  const own = (id: string): AgentAccess | "default" => s.connections[id] ?? "default";
  const exceptions = sorted.filter((p) => own(p.id) !== "default");
  const q = fold(query.trim());
  const shown = q
    ? sorted.filter((p) => fold(`${p.name} ${p.group ?? ""} ${p.endpoint} ${p.bucket ?? ""} ${p.net?.host ?? ""}`).includes(q))
    : all
      ? sorted
      : sorted.filter((p) => own(p.id) !== "default" || touched.has(p.id));
  const page = shown.slice(0, limit);

  const set = (id: string, v: AgentAccess | "default") => {
    const connections = { ...s.connections };
    if (v === "default") delete connections[id];
    else connections[id] = v;
    setTouched((t) => new Set(t).add(id));
    save({ ...s, connections });
  };

  const def = ACCESS_LABEL[s.defaultAccess].toLowerCase();
  const head = q
    ? `${shown.length} of ${sorted.length} connections match`
    : all
      ? `All ${sorted.length} connections`
      : exceptions.length
        ? `${exceptions.length} set differently, the other ${sorted.length - exceptions.length} are ${def}`
        : `All ${sorted.length} connections are ${def}. Find one to set it differently.`;

  return (
    <>
      <h3 className="set-title">Connections</h3>
      <div className="set-card agent-conns">
        <div className="agent-conns-tools">
          <label className="conn-filter">
            <Icon name="search" size={14} />
            <input
              value={query}
              onChange={(e) => {
                setQuery(e.target.value);
                setLimit(PAGE);
              }}
              onKeyDown={(e) => {
                if (e.key === "Escape" && query) {
                  e.stopPropagation();
                  setQuery("");
                }
              }}
              placeholder="Find a connection by name, address or group"
              aria-label="Find a connection"
              spellCheck={false}
            />
            {query && (
              <button type="button" className="icon-btn" aria-label="Clear" onClick={() => setQuery("")}>
                <Icon name="x" size={12} />
              </button>
            )}
          </label>
          {!q && (
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => {
                setAll(!all);
                setLimit(PAGE);
              }}
            >
              {all ? "Only the ones set differently" : `Show all ${sorted.length}`}
            </button>
          )}
        </div>
        <div className="agent-conns-head" aria-live="polite">
          {head}
        </div>
        {page.map((p) => {
          const v = own(p.id);
          const where = [p.group, p.bucket || p.net?.host].filter(Boolean).join(" · ");
          return (
            <div key={p.id} className={`agent-conn${v === "default" ? "" : " set"}`}>
              <div className="agent-conn-name">
                <span title={p.name}>{p.name}</span>
                {where && <small title={where}>{where}</small>}
              </div>
              <Seg label={`Agent access to ${p.name}`} value={v} options={[{ value: "default" as const, label: "Default" }, ...LEVELS.map((l) => ({ value: l, label: ACCESS_LABEL[l] }))]} onChange={(nv) => set(p.id, nv)} />
            </div>
          );
        })}
        {q && shown.length === 0 && <div className="agent-conns-none">No connection matches “{query.trim()}”.</div>}
        {shown.length > limit && (
          <button type="button" className="agent-conns-more" onClick={() => setLimit(limit + PAGE * 2)}>
            Show {Math.min(PAGE * 2, shown.length - limit)} more of {shown.length - limit}
          </button>
        )}
      </div>
    </>
  );
}
