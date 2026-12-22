import { useRef, useEffect, useState, type FormEvent } from "react";
import {
  MessageSquare,
  Terminal,
  Blocks,
  Plus,
  ArrowUp,
  Square,
  FolderGit2,
  ChevronRight,
  ChevronDown,
  Globe,
  History,
  PanelRight,
  Check,
  X,
  Paperclip,
  GitBranch,
  Search,
  Bug,
  Download,
  Sparkles,
  Trash2,
} from "lucide-react";
import SpaceCanvas from "./SpaceCanvas";
import BootSplash from "./BootSplash";
import GSpaceOverlay, { type GSpaceOpMode } from "./GSpaceOverlay";
import Markdown from "./Markdown";
import { useHubStore, type HubSection } from "./store";

const NAV_ITEMS: { id: HubSection; label: string; icon: typeof MessageSquare }[] = [
  { id: "chat", label: "Chat", icon: MessageSquare },
  { id: "code", label: "g-code", icon: Terminal },
  { id: "gspace", label: "g-space", icon: Blocks },
];

const GCODE_LOGO = [
  " ██████╗         ██████╗  ██████╗ ██████╗ ███████╗",
  "██╔════╝        ██╔════╝ ██╔═══██╗██╔══██╗██╔════╝",
  "██║  ███╗ █████╗██║      ██║   ██║██║  ██║█████╗  ",
  "██║   ██║ ╚════╝██║      ██║   ██║██║  ██║██╔══╝  ",
  "╚██████╔╝       ╚██████╗ ╚██████╔╝██████╔╝███████╗",
  " ╚═════╝         ╚═════╝  ╚═════╝ ╚═════╝ ╚══════╝",
].join("\n");

const GCHAT_LOGO = [
  " ██████╗         ██████╗██╗  ██╗ █████╗ ████████╗",
  "██╔════╝        ██╔════╝██║  ██║██╔══██╗╚══██╔══╝",
  "██║  ███╗ █████╗██║     ███████║███████║   ██║   ",
  "██║   ██║ ╚════╝██║     ██╔══██║██╔══██║   ██║   ",
  "╚██████╔╝       ╚██████╗██║  ██║██║  ██║   ██║   ",
  " ╚═════╝         ╚═════╝╚═╝  ╚═╝╚═╝  ╚═╝   ╚═╝   ",
].join("\n");

const CODE_STARTERS = [
  { label: "Review git diff", prompt: "Review the current git diff for bugs and edge cases", icon: GitBranch },
  { label: "Explain repo", prompt: "Give a concise architecture overview of this repository", icon: Search },
  { label: "Fix a bug", prompt: "Help me track down and fix a bug in this project", icon: Bug },
];

const CHAT_STARTERS = [
  { label: "Explain async Rust", prompt: "Explain how async runtimes work in Rust simply", icon: Search },
  { label: "Design a CLI", prompt: "Help me design a clean architecture for a small CLI tool", icon: GitBranch },
  { label: "Debug an error", prompt: "Help me debug an unexpected error message", icon: Bug },
];

function formatCompact(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) {
    const k = n / 1_000;
    return k >= 100 || k % 1 === 0 ? `${Math.round(k)}k` : `${k.toFixed(1)}k`;
  }
  return String(n);
}

