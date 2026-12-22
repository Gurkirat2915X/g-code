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
  Trash2,
} from "lucide-react";
import SpaceCanvas from "./SpaceCanvas";
import BootSplash from "./BootSplash";
import GSpaceOverlay, { type GSpaceOpMode } from "./GSpaceOverlay";
import Markdown from "./Markdown";
import Modals from "./Modals";
import { SLASH_COMMANDS, useHubStore, type HubSection } from "./store";
import { pickHubFolder, type HubPromptImage } from "./bridge";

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

function formatSessionTitle(raw: string): string {
  const cleaned = raw.replace(/\s+/g, " ").replace(/^["'`]+|["'`]+$/g, "").trim();
  if (!cleaned) return "New conversation";
  const capped = cleaned.length > 42 ? `${cleaned.slice(0, 41).trimEnd()}…` : cleaned;
  return capped.charAt(0).toUpperCase() + capped.slice(1);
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
    secretMode,
    isStreaming,
    draft,
    promptHistory,
    queuedPrompts,
    messages,
    sessions,
    checkpoints,
    subagents,
    modules,
    showSubagentsPanel,
    showCheckpointsModal,
    pendingApproval,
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
    respondApproval,
    openModal,
    executeSlashCommand,
    removeQueuedPrompt,
    sendQueuedNow,
    rollbackTo,
    newConversation,
    cancelRun,
    installModule,
    uninstallModule,
    sendMessage,
  } = useHubStore();

  const [showSplash, setShowSplash] = useState(true);
  const [showWorkspaceModal, setShowWorkspaceModal] = useState(false);
  const [collapsedFolders, setCollapsedFolders] = useState<Record<string, boolean>>({});
  const [slashIdx, setSlashIdx] = useState(0);
  const [histIdx, setHistIdx] = useState(-1);
  const [attachedImages, setAttachedImages] = useState<HubPromptImage[]>([]);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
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

  const slashMatches = draft.startsWith("/") && !draft.includes(" ")
    ? SLASH_COMMANDS.filter((c) => c.cmd.startsWith(draft.toLowerCase()))
    : [];

  const handleSubmit = (e?: FormEvent) => {
    e?.preventDefault();
    const trimmed = draft.trim();
    if (trimmed.startsWith("/") && executeSlashCommand(trimmed)) {
      setSlashIdx(0);
      setHistIdx(-1);
      return;
    }
    if (!trimmed && attachedImages.length === 0) return;
    sendMessage(draft, attachedImages);
    setHistIdx(-1);
    if (!isStreaming) {
      setAttachedImages([]);
    }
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
    section === "chat" ? !s.cwd || s.mode === "chat" : s.mode === "code"
  );
  const starters = section === "chat" ? CHAT_STARTERS : CODE_STARTERS;
  const ctxPct = Math.min(100, Math.round((usedTokens / Math.max(1, contextWindow)) * 100));
  const runningSubs = subagents.filter((s) => s.status === "running").length;

  const composer = (centered: boolean) => (
    <div
      className={`relative w-full ${
        centered ? "max-w-[660px]" : "mx-auto max-w-[740px]"
      }`}
    >
      {slashMatches.length > 0 && (
        <div
          className={`mb-2 max-h-[240px] w-full overflow-y-auto rounded-xl border border-border bg-chrome/98 p-1 shadow-xl backdrop-blur-md ${
            centered ? "absolute bottom-full left-0 z-30" : ""
          }`}
        >
          {slashMatches.map((item, idx) => (
            <button
              key={item.cmd}
              type="button"
              onClick={() => {
                executeSlashCommand(item.cmd);
                setSlashIdx(0);
              }}
              className={`flex w-full items-center justify-between gap-3 rounded-lg px-3 py-1.5 text-left text-[12.5px] transition ${
                idx === slashIdx
                  ? "bg-cyan/15 text-cyan"
                  : "text-text-secondary hover:bg-surface"
              }`}
            >
              <span className="font-mono-code font-semibold">{item.cmd}</span>
              <span className="truncate text-[11.5px] text-text-muted">{item.desc}</span>
            </button>
          ))}
        </div>
      )}
    <form
      onSubmit={handleSubmit}
      className="composer-box relative w-full rounded-xl border border-border bg-surface/95 backdrop-blur-sm"
    >
      {isStreaming && (
        <div className="h-[2px] w-full overflow-hidden bg-chrome">
          <div className="gspace-indeterminate h-full w-2/3" />
        </div>
      )}
      {attachedImages.length > 0 && (
        <div className="flex flex-wrap gap-1.5 px-3 pt-2.5">
          {attachedImages.map((img, i) => (
            <span
              key={i}
              className="inline-flex items-center gap-1 rounded-md border border-cyan/30 bg-cyan/10 px-2 py-0.5 text-[11px] text-cyan"
            >
              <span>{img.label ?? `image-${i + 1}`}</span>
              <button
                type="button"
                onClick={() =>
                  setAttachedImages((prev) => prev.filter((_, idx) => idx !== i))
                }
                aria-label="Remove image"
                className="text-text-muted hover:text-rose"
              >
                <X className="h-3 w-3" />
              </button>
            </span>
          ))}
        </div>
      )}
      <textarea
        ref={textareaRef}
        rows={centered ? 2 : 1}
        value={draft}
        onChange={(e) => {
          const val = e.target.value;
          // Ignore stray newline emitted after Enter submits a slash command.
          if (val === "\n" && !draft) return;
          setDraft(val);
          setSlashIdx(0);
          setHistIdx(-1);
        }}
        onKeyDown={(e) => {
          if (slashMatches.length > 0) {
            if (e.key === "ArrowDown") {
              e.preventDefault();
              setSlashIdx((i) => (i + 1) % slashMatches.length);
              return;
            }
            if (e.key === "ArrowUp") {
              e.preventDefault();
              setSlashIdx((i) => (i - 1 + slashMatches.length) % slashMatches.length);
              return;
            }
            if (e.key === "Tab") {
              e.preventDefault();
              const chosen = slashMatches[slashIdx];
              if (chosen) setDraft(chosen.cmd + " ");
              return;
            }
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault();
              e.stopPropagation();
              const chosen = slashMatches[slashIdx];
              if (chosen && executeSlashCommand(chosen.cmd)) {
                setSlashIdx(0);
                setHistIdx(-1);
                setDraft("");
              } else if (chosen) {
                setDraft(chosen.cmd);
              }
              return;
            }
            if (e.key === "Escape") {
              e.preventDefault();
              setDraft("");
              return;
            }
          } else if (e.key === "ArrowUp" && !draft && promptHistory.length > 0) {
            e.preventDefault();
            const next = Math.min(promptHistory.length - 1, histIdx + 1);
            setHistIdx(next);
            setDraft(promptHistory[next]);
            return;
          } else if (e.key === "ArrowDown" && histIdx >= 0) {
            e.preventDefault();
            const next = histIdx - 1;
            setHistIdx(next);
            setDraft(next >= 0 ? promptHistory[next] : "");
            return;
          }
          if (e.key === "Enter" && !e.shiftKey) {
            e.preventDefault();
            handleSubmit();
          }
        }}
        placeholder={
          section === "chat"
            ? "Message G-HUB..."
            : `Ask g-code in ${folderName}...`
        }
        className="w-full resize-none bg-transparent px-4 pt-3 pb-1.5 text-[14px] leading-relaxed text-text placeholder:text-text-muted outline-none"
      />
      <div className="flex items-center justify-between gap-2 px-3 pb-2.5 pt-1">
        <div className="flex shrink-0 items-center gap-1.5">
          <input
            ref={fileInputRef}
            type="file"
            accept="image/png,image/jpeg,image/webp,image/gif"
            multiple
            className="hidden"
            onChange={(e) => {
              const files = Array.from(e.target.files ?? []);
              files.forEach((file) => {
                const reader = new FileReader();
                reader.onload = () => {
                  const res = String(reader.result ?? "");
                  const comma = res.indexOf(",");
                  if (comma > -1) {
                    setAttachedImages((prev) => [
                      ...prev,
                      {
                        media_type: file.type || "image/png",
                        data_base64: res.slice(comma + 1),
                        label: file.name,
                      },
                    ]);
                  }
                };
                reader.readAsDataURL(file);
              });
              e.target.value = "";
            }}
          />
          <button
            type="button"
            onClick={() => fileInputRef.current?.click()}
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

        <div className="relative flex min-w-0 flex-1 items-center justify-end gap-2">
          <button
            type="button"
            onClick={() => openModal("model")}
            className="hidden min-w-0 truncate rounded px-1.5 py-0.5 font-mono-code text-[11px] text-text-muted transition hover:bg-surface-hover hover:text-text sm:inline"
            title={`Switch model (${profile}:${model})`}
          >
            {shortModel}
          </button>
          {isStreaming && !draft.trim() ? (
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
              disabled={!draft.trim() && attachedImages.length === 0}
              title={isStreaming ? "Queue message" : "Send message"}
              aria-label={isStreaming ? "Queue message" : "Send message"}
              className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-cyan text-[#090b16] transition hover:bg-[#9ee0ff] disabled:bg-surface-active disabled:text-text-muted"
            >
              <ArrowUp className="h-4 w-4 stroke-[2.4]" />
            </button>
          )}
        </div>
      </div>
    </form>
    </div>
  );

  return (
    <div className="relative flex h-screen w-screen overflow-hidden bg-canvas text-text">
      {showSplash && <BootSplash onDone={() => setShowSplash(false)} />}
      <Modals />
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
      <aside className="relative z-10 flex w-[244px] shrink-0 flex-col border-r border-border bg-chrome/95 backdrop-blur-md">
        <div className="flex h-14 items-center justify-between px-3.5">
          <div className="flex items-center gap-2.5">
            <img
              src="/ghub-icon.png"
              alt="G-HUB logo"
              className="h-8 w-8 rounded-lg shadow-[0_0_12px_rgba(125,207,255,0.18)] ring-1 ring-white/10"
            />
            <div className="flex flex-col leading-tight">
              <span className="text-[14px] font-semibold tracking-[0.02em] text-white">
                G-HUB
              </span>
              <span className="font-mono-code text-[10px] text-text-muted">
                deep-space hub
              </span>
            </div>
          </div>
          <span className="tabular-nums rounded-md border border-border bg-surface/70 px-1.5 py-0.5 font-mono-code text-[10px] text-text-muted">
            v0.4.6
          </span>
        </div>

        <div className="px-3 pb-3">
          <button
            onClick={newConversation}
            className="flex h-9 w-full items-center justify-center gap-2 rounded-xl border border-cyan/25 bg-cyan/10 px-3 text-[12.5px] font-semibold text-cyan transition hover:border-cyan/45 hover:bg-cyan/15"
          >
            <Plus className="h-3.5 w-3.5" />
            <span>New {section === "chat" ? "chat" : "session"}</span>
          </button>
        </div>

        <nav className="flex flex-col gap-1 px-2.5">
          {NAV_ITEMS.map(({ id, label, icon: Icon }) => {
            const active = section === id;
            return (
              <button
                key={id}
                onClick={() => setSection(id)}
                className={`relative flex h-9 w-full items-center gap-2.5 rounded-xl px-3 text-[13px] font-medium transition ${
                  active
                    ? "bg-surface-active text-white ring-1 ring-inset ring-cyan/25"
                    : "text-text-secondary hover:bg-surface/80 hover:text-text"
                }`}
              >
                {active && (
                  <span className="absolute left-0 top-2 bottom-2 w-[3px] rounded-r-full bg-cyan" />
                )}
                <Icon
                  className={`h-4 w-4 ${active ? "text-cyan" : "text-text-muted"}`}
                />
                <span>{label}</span>
              </button>
            );
          })}
        </nav>

        <div className="mx-3 my-3 h-px bg-border" />

        <div className="min-h-0 flex-1 overflow-y-auto px-2 pb-3">
          <div className="px-2.5 pb-1.5 text-[11px] font-medium text-text-muted">
            {section === "gspace"
              ? "Modules"
              : section === "chat"
              ? "Recent Chats"
              : "Sessions (by folder)"}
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
          ) : section === "code" ? (
            (() => {
              const groups = new Map<string, { label: string; items: typeof filteredSessions }>();
              for (const s of filteredSessions) {
                const key = s.cwd || "__none__";
                const label = s.cwd
                  ? s.cwd.split(/[/\\]/).filter(Boolean).pop() ?? s.cwd
                  : "Other";
                const existing = groups.get(key);
                if (existing) existing.items.push(s);
                else groups.set(key, { label, items: [s] });
              }
              return Array.from(groups.entries()).map(([folderKey, group]) => {
                const collapsed = !!collapsedFolders[folderKey];
                return (
                  <div key={folderKey} className="mb-1.5">
                    <button
                      type="button"
                      onClick={() =>
                        setCollapsedFolders((prev) => ({
                          ...prev,
                          [folderKey]: !prev[folderKey],
                        }))
                      }
                      title={folderKey === "__none__" ? "Other" : folderKey}
                      className="flex h-7 w-full items-center justify-between gap-1.5 rounded-md px-2 text-left text-[11.5px] font-semibold text-text-secondary transition hover:bg-surface hover:text-text"
                    >
                      <span className="flex min-w-0 items-center gap-1">
                        {collapsed ? (
                          <ChevronRight className="h-3 w-3 shrink-0 text-text-muted" />
                        ) : (
                          <ChevronDown className="h-3 w-3 shrink-0 text-text-muted" />
                        )}
                        <FolderGit2 className="h-3 w-3 shrink-0 text-cyan/80" />
                        <span className="truncate">{group.label}</span>
                      </span>
                      <span className="tabular-nums shrink-0 font-mono-code text-[10px] text-text-muted">
                        {group.items.length}
                      </span>
                    </button>
                    {!collapsed && (
                      <div className="ml-2.5 mt-0.5 flex flex-col gap-0.5 border-l border-border/70 pl-1.5">
                        {group.items.map((s) => {
                          const isActive = s.id === activeSessionId;
                          return (
                            <div
                              key={s.id}
                              className={`group flex h-7 items-center justify-between gap-1 rounded-md px-2 text-[12px] transition ${
                                isActive
                                  ? "bg-surface-active text-text"
                                  : "text-text-secondary hover:bg-surface hover:text-text"
                              }`}
                            >
                              <button
                                onClick={() => void openSession(s.id)}
                                className="min-w-0 flex-1 truncate text-left"
                                title={s.title}
                              >
                                {formatSessionTitle(s.title)}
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
                        })}
                      </div>
                    )}
                  </div>
                );
              });
            })()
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
                    title={s.title}
                  >
                    {formatSessionTitle(s.title)}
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
          <button
            type="button"
            onClick={() => openModal("usage")}
            title="Show token & context breakdown (/usage)"
            className="flex w-full items-center justify-between gap-2 rounded-lg bg-surface/70 px-2.5 py-1.5 text-[11.5px] transition hover:bg-surface"
          >
            <div className="flex min-w-0 items-center gap-1.5">
              <span className={`h-1.5 w-1.5 shrink-0 rounded-full ${secretMode ? "bg-violet" : "bg-teal"}`} />
              <span className="truncate font-medium text-text">
                {secretMode ? "secret" : profile}
              </span>
            </div>
            <span className="tabular-nums shrink-0 font-mono-code text-[10.5px] text-cyan">
              {formatCompact(usedTokens)}/{formatCompact(contextWindow)} ({ctxPct}%)
            </span>
          </button>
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
            <div className="mx-auto flex max-w-[780px] flex-col">
              {/* Cosmic Store Header Banner */}
              <div className="relative shrink-0 overflow-hidden rounded-2xl border border-border bg-gradient-to-br from-surface/95 via-chrome/90 to-[#1a1533]/85 p-6 backdrop-blur-md">
                <div className="pointer-events-none absolute -right-12 -top-12 h-40 w-40 rounded-full bg-violet/15 blur-3xl" />
                <div className="pointer-events-none absolute -bottom-10 left-10 h-32 w-32 rounded-full bg-cyan/10 blur-2xl" />
                <div className="relative flex flex-wrap items-center justify-between gap-4">
                  <div className="flex items-center gap-4">
                    <div className="flex h-12 w-12 items-center justify-center rounded-2xl border border-violet/35 bg-violet/15 text-violet shadow-[0_0_24px_rgba(187,154,247,0.2)]">
                      <Blocks className="h-6 w-6" />
                    </div>
                    <div>
                      <div className="flex items-center gap-2.5">
                        <h1 className="text-[22px] font-semibold tracking-[-0.02em] text-white">
                          g-space · Modules
                        </h1>
                        <span className="rounded-full border border-teal/30 bg-teal/10 px-2 py-0.5 text-[10.5px] font-semibold text-teal">
                          Auto-update on
                        </span>
                      </div>
                      <p className="mt-1 text-[13px] text-text-secondary">
                        Optional extensions installed into{" "}
                        <code className="rounded bg-chrome/90 px-1.5 py-0.5 font-mono-code text-[11.5px] text-cyan">
                          g-space/modules/
                        </code>{" "}
                        and shared seamlessly with the TUI & G-HUB.
                      </p>
                    </div>
                  </div>
                  <div className="rounded-xl border border-border bg-chrome/70 px-3 py-1.5 font-mono-code text-[11px] text-text-muted">
                    {modules.length} module{modules.length === 1 ? "" : "s"} available
                  </div>
                </div>
              </div>

              {installError && (
                <div className="mt-4 rounded-xl border border-rose/30 bg-rose/10 px-4 py-2.5 text-[12.5px] text-rose">
                  {installError}
                </div>
              )}

              <div className="mt-6 grid gap-3.5">
                {modules.map((m) => (
                  <div
                    key={m.name}
                    className="group relative flex shrink-0 flex-wrap items-center justify-between gap-5 overflow-hidden rounded-2xl border border-border bg-surface/85 px-5 py-4.5 backdrop-blur-sm transition hover:border-cyan/35 hover:bg-surface sm:flex-nowrap"
                  >
                    <div className="flex min-w-0 items-start gap-4">
                      <div className="mt-0.5 flex h-11 w-11 shrink-0 items-center justify-center rounded-xl border border-cyan/30 bg-gradient-to-br from-cyan/15 to-violet/10 text-cyan shadow-[0_0_16px_rgba(125,207,255,0.12)]">
                        <Globe className="h-5 w-5" />
                      </div>
                      <div className="min-w-0">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="text-[15px] font-semibold text-white">
                            {m.name}
                          </span>
                          <span className="tabular-nums rounded-md border border-border bg-chrome px-1.5 py-0.5 font-mono-code text-[10.5px] text-text-muted">
                            v{m.version}
                          </span>
                          <span className="rounded-md bg-violet/15 px-1.5 py-0.5 text-[10px] font-semibold uppercase tracking-wide text-violet">
                            MCP Browser
                          </span>
                        </div>
                        <p className="mt-1 max-w-[480px] text-[13px] leading-relaxed text-text-secondary">
                          {m.description}
                        </p>
                      </div>
                    </div>
                    <div className="flex shrink-0 items-center gap-2">
                      {m.installed ? (
                        <>
                          <span className="flex h-8.5 items-center gap-1.5 rounded-xl border border-teal/35 bg-teal/10 px-3 text-[12px] font-semibold text-teal">
                            <Check className="h-3.5 w-3.5" />
                            <span>Installed</span>
                          </span>
                          <button
                            onClick={() => void handleUninstallModule(m.name)}
                            title={`Uninstall ${m.name}`}
                            aria-label={`Uninstall ${m.name}`}
                            className="flex h-8.5 items-center gap-1.5 rounded-xl border border-border bg-chrome/80 px-3 text-[12px] text-text-secondary transition hover:border-rose/40 hover:bg-rose/10 hover:text-rose"
                          >
                            <Trash2 className="h-3.5 w-3.5" />
                            <span>Delete</span>
                          </button>
                        </>
                      ) : (
                        <button
                          disabled={installingMod === m.name}
                          onClick={() => void handleInstallModule(m.name)}
                          className="flex h-9 items-center gap-1.5 rounded-xl bg-cyan px-4 text-[12.5px] font-semibold text-[#090b16] shadow-[0_0_18px_rgba(125,207,255,0.22)] transition hover:bg-[#9ee0ff] disabled:opacity-60"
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
                                    <div>{t.summary}</div>
                                    {t.diff && (
                                      <pre className="mt-2 max-h-[260px] overflow-auto rounded-lg border border-border bg-canvas/80 p-2 font-mono-code text-[11px] leading-relaxed">
                                        {t.diff.split("\n").map((ln, li) => (
                                          <div
                                            key={li}
                                            className={
                                              ln.startsWith("+") && !ln.startsWith("+++")
                                                ? "bg-teal/10 text-teal"
                                                : ln.startsWith("-") && !ln.startsWith("---")
                                                  ? "bg-rose/10 text-rose"
                                                  : ln.startsWith("@@")
                                                    ? "text-violet"
                                                    : "text-text-muted"
                                            }
                                          >
                                            {ln}
                                          </div>
                                        ))}
                                      </pre>
                                    )}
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

                  <div className="px-6 pb-5 pt-2">
                    {queuedPrompts.length > 0 && (
                      <div className="mx-auto mb-2 flex max-w-[740px] flex-col gap-1.5">
                        {queuedPrompts.map((q, qi) => (
                          <div
                            key={qi}
                            className="flex items-center justify-between gap-3 rounded-lg border border-border bg-chrome/90 px-3 py-1.5 text-[12px]"
                          >
                            <span className="truncate text-text-secondary">
                              <span className="mr-1.5 text-text-muted">Queued:</span>
                              {q}
                            </span>
                            <div className="flex shrink-0 items-center gap-1.5">
                              <button
                                type="button"
                                onClick={() => sendQueuedNow(qi)}
                                className="rounded bg-cyan/15 px-2 py-0.5 text-[11px] font-medium text-cyan hover:bg-cyan/25"
                              >
                                Send now
                              </button>
                              <button
                                type="button"
                                onClick={() => removeQueuedPrompt(qi)}
                                aria-label="Remove queued prompt"
                                className="rounded p-0.5 text-text-muted hover:bg-rose/15 hover:text-rose"
                              >
                                <X className="h-3.5 w-3.5" />
                              </button>
                            </div>
                          </div>
                        ))}
                      </div>
                    )}
                    {pendingApproval && (
                      <div className="mx-auto mb-2.5 flex max-w-[740px] items-center justify-between gap-4 rounded-xl border border-amber/40 bg-chrome/95 px-4 py-2.5 text-[12.5px] backdrop-blur-sm">
                        <div className="min-w-0">
                          <span className="font-semibold text-amber">
                            Approval needed: {pendingApproval.toolName}
                          </span>
                          <p className="truncate font-mono-code text-[11.5px] text-text-secondary">
                            {pendingApproval.summary}
                          </p>
                        </div>
                        <div className="flex shrink-0 items-center gap-2">
                          <button
                            onClick={() => void respondApproval("deny")}
                            className="h-7 rounded-lg border border-rose/40 bg-rose/10 px-3 text-[12px] font-semibold text-rose transition hover:bg-rose/20"
                          >
                            Deny
                          </button>
                          <button
                            onClick={() => void respondApproval("allow")}
                            className="h-7 rounded-lg bg-teal px-3 text-[12px] font-semibold text-[#090b16] transition hover:brightness-110"
                          >
                            Allow
                          </button>
                        </div>
                      </div>
                    )}
                    {composer(false)}
                  </div>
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
            <div className="mt-3 flex gap-2">
              <input
                value={workspaceInput}
                onChange={(e) => setWorkspaceInput(e.target.value)}
                placeholder="C:\Github\my-project"
                className="min-w-0 flex-1 rounded-lg border border-border bg-chrome px-3 py-2 font-mono-code text-[12.5px] text-text outline-none focus:border-cyan/50"
              />
              <button
                type="button"
                onClick={async () => {
                  try {
                    const picked = await pickHubFolder();
                    if (picked) {
                      setWorkspaceInput(picked);
                      setWorkspaceError("");
                    }
                  } catch (err) {
                    setWorkspaceError(String(err));
                  }
                }}
                className="shrink-0 rounded-lg border border-cyan/35 bg-cyan/10 px-3 py-2 text-[12px] font-semibold text-cyan transition hover:bg-cyan/20"
              >
                Browse…
              </button>
            </div>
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
