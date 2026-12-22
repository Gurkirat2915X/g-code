import { create } from "zustand";
import {
  approveHubTool,
  autoUpdateGSpaceModules,
  cancelHubRun,
  compactHubSession,
  deleteHubSession,
  fetchHubState,
  fetchMcpStatus,
  fetchServices,
  fetchSkills,
  installGSpaceModule,
  isTauri,
  loadHubSession,
  onAgentEvent,
  rollbackHubCheckpoint,
  sendHubPrompt,
  setHubWorkspace,
  startNewSession,
  stopHubService,
  switchHubModel,
  trustMcpWorkspace,
  uninstallGSpaceModule,
  type HubAgentEvent,
  type HubCheckpointInfo,
  type HubMcpServer,
  type HubProfileOption,
  type HubPromptImage,
  type HubServiceItem,
  type HubSkillItem,
} from "./bridge";

export const SLASH_COMMANDS: { cmd: string; desc: string }[] = [
  { cmd: "/new", desc: "Start a new chat session" },
  { cmd: "/chat", desc: "Switch to simple Chat mode (web/chat only)" },
  { cmd: "/code", desc: "Switch back to full g-code coding mode" },
  { cmd: "/compact", desc: "Summarize older context turns (/compact [focus])" },
  { cmd: "/usage", desc: "Show token & context breakdown" },
  { cmd: "/model", desc: "Open provider & model selection page" },
  { cmd: "/mcp", desc: "Inspect MCP servers & trust workspace" },
  { cmd: "/services", desc: "Inspect or stop background services" },
  { cmd: "/skills", desc: "Browse local & global SKILL.md skills" },
  { cmd: "/g-space", desc: "Browse g-space optional modules" },
  { cmd: "/agents", desc: "Toggle live subagents inspector drawer" },
  { cmd: "/checkpoints", desc: "Open rollback checkpoint picker" },
  { cmd: "/rollback", desc: "Alias for /checkpoints" },
  { cmd: "/secret", desc: "Toggle Secret Mode (incognito, no saving)" },
  { cmd: "/ask", desc: "Permission mode: Ask before writes & shell" },
  { cmd: "/auto", desc: "Permission mode: Auto-allow workspace writes" },
  { cmd: "/yolo", desc: "Permission mode: Auto-approve all tools" },
  { cmd: "/review", desc: "Run an independent critic git diff review" },
  { cmd: "/help", desc: "Show all slash commands & shortcuts" },
];

export type HubSection = "chat" | "code" | "gspace";
export type PermissionMode = "Ask" | "Auto" | "Yolo";

export interface ToolCard {
  id: string;
  name: string;
  target: string;
  status: "running" | "done" | "error";
  summary: string;
  diff?: string;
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
  availableProfiles: HubProfileOption[];
  contextWindow: number;
  usedTokens: number;
  tokenBreakdown: { input: number; output: number; cached: number; reasoning: number };
  permissionMode: PermissionMode;
  secretMode: boolean;
  isStreaming: boolean;
  draft: string;
  promptHistory: string[];
  queuedPrompts: string[];
  messages: ChatMessage[];
  sessions: SessionSummary[];
  checkpoints: HubCheckpointInfo[];
  subagents: SubagentItem[];
  modules: GModuleItem[];
  mcpServers: HubMcpServer[];
  services: HubServiceItem[];
  skills: HubSkillItem[];
  showSubagentsPanel: boolean;
  showCheckpointsModal: boolean;
  activeModal: "usage" | "mcp" | "services" | "skills" | "model" | "help" | null;
  bridgeReady: boolean;
  pendingApproval: { id: string; toolName: string; summary: string } | null;
  setSection: (s: HubSection) => void;
  setDraft: (d: string) => void;
  setPermissionMode: (m: PermissionMode) => void;
  cyclePermissionMode: () => void;
  toggleSecretMode: () => void;
  toggleSubagentsPanel: () => void;
  toggleCheckpointsModal: () => void;
  openModal: (m: "usage" | "mcp" | "services" | "skills" | "model" | "help" | null) => void;
  refreshMcp: () => Promise<void>;
  trustWorkspaceMcp: () => Promise<void>;
  refreshServices: () => Promise<void>;
  stopService: (name: string) => Promise<void>;
  refreshSkills: () => Promise<void>;
  compactContext: (focus?: string) => Promise<void>;
  executeSlashCommand: (raw: string) => boolean;
  toggleThinking: (id: string) => void;
  toggleTool: (msgId: string, toolId: string) => void;
  initBridge: () => Promise<void>;
  openSession: (id: string) => Promise<void>;
  removeSession: (id: string) => Promise<void>;
  changeWorkspace: (cwd: string) => Promise<void>;
  rollbackTo: (checkpointIndex: number) => Promise<void>;
  newConversation: () => void;
  cancelRun: () => void;
  respondApproval: (decision: "allow" | "deny") => Promise<void>;
  switchModel: (profile: string, model: string) => Promise<void>;
  removeQueuedPrompt: (idx: number) => void;
  sendQueuedNow: (idx: number) => void;
  installModule: (name: string) => Promise<void>;
  uninstallModule: (name: string) => Promise<void>;
  sendMessage: (text: string, images?: HubPromptImage[]) => void;
}

