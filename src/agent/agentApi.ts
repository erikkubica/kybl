/**
 * AI agents (Claude Code, Codex, Claude Desktop, Cursor…) working through Kybl: the settings, the
 * questions they put to the user, their activity, and connecting the agent apps.
 * Native side: src-tauri/src/agent.
 */
import { invoke } from "@tauri-apps/api/core";

/** off: not even listed · read: look and download · write: also add files (deletes asked about) · full: everything */
export type AgentAccess = "off" | "read" | "write" | "full";

export interface AgentSettings {
  enabled: boolean;
  defaultAccess: AgentAccess;
  /** connection id → its own level */
  connections: Record<string, AgentAccess>;
}

export interface AgentQuestion {
  id: string;
  /** what the agent says it is */
  client: string;
  title: string;
  lines: string[];
  destructive: boolean;
  /** shown under the list ("This can’t be undone.") */
  warning?: string;
  /** ms since the epoch: declined after this */
  expires: number;
}

export interface AgentActivity {
  at: number;
  client: string;
  method: string;
  target: string;
  outcome: "ok" | "refused" | "declined" | "cancelled" | "error";
  detail?: string;
}

export interface AgentApp {
  id: string;
  name: string;
  how: "skill" | "mcp";
  detected: boolean;
  installed: boolean;
  path: string;
}

export interface AgentIntegrations {
  apps: AgentApp[];
  launcher: string | null;
  launcherReady: boolean;
}

export const agentApi = {
  settings: () => invoke<AgentSettings>("agent_settings"),
  save: (settings: AgentSettings) => invoke<AgentSettings>("agent_settings_save", { settings }),
  activity: (limit = 100) => invoke<AgentActivity[]>("agent_activity", { limit }),
  clearActivity: () => invoke<void>("agent_activity_clear"),
  pending: () => invoke<AgentQuestion[]>("agent_pending"),
  answer: (id: string, allow: boolean) => invoke<boolean>("agent_approval_answer", { id, allow }),
  integrations: () => invoke<AgentIntegrations>("agent_integrations"),
  setIntegration: (id: string, on: boolean) => invoke<AgentIntegrations>("agent_integration_set", { id, on }),
  installLauncher: () => invoke<AgentIntegrations>("agent_launcher_install"),
};

export const ACCESS_LABEL: Record<AgentAccess, string> = { off: "Off", read: "Read", write: "Write", full: "Full" };

const TRIED: Record<string, string> = { upload: "upload", download: "download", mkdir: "make a folder in", cp: "copy", mv: "move", rm: "delete", share: "share", cat: "read", find: "search", du: "measure", ls: "list", stat: "look at" };

/** What a request did (or, when it didn't go through, tried to do), in words. */
export function describeActivity(method: string, ok = true): string {
  if (!ok) return `tried to ${TRIED[method] ?? method}`;
  return (
    {
      upload: "uploaded",
      download: "downloaded",
      mkdir: "made a folder",
      cp: "copied",
      mv: "moved",
      rm: "deleted",
      share: "made a share link for",
      cat: "read",
      find: "searched",
      du: "measured",
      ls: "listed",
      stat: "looked at",
    }[method] ?? method
  );
}
