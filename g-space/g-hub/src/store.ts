import { create } from "zustand";
import {
  autoUpdateGSpaceModules,
  cancelHubRun,
  deleteHubSession,
  fetchHubState,
  installGSpaceModule,
  isTauri,
  loadHubSession,
  onAgentEvent,
  rollbackHubCheckpoint,
  sendHubPrompt,
  setHubWorkspace,
  startNewSession,
  uninstallGSpaceModule,
  type HubAgentEvent,
  type HubCheckpointInfo,
} from "./bridge";

export type HubSection = "chat" | "code" | "gspace";
export type PermissionMode = "Ask" | "Auto" | "Yolo";

export interface ToolCard {
  id: string;
  name: string;
  target: string;
  status: "running" | "done" | "error";
  summary: string;
  expanded?: boolean;
}

export interface ChatMessage {
  id: string;
  role: "user" | "assistant" | "system";
  content: string;
  thinking?: string;
  thinkingExpanded?: boolean;
  tools?: ToolCard[];
}

export interface SessionSummary {
  id: string;
  title: string;
  cwd: string;
  updatedAt: string;
  mode: "chat" | "code";
}

export interface GModuleItem {
  name: string;
  version: string;
  description: string;
  installed: boolean;
  mcpEnabled: boolean;
}

export interface SubagentItem {
  id: string;
  role: "explore" | "review" | "plan" | "general";
  label: string;
  step: number;
  maxSteps: number;
  status: "running" | "done" | "error";
  lastTool: string;
  activityLog?: string[];
  outputPreview?: string;
}

interface HubState {
  section: HubSection;
  workspaceCwd: string;
  activeSessionId: string | null;
  model: string;
  profile: string;
  contextWindow: number;
  usedTokens: number;
  permissionMode: PermissionMode;
  isStreaming: boolean;
  draft: string;
  messages: ChatMessage[];
  sessions: SessionSummary[];
  checkpoints: HubCheckpointInfo[];
  subagents: SubagentItem[];
  modules: GModuleItem[];
  showSubagentsPanel: boolean;
  showCheckpointsModal: boolean;
  bridgeReady: boolean;
  setSection: (s: HubSection) => void;
  setDraft: (d: string) => void;
  cyclePermissionMode: () => void;
  toggleSubagentsPanel: () => void;
  toggleCheckpointsModal: () => void;
  toggleThinking: (id: string) => void;
  toggleTool: (msgId: string, toolId: string) => void;
  initBridge: () => Promise<void>;
  openSession: (id: string) => Promise<void>;
  removeSession: (id: string) => Promise<void>;
  changeWorkspace: (cwd: string) => Promise<void>;
  rollbackTo: (checkpointIndex: number) => Promise<void>;
  newConversation: () => void;
  cancelRun: () => void;
  installModule: (name: string) => Promise<void>;
  uninstallModule: (name: string) => Promise<void>;
  sendMessage: (text: string) => void;
}

const MODES: PermissionMode[] = ["Ask", "Auto", "Yolo"];

