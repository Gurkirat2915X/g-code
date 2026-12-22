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

export interface HubProfileOption {
  profile: string;
  model: string;
  has_key?: boolean;
}

export interface HubModelEntry {
  id: string;
  display_name?: string;
}

export interface HubStateSnapshot {
  profile: string;
  model: string;
  context_window: number;
  cwd: string;
  active_session_id: string | null;
  profiles?: HubProfileOption[];
  modules: HubModuleInfo[];
  sessions: HubSessionInfo[];
}

export interface HubPromptImage {
  media_type: string;
  data_base64: string;
  label?: string;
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
      diff?: string;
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
  | { type: "approval_needed"; id: string; tool_name: string; summary: string }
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

export async function pickHubFolder(): Promise<string | null> {
  if (!isTauri()) return null;
  return invoke<string | null>("pick_folder");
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

export interface HubMcpServer {
  name: string;
  status: string;
  source: string;
  tool_count: number;
  error?: string;
}

export interface HubServiceItem {
  name: string;
  command: string;
  status: string;
  running: boolean;
}

export interface HubSkillItem {
  name: string;
  description: string;
  scope: string;
}

export async function fetchMcpStatus(): Promise<HubMcpServer[]> {
  if (!isTauri()) return [];
  return invoke<HubMcpServer[]>("get_mcp_status");
}

export async function trustMcpWorkspace(): Promise<void> {
  if (!isTauri()) return;
  await invoke("trust_mcp_workspace");
}

export async function fetchServices(): Promise<HubServiceItem[]> {
  if (!isTauri()) return [];
  return invoke<HubServiceItem[]>("get_services");
}

export async function stopHubService(name: string): Promise<void> {
  if (!isTauri()) return;
  await invoke("stop_service", { name });
}

export async function fetchSkills(): Promise<HubSkillItem[]> {
  if (!isTauri()) return [];
  return invoke<HubSkillItem[]>("get_skills");
}

export async function compactHubSession(
  focus?: string
): Promise<{ tokens_before: number; tokens_after: number }> {
  return invoke("compact_session", { focus });
}

export async function sendHubPrompt(
  prompt: string,
  cwd: string,
  mode: string,
  chatOnly = false,
  images: HubPromptImage[] = [],
  secretMode = false
): Promise<void> {
  if (!isTauri()) return;
  await invoke("send_prompt", { prompt, cwd, mode, chatOnly, secretMode, images });
}

export async function fetchProviderModels(
  profile: string
): Promise<HubModelEntry[]> {
  if (!isTauri()) return [];
  return invoke<HubModelEntry[]>("list_provider_models", { profile });
}

export async function switchHubModel(
  profile: string,
  model: string
): Promise<{ profile: string; model: string; context_window: number }> {
  return invoke("switch_model", { profile, model });
}

export async function cancelHubRun(): Promise<void> {
  if (!isTauri()) return;
  await invoke("cancel_run");
}

export async function approveHubTool(
  id: string,
  decision: "allow" | "deny",
  reason?: string
): Promise<void> {
  if (!isTauri()) return;
  await invoke("approve_tool", { id, decision, reason });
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