const MODES: PermissionMode[] = ["Ask", "Auto", "Yolo"];

export const useHubStore = create<HubState>((set, get) => ({
  section: "code",
  workspaceCwd: "C:\\Github\\g-code",
  activeSessionId: null,
  model: "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning",
  profile: "nvidia",
  availableProfiles: [],
  contextWindow: 128000,
  usedTokens: 0,
  tokenBreakdown: { input: 0, output: 0, cached: 0, reasoning: 0 },
  permissionMode: "Auto",
  secretMode: false,
  isStreaming: false,
  draft: "",
  promptHistory: [],
  queuedPrompts: [],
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
  mcpServers: [],
  services: [],
  skills: [],
  showSubagentsPanel: false,
  showCheckpointsModal: false,
  activeModal: null,
  bridgeReady: false,
  pendingApproval: null,

  setSection: (section) => set({ section }),
  setDraft: (draft) => set({ draft }),
  setPermissionMode: (permissionMode) => set({ permissionMode }),
  cyclePermissionMode: () =>
    set((s) => ({
      permissionMode: MODES[(MODES.indexOf(s.permissionMode) + 1) % MODES.length],
    })),
  toggleSecretMode: () => set((s) => ({ secretMode: !s.secretMode })),
  openModal: (activeModal) => {
    set({ activeModal });
    if (activeModal === "mcp") void get().refreshMcp();
    if (activeModal === "services") void get().refreshServices();
    if (activeModal === "skills") void get().refreshSkills();
  },
  refreshMcp: async () => {
    const mcpServers = await fetchMcpStatus().catch(() => []);
    set({ mcpServers });
  },
  trustWorkspaceMcp: async () => {
    await trustMcpWorkspace();
    await get().refreshMcp();
  },
  refreshServices: async () => {
    const services = await fetchServices().catch(() => []);
    set({ services });
  },
  stopService: async (name) => {
    await stopHubService(name);
    await get().refreshServices();
  },
  refreshSkills: async () => {
    const skills = await fetchSkills().catch(() => []);
    set({ skills });
  },
  compactContext: async (focus) => {
    if (!isTauri()) return;
    try {
      const res = await compactHubSession(focus);
      set((s) => ({
        messages: [
          ...s.messages,
          {
            id: `sys-${Date.now()}`,
            role: "system",
            content: `Compacted context (${res.tokens_before} → ${res.tokens_after} tokens).`,
          },
        ],
      }));
    } catch (err) {
      set((s) => ({
        messages: [
          ...s.messages,
          { id: `sys-${Date.now()}`, role: "system", content: `Compact failed: ${String(err)}` },
        ],
      }));
    }
  },
  executeSlashCommand: (raw) => {
    const trimmed = raw.trim();
    if (!trimmed.startsWith("/")) return false;
    const [cmdRaw, ...rest] = trimmed.split(/\s+/);
    const cmd = cmdRaw.toLowerCase();
    const arg = rest.join(" ").trim();
    switch (cmd) {
      case "/new":
        get().newConversation();
        break;
      case "/chat":
        set({ section: "chat", draft: "" });
        break;
      case "/code":
        set({ section: "code", draft: "" });
        break;
      case "/g-space":
      case "/modules":
        set({ section: "gspace", draft: "" });
        break;
      case "/agents":
        set((s) => ({ showSubagentsPanel: !s.showSubagentsPanel, section: "code", draft: "" }));
        break;
      case "/checkpoints":
      case "/rollback":
        set({ showCheckpointsModal: true, draft: "" });
        break;
      case "/usage":
      case "/tokens":
        get().openModal("usage");
        set({ draft: "" });
        break;
      case "/model":
        get().openModal("model");
        set({ draft: "" });
        break;
      case "/mcp":
        get().openModal("mcp");
        set({ draft: "" });
        break;
      case "/services":
        get().openModal("services");
        set({ draft: "" });
        break;
      case "/skills":
        get().openModal("skills");
        set({ draft: "" });
        break;
      case "/help":
        get().openModal("help");
        set({ draft: "" });
        break;
      case "/secret":
        get().toggleSecretMode();
        set({ draft: "" });
        break;
      case "/ask":
        set({ permissionMode: "Ask", draft: "" });
        break;
      case "/auto":
        set({ permissionMode: "Auto", draft: "" });
        break;
      case "/yolo":
        set({ permissionMode: "Yolo", draft: "" });
        break;
      case "/compact":
        set({ draft: "" });
        void get().compactContext(arg || undefined);
        break;
      case "/review":
        set({ draft: "" });
        get().sendMessage("Review the current git diff for bugs, regressions, and edge cases.");
        break;
      default:
        return false;
    }
    return true;
  },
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
        availableProfiles: snap.profiles ?? [],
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
          // Refresh sidebar session list so newly created chats appear immediately.
          void fetchHubState().then((fresh) => {
            if (!fresh) return;
            set({
              sessions: fresh.sessions.map((s) => ({
                id: s.id,
                title: s.title,
                cwd: s.cwd,
                updatedAt: s.updated_at ? new Date(s.updated_at * 1000).toLocaleDateString() : "",
                mode: s.cwd ? "code" : "chat",
              })),
            });
          });
          break;
        case "approval_needed":
          set({
            pendingApproval: {
              id: ev.id,
              toolName: ev.tool_name,
              summary: ev.summary,
            },
          });
          break;
        case "usage":
          set({
            usedTokens: ev.input_tokens + ev.output_tokens,
            tokenBreakdown: {
              input: ev.input_tokens,
              output: ev.output_tokens,
              cached: ev.cached_tokens,
              reasoning: ev.reasoning_tokens,
            },
          });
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
                      diff: ev.diff ?? t.diff,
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
        case "cancelled": {
          const next = get().queuedPrompts[0];
          set((s) => ({
            isStreaming: false,
            pendingApproval: null,
            queuedPrompts: next ? s.queuedPrompts.slice(1) : s.queuedPrompts,
          }));
          if (next) {
            queueMicrotask(() => get().sendMessage(next));
          }
          break;
        }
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
            return { messages: msgs, isStreaming: false, pendingApproval: null };
          });
          break;
      }
    });
  },

  openSession: async (id) => {
    if (!isTauri()) return;
    set({ activeSessionId: id });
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
    set({ pendingApproval: null });
    void cancelHubRun();
  },

  respondApproval: async (decision) => {
    const pending = get().pendingApproval;
    if (!pending) return;
    set({ pendingApproval: null });
    await approveHubTool(pending.id, decision);
  },

  switchModel: async (profile, model) => {
    if (!isTauri()) {
      set({ profile, model });
      return;
    }
    const res = await switchHubModel(profile, model);
    set({
      profile: res.profile,
      model: res.model,
      contextWindow: res.context_window,
    });
  },

  removeQueuedPrompt: (idx) =>
    set((s) => ({ queuedPrompts: s.queuedPrompts.filter((_, i) => i !== idx) })),

  sendQueuedNow: (idx) => {
    const item = get().queuedPrompts[idx];
    if (!item) return;
    set((s) => ({ queuedPrompts: s.queuedPrompts.filter((_, i) => i !== idx) }));
    if (get().isStreaming) {
      void cancelHubRun();
    }
    // Dispatch immediately on next tick.
    set({ isStreaming: false });
    get().sendMessage(item);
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

  sendMessage: (raw, images = []) => {
    const text = raw.trim();
    if (!text && images.length === 0) return;
    if (get().isStreaming) {
      if (text) {
        set((s) => ({
          queuedPrompts: [...s.queuedPrompts, text],
          draft: "",
        }));
      }
      return;
    }
    const { section, workspaceCwd, permissionMode, secretMode } = get();
    if (text) {
      set((s) => ({
        promptHistory: [text, ...s.promptHistory.filter((h) => h !== text)].slice(0, 100),
      }));
    }

    const userMsg: ChatMessage = {
      id: `u-${Date.now()}`,
      role: "user",
      content: text || `[${images.length} image(s) attached]`,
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
      void sendHubPrompt(
        text,
        workspaceCwd,
        permissionMode,
        section === "chat",
        images,
        secretMode
      ).catch((err) => {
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