export const useHubStore = create<HubState>((set, get) => ({
  section: "code",
  workspaceCwd: "C:\\Github\\g-code",
  activeSessionId: null,
  model: "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning",
  profile: "nvidia",
  contextWindow: 128000,
  usedTokens: 0,
  permissionMode: "Auto",
  isStreaming: false,
  draft: "",
  messages: [],
  sessions: [],
  checkpoints: [],
  subagents: [],
  modules: [
    {
      name: "g-code-browser",
      version: "0.1.0",
      description:
        "Lets the agent open websites, click buttons, check console errors, and take screenshots.",
      installed: false,
      mcpEnabled: false,
    },
  ],
  showSubagentsPanel: false,
  showCheckpointsModal: false,
  bridgeReady: false,

  setSection: (section) => set({ section }),
  setDraft: (draft) => set({ draft }),
  cyclePermissionMode: () =>
    set((s) => ({
      permissionMode: MODES[(MODES.indexOf(s.permissionMode) + 1) % MODES.length],
    })),
  toggleSubagentsPanel: () =>
    set((s) => ({ showSubagentsPanel: !s.showSubagentsPanel })),
  toggleCheckpointsModal: () =>
    set((s) => ({ showCheckpointsModal: !s.showCheckpointsModal })),
  toggleThinking: (id) =>
    set((s) => ({
      messages: s.messages.map((m) =>
        m.id === id ? { ...m, thinkingExpanded: !m.thinkingExpanded } : m
      ),
    })),
  toggleTool: (msgId, toolId) =>
    set((s) => ({
      messages: s.messages.map((m) =>
        m.id === msgId
          ? {
              ...m,
              tools: m.tools?.map((t) =>
                t.id === toolId ? { ...t, expanded: !t.expanded } : t
              ),
            }
          : m
      ),
    })),

  initBridge: async () => {
    if (get().bridgeReady || !isTauri()) return;
    const snap = await fetchHubState();
    if (snap) {
      set({
        profile: snap.profile,
        model: snap.model,
        contextWindow: snap.context_window,
        activeSessionId: snap.active_session_id,
        workspaceCwd: snap.cwd || get().workspaceCwd,
        modules: snap.modules.map((m) => ({
          name: m.name,
          version: m.version,
          description: m.description,
          installed: m.installed,
          mcpEnabled: m.mcp_enabled,
        })),
        sessions: snap.sessions.map((s) => ({
          id: s.id,
          title: s.title,
          cwd: s.cwd,
          updatedAt: s.updated_at ? new Date(s.updated_at * 1000).toLocaleDateString() : "",
          mode: s.cwd ? "code" : "chat",
        })),
        bridgeReady: true,
      });

      // Silently check & auto-update installed g-space tools in the background.
      void autoUpdateGSpaceModules()
        .then(async (updated) => {
          if (updated.length === 0) return;
          const fresh = await fetchHubState();
          if (fresh) {
            set({
              modules: fresh.modules.map((m) => ({
                name: m.name,
                version: m.version,
                description: m.description,
                installed: m.installed,
                mcpEnabled: m.mcp_enabled,
              })),
            });
          }
        })
        .catch(() => {
          // Offline or rate-limited: ignore silently on startup.
        });
    }

    await onAgentEvent((ev: HubAgentEvent) => {
      switch (ev.type) {
        case "session_started":
          set((s) => ({
            activeSessionId: ev.id,
            workspaceCwd: ev.cwd || s.workspaceCwd,
          }));
          break;
        case "usage":
          set({ usedTokens: ev.input_tokens + ev.output_tokens });
          break;
        case "thinking_delta":
          set((s) => {
            const msgs = [...s.messages];
            const last = msgs[msgs.length - 1];
            if (last?.role === "assistant") {
              msgs[msgs.length - 1] = {
                ...last,
                thinking: (last.thinking ?? "") + ev.text,
              };
            }
            return { messages: msgs };
          });
          break;
        case "text_delta":
          set((s) => {
            const msgs = [...s.messages];
            const last = msgs[msgs.length - 1];
            if (last?.role === "assistant") {
              msgs[msgs.length - 1] = { ...last, content: last.content + ev.text };
            }
            return { messages: msgs };
          });
          break;
        case "tool_started":
          set((s) => {
            const msgs = [...s.messages];
            const last = msgs[msgs.length - 1];
            if (last?.role === "assistant") {
              const tools: ToolCard[] = [
                ...(last.tools ?? []),
                {
                  id: ev.id,
                  name: ev.name,
                  target: ev.target,
                  status: "running",
                  summary: "running…",
                },
              ];
              msgs[msgs.length - 1] = { ...last, tools };
            }
            return { messages: msgs };
          });
          break;
        case "tool_finished":
          set((s) => {
            const msgs = [...s.messages];
            const last = msgs[msgs.length - 1];
            if (last?.role === "assistant") {
              const tools = (last.tools ?? []).map((t) =>
                t.id === ev.id
                  ? {
                      ...t,
                      status: (ev.is_error ? "error" : "done") as ToolCard["status"],
                      summary: ev.summary,
                    }
                  : t
              );
              msgs[msgs.length - 1] = { ...last, tools };
            }
            return { messages: msgs };
          });
          break;
        case "subagent_updated":
          set((s) => {
            const item: SubagentItem = {
              id: ev.id,
              role: (["explore", "review", "plan", "general"].includes(ev.role)
                ? ev.role
                : "explore") as SubagentItem["role"],
              label: ev.label,
              step: ev.step,
              maxSteps: ev.max_steps,
              status: ev.running ? "running" : ev.is_error ? "error" : "done",
              lastTool: ev.last_tool,
              activityLog: ev.activity_log,
              outputPreview: ev.output_preview,
            };
            const exists = s.subagents.some((x) => x.id === ev.id);
            const subagents = exists
              ? s.subagents.map((x) => (x.id === ev.id ? item : x))
              : [...s.subagents, item];
            return { subagents: subagents.slice(-40) };
          });
          break;
        case "completed":
        case "cancelled":
          set({ isStreaming: false });
          break;
        case "failed":
          set((s) => {
            const msgs = [...s.messages];
            const last = msgs[msgs.length - 1];
            if (last?.role === "assistant") {
              msgs[msgs.length - 1] = {
                ...last,
                content: last.content
                  ? `${last.content}\n\nError: ${ev.error}`
                  : `Error: ${ev.error}`,
              };
            }
            return { messages: msgs, isStreaming: false };
          });
          break;
      }
    });
  },

  openSession: async (id) => {
    if (!isTauri()) return;
    const loaded = await loadHubSession(id);
    // Collapse consecutive assistant turns (e.g. multi-step thinking traces) into one clean bubble.
    const merged: ChatMessage[] = [];
    loaded.messages.forEach((m, idx) => {
      const prev = merged[merged.length - 1];
      if (m.role === "assistant" && prev && prev.role === "assistant") {
        const nextThinking = [prev.thinking, m.thinking].filter(Boolean).join("\n\n---\n\n");
        const nextContent = [prev.content, m.content].filter(Boolean).join("\n\n");
        merged[merged.length - 1] = {
          ...prev,
          thinking: nextThinking || undefined,
          content: nextContent,
        };
      } else {
        merged.push({
          id: `${loaded.id}-${idx}`,
          role: m.role,
          content: m.content,
          thinking: m.thinking || undefined,
          thinkingExpanded: false,
        });
      }
    });

    set({
      activeSessionId: loaded.id,
      workspaceCwd: loaded.cwd || get().workspaceCwd,
      profile: loaded.profile || get().profile,
      model: loaded.model || get().model,
      contextWindow: loaded.context_window,
      section: loaded.cwd ? "code" : "chat",
      checkpoints: loaded.checkpoints,
      messages: merged,
    });
  },

  removeSession: async (id) => {
    if (!isTauri()) return;
    await deleteHubSession(id);
    set((s) => ({
      sessions: s.sessions.filter((x) => x.id !== id),
      activeSessionId: s.activeSessionId === id ? null : s.activeSessionId,
      messages: s.activeSessionId === id ? [] : s.messages,
    }));
  },

  changeWorkspace: async (cwd) => {
    if (!isTauri()) {
      set({ workspaceCwd: cwd });
      return;
    }
    const normalized = await setHubWorkspace(cwd);
    set({ workspaceCwd: normalized });
  },

  rollbackTo: async (checkpointIndex) => {
    if (!isTauri()) return;
    await rollbackHubCheckpoint(checkpointIndex);
    const sid = get().activeSessionId;
    if (sid) {
      await get().openSession(sid);
    }
    set({ showCheckpointsModal: false });
  },

  newConversation: () => {
    void startNewSession();
    set({
      messages: [],
      checkpoints: [],
      activeSessionId: null,
      usedTokens: 0,
      draft: "",
      isStreaming: false,
      subagents: [],
    });
  },

  cancelRun: () => {
    void cancelHubRun();
  },

  installModule: async (name) => {
    if (!isTauri()) {
      set((s) => ({
        modules: s.modules.map((m) =>
          m.name === name ? { ...m, installed: true, mcpEnabled: true } : m
        ),
      }));
      return;
    }
    await installGSpaceModule(name);
    set((s) => ({
      modules: s.modules.map((m) =>
        m.name === name ? { ...m, installed: true, mcpEnabled: true } : m
      ),
    }));
  },

  uninstallModule: async (name) => {
    if (isTauri()) {
      await uninstallGSpaceModule(name);
    }
    set((s) => ({
      modules: s.modules.map((m) =>
        m.name === name ? { ...m, installed: false, mcpEnabled: false } : m
      ),
    }));
  },

  sendMessage: (raw) => {
    const text = raw.trim();
    if (!text || get().isStreaming) return;
    const { section, workspaceCwd, permissionMode } = get();

    const userMsg: ChatMessage = {
      id: `u-${Date.now()}`,
      role: "user",
      content: text,
    };

    if (isTauri()) {
      const assistantMsg: ChatMessage = {
        id: `a-${Date.now() + 1}`,
        role: "assistant",
        content: "",
        thinking: "",
        tools: [],
      };
      set((s) => ({
        messages: [...s.messages, userMsg, assistantMsg],
        draft: "",
        isStreaming: true,
      }));
      void sendHubPrompt(text, workspaceCwd, permissionMode, section === "chat").catch((err) => {
        set((s) => {
          const msgs = [...s.messages];
          const last = msgs[msgs.length - 1];
          if (last?.role === "assistant") {
            msgs[msgs.length - 1] = {
              ...last,
              content: `Error: ${String(err)}`,
            };
          }
          return { messages: msgs, isStreaming: false };
        });
      });
      return;
    }

    // Browser preview fallback when running `bun run dev` without Tauri shell
    const assistantMsg: ChatMessage = {
      id: `a-${Date.now() + 1}`,
      role: "assistant",
      thinking:
        "Running in Vite browser preview mode. Launch via Tauri (`bun run tauri dev`) to stream directly from g-code-core.",
      thinkingExpanded: false,
      tools:
        section === "code"
          ? [
              {
                id: "t-1",
                name: "read_file",
                target: "src/App.tsx",
                status: "done",
                summary: "Preview tool card inside g-hub",
              },
            ]
          : undefined,
      content:
        "Preview mode active — the **Tauri v2 + `g-code-core`** Rust bridge (`src-tauri/`) is wired and ready to run natively with `bun run tauri dev`.",
    };
    set((s) => ({
      messages: [...s.messages, userMsg, assistantMsg],
      draft: "",
    }));
  },
}));
