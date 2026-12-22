import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface HubModuleInfo {
  name: string;
  version: string;
  description: string;
  installed: boolean;
  mcp_enabled: boolean;
}

export interface HubSessionInfo {
  id: string;
  title: string;
  cwd: string;
  profile: string;
  model: string;
  turn_count: number;
  updated_at: number;
}

export interface HubLoadedMessage {
  role: "user" | "assistant";
  thinking: string;
  content: string;
}

export interface HubCheckpointInfo {
  index: number;
  tree_sha: string | null;
  history_len: number;
  entries_len: number;
}

export interface HubLoadedSession {
  id: string;
  title: string;
  cwd: string;
  profile: string;
  model: string;
  context_window: number;
  messages: HubLoadedMessage[];
  checkpoints: HubCheckpointInfo[];
}

export interface HubStateSnapshot {
  profile: string;
  model: string;
  context_window: number;
  cwd: string;
  active_session_id: string | null;
  modules: HubModuleInfo[];
  sessions: HubSessionInfo[];
}

export type HubAgentEvent =
  | { type: "session_started"; id: string; cwd: string }
  | { type: "thinking_delta"; text: string }
  | { type: "text_delta"; text: string }
  | { type: "tool_started"; id: string; name: string; target: string }
  | {
      type: "tool_finished";
      id: string;
      name: string;
      summary: string;
      is_error: boolean;
    }
  | {
      type: "subagent_updated";
      id: string;
      role: string;
      label: string;
      step: number;
      max_steps: number;
      running: boolean;
      is_error: boolean;
      last_tool: string;
      summary: string;
      activity_log: string[];
      output_preview: string;
    }
  | {
      type: "usage";
      input_tokens: number;
      output_tokens: number;
      cached_tokens: number;
      reasoning_tokens: number;
    }
  | { type: "completed"; steps: number }
  | { type: "cancelled"; steps: number }
  | { type: "failed"; error: string }
  | { type: "status_notice"; text: string };

/** True when running inside the real Tauri v2 desktop shell. */
export function isTauri(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export async function fetchHubState(): Promise<HubStateSnapshot | null> {
  if (!isTauri()) return null;
  return invoke<HubStateSnapshot>("get_hub_state");
}

export async function loadHubSession(
  sessionId: string
): Promise<HubLoadedSession> {
  return invoke<HubLoadedSession>("load_session", { sessionId });
}

export async function deleteHubSession(sessionId: string): Promise<void> {
  await invoke("delete_session", { sessionId });
}

export async function setHubWorkspace(cwd: string): Promise<string> {
  return invoke<string>("set_workspace", { cwd });
}

export async function rollbackHubCheckpoint(
  checkpointIndex: number
): Promise<string> {
  return invoke<string>("rollback_checkpoint", { checkpointIndex });
}

export async function startNewSession(): Promise<void> {
  if (!isTauri()) return;
  await invoke("new_session");
}

export async function sendHubPrompt(
  prompt: string,
  cwd: string,
  mode: string,
  chatOnly = false
): Promise<void> {
  if (!isTauri()) return;
  await invoke("send_prompt", { prompt, cwd, mode, chatOnly });
}

export async function cancelHubRun(): Promise<void> {
  if (!isTauri()) return;
  await invoke("cancel_run");
}

export interface GModuleUpdateInfo {
  module: string;
  installed_tag: string | null;
  latest_tag: string;
  asset_name: string;
  size_bytes: number;
}

export async function autoUpdateGSpaceModules(): Promise<GModuleUpdateInfo[]> {
  if (!isTauri()) return [];
  return invoke<GModuleUpdateInfo[]>("auto_update_gspace_modules");
}

export async function installGSpaceModule(moduleName: string): Promise<string> {
  return invoke<string>("install_gspace_module", { moduleName });
}

export async function uninstallGSpaceModule(moduleName: string): Promise<void> {
  await invoke("uninstall_gspace_module", { moduleName });
}

export async function onAgentEvent(
  handler: (ev: HubAgentEvent) => void
): Promise<UnlistenFn | null> {
  if (!isTauri()) return null;
  return listen<HubAgentEvent>("agent-event", (event) => handler(event.payload));
}