export default function App() {
  const {
    section,
    workspaceCwd,
    activeSessionId,
    model,
    profile,
    contextWindow,
    usedTokens,
    permissionMode,
    isStreaming,
    draft,
    messages,
    sessions,
    checkpoints,
    subagents,
    modules,
    showSubagentsPanel,
    showCheckpointsModal,
    setSection,
    setDraft,
    cyclePermissionMode,
    toggleSubagentsPanel,
    toggleCheckpointsModal,
    toggleThinking,
    toggleTool,
    initBridge,
    openSession,
    removeSession,
    changeWorkspace,
    rollbackTo,
    newConversation,
    cancelRun,
    installModule,
    uninstallModule,
    sendMessage,
  } = useHubStore();

  const [showSplash, setShowSplash] = useState(true);
  const [showWorkspaceModal, setShowWorkspaceModal] = useState(false);
  const [workspaceInput, setWorkspaceInput] = useState(workspaceCwd);
  const [workspaceError, setWorkspaceError] = useState("");
  const [installingMod, setInstallingMod] = useState<string | null>(null);
  const [installError, setInstallError] = useState("");
  const [gspaceOverlay, setGSpaceOverlay] = useState<{
    moduleName: string;
    mode: GSpaceOpMode;
    done: boolean;
    error: string;
  } | null>(null);

  const endRef = useRef<HTMLDivElement>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    void initBridge();
  }, [initBridge]);

  useEffect(() => {
    setWorkspaceInput(workspaceCwd);
  }, [workspaceCwd]);

  useEffect(() => {
    endRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [messages.length]);

  useEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, 160)}px`;
  }, [draft]);

  const handleSubmit = (e?: FormEvent) => {
    e?.preventDefault();
    if (!draft.trim() || isStreaming) return;
    sendMessage(draft);
  };

  const handleSaveWorkspace = async (e: FormEvent) => {
    e.preventDefault();
    setWorkspaceError("");
    try {
      await changeWorkspace(workspaceInput.trim());
      setShowWorkspaceModal(false);
    } catch (err) {
      setWorkspaceError(String(err));
    }
  };

  const handleInstallModule = async (name: string) => {
    setInstallError("");
    setInstallingMod(name);
    setGSpaceOverlay({ moduleName: name, mode: "install", done: false, error: "" });
    try {
      await installModule(name);
      setGSpaceOverlay({ moduleName: name, mode: "install", done: true, error: "" });
    } catch (err) {
      const msg = String(err);
      setInstallError(msg);
      setGSpaceOverlay({ moduleName: name, mode: "install", done: false, error: msg });
    } finally {
      setInstallingMod(null);
    }
  };

  const handleUninstallModule = async (name: string) => {
    setInstallError("");
    setGSpaceOverlay({ moduleName: name, mode: "uninstall", done: false, error: "" });
    try {
      await uninstallModule(name);
      setGSpaceOverlay({ moduleName: name, mode: "uninstall", done: true, error: "" });
    } catch (err) {
      const msg = String(err);
      setInstallError(msg);
      setGSpaceOverlay({ moduleName: name, mode: "uninstall", done: false, error: msg });
    }
  };

  const modeBadgeClass =
    permissionMode === "Ask"
      ? "bg-cyan/15 text-cyan border-cyan/30"
      : permissionMode === "Auto"
      ? "bg-gold/15 text-gold border-gold/30"
      : "bg-rose/15 text-rose border-rose/30";

  const modeDesc =
    permissionMode === "Ask"
      ? "reads auto-allowed · prompts on edits & shell"
      : permissionMode === "Auto"
      ? "workspace edits auto-allowed · prompts on shell"
      : "all workspace tools & shell auto-approved";

  const shortModel = model.includes("/") ? model.split("/").pop()! : model;
  const folderName = workspaceCwd.split(/[/\\]/).filter(Boolean).pop() || workspaceCwd;
  const filteredSessions = sessions.filter((s) =>
    section === "chat" ? s.mode === "chat" : s.mode === "code"
  );
  const starters = section === "chat" ? CHAT_STARTERS : CODE_STARTERS;
  const ctxPct = Math.min(100, Math.round((usedTokens / Math.max(1, contextWindow)) * 100));
  const runningSubs = subagents.filter((s) => s.status === "running").length;

  const composer = (centered: boolean) => (
    <form
      onSubmit={handleSubmit}
      className={`composer-box relative w-full overflow-hidden rounded-xl border border-border bg-surface/95 backdrop-blur-sm ${
        centered ? "max-w-[660px]" : "mx-auto max-w-[740px]"
      }`}
    >
      {isStreaming && (
        <div className="h-[2px] w-full overflow-hidden bg-chrome">
          <div className="gspace-indeterminate h-full w-2/3" />
        </div>
      )}
      <textarea
        ref={textareaRef}
        rows={centered ? 2 : 1}
        value={draft}
        onChange={(e) => setDraft(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && !e.shiftKey) {
            e.preventDefault();
            handleSubmit();
          }
        }}
        placeholder={
          section === "chat"
            ? "Message g-hub..."
            : `Ask g-code in ${folderName}...`
        }
        className="w-full resize-none bg-transparent px-4 pt-3 pb-1.5 text-[14px] leading-relaxed text-text placeholder:text-text-muted outline-none"
      />
      <div className="flex items-center justify-between gap-2 px-3 pb-2.5 pt-1">
        <div className="flex shrink-0 items-center gap-1.5">
          <button
            type="button"
            title="Attach image"
            aria-label="Attach image"
            className="flex h-7 w-7 items-center justify-center rounded-md text-text-muted transition hover:bg-surface-hover hover:text-cyan"
          >
            <Paperclip className="h-3.5 w-3.5" />
          </button>
          {section === "code" && (
            <button
              type="button"
              onClick={cyclePermissionMode}
              title="Cycle permission mode"
              className={`flex h-6 items-center gap-1.5 rounded-md border px-2 text-[11px] font-semibold transition hover:brightness-110 ${modeBadgeClass}`}
            >
              <span>{permissionMode}</span>
            </button>
          )}
        </div>

        <div className="flex min-w-0 flex-1 items-center justify-end gap-2">
          <span
            className="hidden min-w-0 truncate font-mono-code text-[11px] text-text-muted sm:inline"
            title={`${profile}:${model}`}
          >
            {shortModel}
          </span>
          {isStreaming ? (
            <button
              type="button"
              onClick={cancelRun}
              title="Stop run"
              aria-label="Stop run"
              className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-rose text-[#090b16] transition hover:opacity-90"
            >
              <Square className="h-3 w-3 fill-current" />
            </button>
          ) : (
            <button
              type="submit"
              disabled={!draft.trim()}
              title="Send message"
              aria-label="Send message"
              className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-cyan text-[#090b16] transition hover:bg-[#9ee0ff] disabled:bg-surface-active disabled:text-text-muted"
            >
              <ArrowUp className="h-4 w-4 stroke-[2.4]" />
            </button>
          )}
        </div>
      </div>
    </form>
  );

  return (
    <div className="relative flex h-screen w-screen overflow-hidden bg-canvas text-text">
      {showSplash && <BootSplash onDone={() => setShowSplash(false)} />}
      {gspaceOverlay && (
        <GSpaceOverlay
          moduleName={gspaceOverlay.moduleName}
          mode={gspaceOverlay.mode}
          done={gspaceOverlay.done}
          error={gspaceOverlay.error}
          onClose={() => setGSpaceOverlay(null)}
        />
      )}
      {/* Left Navigation Sidebar */}
      <aside className="relative z-10 flex w-[236px] shrink-0 flex-col border-r border-border bg-chrome/95 backdrop-blur-md">
        <div className="flex h-12 items-center justify-between px-4">
          <div className="flex items-center gap-2">
            <Sparkles className="h-4 w-4 text-cyan" />
            <span className="text-[13.5px] font-semibold tracking-[-0.01em] text-text">
              g-hub
            </span>
          </div>
          <span className="tabular-nums font-mono-code text-[10.5px] text-text-muted">
            v0.1.0
          </span>
        </div>

        <div className="px-3 pb-3">
          <button
            onClick={newConversation}
            className="flex h-8 w-full items-center gap-2 rounded-lg border border-border bg-surface px-2.5 text-[12.5px] font-medium text-text transition hover:border-border-strong hover:bg-surface-hover"
          >
            <Plus className="h-3.5 w-3.5 text-cyan" />
            <span>New {section === "chat" ? "chat" : "session"}</span>
          </button>
        </div>

        <nav className="flex flex-col gap-0.5 px-2">
          {NAV_ITEMS.map(({ id, label, icon: Icon }) => {
            const active = section === id;
            return (
              <button
                key={id}
                onClick={() => setSection(id)}
                className={`flex h-8.5 w-full items-center gap-2.5 rounded-lg px-2.5 text-[13px] font-medium transition ${
                  active
                    ? "bg-surface-active text-text ring-1 ring-inset ring-cyan/25"
                    : "text-text-secondary hover:bg-surface hover:text-text"
                }`}
              >
                <Icon
                  className={`h-4 w-4 ${active ? "text-cyan" : "text-text-muted"}`}
                />
                <span>{label}</span>
              </button>
            );
          })}
        </nav>

        <div className="mx-3 my-3 h-px bg-border" />

        <div className="flex-1 overflow-y-auto px-2 pb-3">
          <div className="px-2.5 pb-1.5 text-[11px] font-medium text-text-muted">
            {section === "gspace"
              ? "Modules"
              : section === "chat"
              ? "Recent Chats"
              : "Sessions (shared with TUI)"}
          </div>
          {section === "gspace" ? (
            modules.map((m) => (
              <div
                key={m.name}
                className="flex h-8 items-center justify-between rounded-lg px-2.5 text-[12.5px] text-text-secondary hover:bg-surface"
              >
                <span className="truncate">{m.name}</span>
                <span className="tabular-nums font-mono-code text-[10.5px] text-text-muted">
                  {m.installed ? "ready" : m.version}
                </span>
              </div>
            ))
          ) : filteredSessions.length === 0 ? (
            <div className="px-2.5 py-2 text-[12px] text-text-muted">
              No saved sessions yet
            </div>
          ) : (
            filteredSessions.map((s) => {
              const isActive = s.id === activeSessionId;
              return (
                <div
                  key={s.id}
                  className={`group flex h-8 items-center justify-between gap-1 rounded-lg px-2 text-[12.5px] transition ${
                    isActive
                      ? "bg-surface-active text-text"
                      : "text-text-secondary hover:bg-surface hover:text-text"
                  }`}
                >
                  <button
                    onClick={() => void openSession(s.id)}
                    className="min-w-0 flex-1 truncate text-left"
                    title={`${s.title}${s.cwd ? ` (${s.cwd})` : ""}`}
                  >
                    {s.title}
                  </button>
                  <button
                    onClick={() => void removeSession(s.id)}
                    aria-label={`Delete ${s.title}`}
                    className="hidden shrink-0 rounded p-0.5 text-text-muted hover:text-rose group-hover:block"
                  >
                    <Trash2 className="h-3 w-3" />
                  </button>
                </div>
              );
            })
          )}
        </div>

        {/* Footer with live context ring matching TUI */}
        <div className="border-t border-border px-3 py-2.5">
          <div className="flex items-center justify-between gap-2 rounded-lg bg-surface/70 px-2.5 py-1.5 text-[11.5px]">
            <div className="flex min-w-0 items-center gap-1.5">
              <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-teal" />
              <span className="truncate font-medium text-text">{profile}</span>
            </div>
            <span className="tabular-nums shrink-0 font-mono-code text-[10.5px] text-cyan">
              {formatCompact(usedTokens)}/{formatCompact(contextWindow)} ({ctxPct}%)
            </span>
          </div>
        </div>
      </aside>

      {/* Main Workspace with Live Deep-Space Canvas */}
      <main className="relative flex min-w-0 flex-1 flex-col overflow-hidden">
        <SpaceCanvas />

        <header className="relative z-10 flex h-12 shrink-0 items-center justify-between border-b border-border bg-chrome/70 px-5 backdrop-blur-md">
          <div className="flex min-w-0 items-center gap-2.5">
            <span className="text-[13px] font-semibold text-text">
              {section === "chat"
                ? "Chat"
                : section === "code"
                ? "g-code"
                : "g-space"}
            </span>
            {section === "code" && (
              <button
                onClick={() => setShowWorkspaceModal(true)}
                title={`Change workspace (${workspaceCwd})`}
                className="flex items-center gap-1.5 rounded-md border border-border bg-surface/80 px-2 py-0.5 text-[12px] text-text-secondary transition hover:border-border-strong hover:text-text"
              >
                <FolderGit2 className="h-3.5 w-3.5 text-violet" />
                <span className="truncate">{folderName}</span>
              </button>
            )}
          </div>

          {section === "code" && (
            <div className="flex items-center gap-1.5">
              <button
                onClick={toggleCheckpointsModal}
                title="Rollback Checkpoints"
                className="flex h-7 items-center gap-1.5 rounded-md px-2 text-[12px] font-medium text-text-secondary transition hover:bg-surface hover:text-text"
              >
                <History className="h-3.5 w-3.5 text-violet" />
                <span>Checkpoints</span>
                {checkpoints.length > 0 && (
                  <span className="tabular-nums text-text-muted">
                    {checkpoints.length}
                  </span>
                )}
              </button>
              <button
                onClick={toggleSubagentsPanel}
                title="Sub-Agents"
                className={`flex h-7 items-center gap-1.5 rounded-md px-2 text-[12px] font-medium transition ${
                  showSubagentsPanel
                    ? "bg-surface-active text-cyan"
                    : "text-text-secondary hover:bg-surface hover:text-text"
                }`}
              >
                <PanelRight className="h-3.5 w-3.5" />
                <span>Agents</span>
                {runningSubs > 0 ? (
                  <span className="tabular-nums text-cyan">{runningSubs}</span>
                ) : subagents.length > 0 ? (
                  <span className="tabular-nums text-text-muted">
                    {subagents.length}
                  </span>
                ) : null}
              </button>
            </div>
          )}
        </header>

        {section === "gspace" ? (
          <div className="relative z-10 flex-1 overflow-y-auto px-8 py-10">
            <div className="mx-auto max-w-[760px]">
              <h1 className="text-[22px] font-semibold tracking-[-0.02em] text-text">
                g-space · Modules
              </h1>
              <p className="mt-1.5 text-[13.5px] text-text-secondary">
                Optional add-ons installed into{" "}
                <code className="rounded bg-surface px-1.5 py-0.5 font-mono-code text-[12px] text-cyan">
                  g-space/modules/
                </code>{" "}
                and shared automatically with the TUI.
              </p>

              {installError && (
                <div className="mt-4 rounded-lg border border-rose/30 bg-rose/10 px-4 py-2.5 text-[12.5px] text-rose">
                  {installError}
                </div>
              )}

              <div className="mt-7 divide-y divide-border rounded-xl border border-border bg-surface/85 backdrop-blur-sm">
                {modules.map((m) => (
                  <div
                    key={m.name}
                    className="flex items-center justify-between gap-6 px-5 py-4"
                  >
                    <div className="flex min-w-0 items-start gap-3.5">
                      <div className="mt-0.5 flex h-9 w-9 shrink-0 items-center justify-center rounded-lg border border-cyan/25 bg-cyan/10 text-cyan">
                        <Globe className="h-4 w-4" />
                      </div>
                      <div className="min-w-0">
                        <div className="flex items-center gap-2">
                          <span className="text-[14px] font-semibold text-text">
                            {m.name}
                          </span>
                          <span className="tabular-nums font-mono-code text-[11.5px] text-text-muted">
                            v{m.version}
                          </span>
                        </div>
                        <p className="mt-0.5 text-[13px] leading-relaxed text-text-secondary">
                          {m.description}
                        </p>
                      </div>
                    </div>
                    <div className="flex shrink-0 items-center gap-2">
                      {m.installed ? (
                        <>
                          <span className="flex h-8 items-center gap-1.5 rounded-lg border border-teal/30 bg-teal/10 px-3 text-[12px] font-semibold text-teal">
                            <Check className="h-3.5 w-3.5" />
                            <span>Installed</span>
                          </span>
                          <button
                            onClick={() => void handleUninstallModule(m.name)}
                            title={`Uninstall ${m.name}`}
                            aria-label={`Uninstall ${m.name}`}
                            className="flex h-8 items-center gap-1 rounded-lg border border-border bg-chrome/70 px-2.5 text-[12px] text-text-secondary transition hover:border-rose/40 hover:bg-rose/10 hover:text-rose"
                          >
                            <Trash2 className="h-3.5 w-3.5" />
                            <span>Delete</span>
                          </button>
                        </>
                      ) : (
                        <button
                          disabled={installingMod === m.name}
                          onClick={() => void handleInstallModule(m.name)}
                          className="flex h-8 items-center gap-1.5 rounded-lg bg-cyan px-3.5 text-[12.5px] font-semibold text-[#090b16] transition hover:bg-[#9ee0ff] disabled:opacity-60"
                        >
                          {installingMod === m.name ? (
                            <span>Installing…</span>
                          ) : (
                            <>
                              <Download className="h-3.5 w-3.5" />
                              <span>Install</span>
                            </>
                          )}
                        </button>
                      )}
                    </div>
                  </div>
                ))}
              </div>
            </div>
          </div>
        ) : (
          <div className="relative z-10 flex min-h-0 flex-1">
            <div className="flex min-w-0 flex-1 flex-col">
              {messages.length === 0 ? (
                <div className="flex flex-1 flex-col items-center justify-center px-6 pb-8">
                  <pre
                    aria-label={section === "chat" ? "G-CHAT" : "G-CODE"}
                    className="gcode-ascii-logo font-mono-code mb-2 select-none whitespace-pre text-[10.5px] font-bold leading-[1.05] sm:text-[13.5px]"
                  >
                    {section === "chat" ? GCHAT_LOGO : GCODE_LOGO}
                  </pre>
                  <p className="mb-6 text-[13px] italic text-text-secondary">
                    {section === "chat"
                      ? "lightweight deep-space chat mode"
                      : "lightweight rust-based coding harness"}
                  </p>

                  <div className="mb-6 w-full max-w-[660px] rounded-xl border border-border bg-surface/85 px-5 py-3.5 backdrop-blur-sm">
                    <div className="mb-2 flex items-center justify-between">
                      <span className="text-[12px] font-semibold text-violet">
                        Ready
                      </span>
                      <span className="flex items-center gap-1.5 text-[11px] text-teal">
                        <span className="h-1.5 w-1.5 rounded-full bg-teal" />
                        <span>
                          {section === "chat"
                            ? "Chat mode"
                            : "Workspace attached"}
                        </span>
                      </span>
                    </div>
                    <div className="grid grid-cols-[64px_1fr] gap-y-1.5 text-[12.5px]">
                      <span className="text-text-muted">Model</span>
                      <span className="truncate font-mono-code text-text">
                        {profile}:{model}
                      </span>
                      {section === "code" && (
                        <>
                          <span className="text-text-muted">Mode</span>
                          <div className="flex items-center gap-2">
                            <span
                              className={`inline-flex items-center rounded border px-1.5 py-px text-[11px] font-semibold ${modeBadgeClass}`}
                            >
                              {permissionMode}
                            </span>
                            <span className="text-[12px] text-gold/90">
                              {modeDesc}
                            </span>
                          </div>
                        </>
                      )}
                    </div>
                  </div>

                  {composer(true)}

                  <div className="mt-4 flex flex-wrap items-center justify-center gap-2">
                    {starters.map(({ label, prompt, icon: Icon }) => (
                      <button
                        key={label}
                        onClick={() => sendMessage(prompt)}
                        className="flex h-8 items-center gap-1.5 rounded-lg border border-border bg-surface/65 px-3 text-[12px] text-text-secondary backdrop-blur-sm transition hover:border-cyan/35 hover:bg-surface-hover hover:text-text"
                      >
                        <Icon className="h-3.5 w-3.5 text-cyan/80" />
                        <span>{label}</span>
                      </button>
                    ))}
                  </div>
                </div>
              ) : (
                <>
                  <div className="flex-1 overflow-y-auto px-6 py-8">
                    <div className="mx-auto flex max-w-[740px] flex-col gap-6">
                      {messages.map((m) =>
                        m.role === "user" ? (
                          <div key={m.id} className="flex justify-end">
                            <div className="max-w-[78%] rounded-xl border border-violet/25 bg-surface/90 px-4 py-2.5 text-[14px] leading-relaxed text-text">
                              {m.content}
                            </div>
                          </div>
                        ) : (
                          <div key={m.id} className="flex flex-col gap-2.5">
                            {m.thinking && (
                              <div>
                                <button
                                  onClick={() => toggleThinking(m.id)}
                                  className="inline-flex items-center gap-1.5 rounded-md py-0.5 text-[12.5px] text-text-muted transition hover:text-text-secondary"
                                >
                                  {m.thinkingExpanded ? (
                                    <ChevronDown className="h-3.5 w-3.5 text-violet" />
                                  ) : (
                                    <ChevronRight className="h-3.5 w-3.5" />
                                  )}
                                  <span>thinking</span>
                                </button>
                                {m.thinkingExpanded && (
                                  <div className="mt-1.5 max-h-44 overflow-y-auto rounded-lg border border-border bg-chrome/80 px-3.5 py-2.5 text-[12.5px] italic leading-relaxed text-text-secondary">
                                    {m.thinking}
                                  </div>
                                )}
                              </div>
                            )}

                            {m.tools?.map((t) => (
                              <div
                                key={t.id}
                                className="overflow-hidden rounded-lg border border-border bg-surface/80"
                              >
                                <button
                                  onClick={() => toggleTool(m.id, t.id)}
                                  className="flex h-8 w-full items-center justify-between px-3 text-left text-[12.5px] transition hover:bg-surface-hover"
                                >
                                  <span className="flex min-w-0 items-center gap-2 font-mono-code">
                                    <span className="text-cyan">{t.name}</span>
                                    <span className="truncate text-text-muted">
                                      {t.target}
                                    </span>
                                  </span>
                                  <span
                                    className={
                                      t.status === "error"
                                        ? "text-rose"
                                        : t.status === "running"
                                        ? "text-cyan"
                                        : "text-teal"
                                    }
                                  >
                                    {t.status === "error"
                                      ? "✗"
                                      : t.status === "running"
                                      ? "…"
                                      : "✓"}
                                  </span>
                                </button>
                                {t.expanded && (
                                  <div className="border-t border-border px-3 py-2 text-[12px] text-text-secondary">
                                    {t.summary}
                                  </div>
                                )}
                              </div>
                            ))}

                            {m.content && <Markdown text={m.content} />}
                            {isStreaming &&
                              messages[messages.length - 1]?.id === m.id &&
                              !m.content && (
                                <div className="inline-flex items-center gap-2 py-1 text-[13px] text-text-secondary">
                                  <span className="inline-flex items-center gap-1">
                                    <span className="h-1.5 w-1.5 animate-bounce rounded-full bg-cyan [animation-delay:-0.3s]" />
                                    <span className="h-1.5 w-1.5 animate-bounce rounded-full bg-violet [animation-delay:-0.15s]" />
                                    <span className="h-1.5 w-1.5 animate-bounce rounded-full bg-rose" />
                                  </span>
                                  <span className="italic">
                                    {m.thinking ? "Thinking…" : "Working…"}
                                  </span>
                                </div>
                              )}
                          </div>
                        )
                      )}
                      <div ref={endRef} />
                    </div>
                  </div>

                  <div className="px-6 pb-5 pt-2">{composer(false)}</div>
                </>
              )}
            </div>

            {section === "code" && showSubagentsPanel && (
              <aside className="flex w-[280px] shrink-0 flex-col border-l border-border bg-chrome/95 backdrop-blur-md">
                <div className="flex h-12 items-center justify-between border-b border-border px-4">
                  <span className="text-[12.5px] font-semibold text-text">
                    Sub-Agents
                  </span>
                  <button
                    onClick={toggleSubagentsPanel}
                    aria-label="Close Sub-Agents"
                    className="rounded-md p-1 text-text-secondary transition hover:bg-surface hover:text-text"
                  >
                    <X className="h-3.5 w-3.5" />
                  </button>
                </div>
                <div className="flex-1 overflow-y-auto p-3 text-[12.5px]">
                  {subagents.length === 0 ? (
                    <div className="px-1 py-4 leading-relaxed text-text-muted">
                      No active subagents. Background tasks launched by g-code
                      will appear here with live tool activity.
                    </div>
                  ) : (
                    <div className="flex flex-col gap-2">
                      {subagents.map((sa) => (
                        <div
                          key={sa.id}
                          className="rounded-lg border border-border bg-surface/80 p-2.5"
                        >
                          <div className="flex items-center justify-between gap-2">
                            <span className="truncate font-medium text-text">
                              {sa.label}
                            </span>
                            <span
                              className={`text-[10.5px] font-semibold ${
                                sa.status === "running"
                                  ? "text-cyan"
                                  : sa.status === "error"
                                  ? "text-rose"
                                  : "text-teal"
                              }`}
                            >
                              {sa.status}
                            </span>
                          </div>
                          <div className="mt-1 flex items-center justify-between text-[11px] text-text-muted">
                            <span>{sa.role}</span>
                            <span className="tabular-nums">
                              step {sa.step}/{sa.maxSteps}
                            </span>
                          </div>
                          {sa.lastTool && (
                            <div className="mt-1.5 truncate font-mono-code text-[11px] text-text-secondary">
                              {sa.lastTool}
                            </div>
                          )}
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              </aside>
            )}
          </div>
        )}
      </main>

      {/* Workspace Folder Modal */}
      {showWorkspaceModal && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 backdrop-blur-xs"
          onClick={() => setShowWorkspaceModal(false)}
        >
          <form
            onClick={(e) => e.stopPropagation()}
            onSubmit={handleSaveWorkspace}
            className="w-full max-w-md rounded-xl border border-border bg-surface p-5"
          >
            <h2 className="text-[14px] font-semibold text-text">
              Open Workspace Folder
            </h2>
            <input
              value={workspaceInput}
              onChange={(e) => setWorkspaceInput(e.target.value)}
              placeholder="C:\Github\my-project"
              className="mt-3 w-full rounded-lg border border-border bg-chrome px-3 py-2 font-mono-code text-[12.5px] text-text outline-none focus:border-cyan/50"
            />
            {workspaceError && (
              <p className="mt-2 text-[12px] text-rose">{workspaceError}</p>
            )}
            <div className="mt-4 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setShowWorkspaceModal(false)}
                className="rounded-lg border border-border px-3 py-1.5 text-[12px] text-text-secondary hover:bg-surface-hover"
              >
                Cancel
              </button>
              <button
                type="submit"
                className="rounded-lg bg-cyan px-3.5 py-1.5 text-[12px] font-semibold text-[#090b16] hover:bg-[#9ee0ff]"
              >
                Open
              </button>
            </div>
          </form>
        </div>
      )}

      {/* Rollback Checkpoints Modal */}
      {showCheckpointsModal && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 backdrop-blur-xs"
          onClick={toggleCheckpointsModal}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-lg rounded-xl border border-border bg-surface p-5"
          >
            <div className="flex items-center justify-between">
              <h2 className="text-[14px] font-semibold text-text">
                Rollback Checkpoints
              </h2>
              <button
                onClick={toggleCheckpointsModal}
                aria-label="Close Checkpoints"
                className="rounded p-1 text-text-secondary hover:bg-surface-hover"
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <div className="mt-4 max-h-72 overflow-y-auto">
              {checkpoints.length === 0 ? (
                <p className="py-4 text-[12.5px] text-text-muted">
                  No checkpoints saved yet for this session.
                </p>
              ) : (
                <div className="flex flex-col gap-1.5">
                  {[...checkpoints].reverse().map((cp) => (
                    <button
                      key={cp.index}
                      onClick={() => void rollbackTo(cp.index)}
                      className="flex items-center justify-between rounded-lg border border-border bg-chrome/70 px-3 py-2 text-left text-[12.5px] transition hover:border-cyan/40 hover:bg-surface-hover"
                    >
                      <span className="font-medium text-text">
                        Checkpoint #{cp.index + 1}
                      </span>
                      <span className="font-mono-code text-[11px] text-text-muted">
                        {cp.tree_sha ? `sha: ${cp.tree_sha.slice(0, 7)}` : "chat only"}
                      </span>
                    </button>
                  ))}
                </div>
              )}
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
