import { useEffect, useState } from "react";
import { X, RefreshCw, ShieldCheck, Square, Check, Search, Loader2 } from "lucide-react";
import { SLASH_COMMANDS, useHubStore } from "./store";
import { fetchProviderModels, type HubModelEntry } from "./bridge";

export default function Modals() {
  const {
    activeModal,
    openModal,
    profile,
    model,
    availableProfiles,
    switchModel,
    usedTokens,
    contextWindow,
    tokenBreakdown,
    mcpServers,
    refreshMcp,
    trustWorkspaceMcp,
    services,
    refreshServices,
    stopService,
    skills,
    refreshSkills,
    sendMessage,
  } = useHubStore();

  const [modelFilter, setModelFilter] = useState("");
  const [customModel, setCustomModel] = useState("");
  const [selectedProvider, setSelectedProvider] = useState(profile);
  const [catalogCache, setCatalogCache] = useState<Record<string, HubModelEntry[]>>({});
  const [catalogLoading, setCatalogLoading] = useState(false);
  const [catalogError, setCatalogError] = useState("");

  const loadCatalog = async (prov: string, force = false) => {
    if (!force && catalogCache[prov]) {
      setCatalogError("");
      return;
    }
    setCatalogLoading(true);
    setCatalogError("");
    try {
      const list = await fetchProviderModels(prov);
      setCatalogCache((prev) => ({ ...prev, [prov]: list }));
    } catch (err) {
      setCatalogError(String(err));
    } finally {
      setCatalogLoading(false);
    }
  };

  useEffect(() => {
    if (activeModal === "model") {
      setSelectedProvider(profile);
      setModelFilter("");
      void loadCatalog(profile);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeModal]);

  if (!activeModal) return null;

  const close = () => openModal(null);

  return (
    <div
      className="fixed inset-0 z-40 flex items-center justify-center bg-[#070914]/75 p-4 backdrop-blur-sm"
      onClick={close}
    >
      <div
        className={`w-full overflow-hidden rounded-2xl border border-border bg-chrome/98 shadow-2xl ${
          activeModal === "model" ? "max-w-[760px]" : "max-w-[540px]"
        }`}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-border px-5 py-3.5">
          <h2 className="text-[14px] font-semibold text-white">
            {activeModal === "usage" && "Token & Context Usage"}
            {activeModal === "mcp" && "MCP Servers"}
            {activeModal === "services" && "Background Services"}
            {activeModal === "skills" && "Skills (SKILL.md)"}
            {activeModal === "model" && "Model & Provider Selection"}
            {activeModal === "help" && "Slash Commands & Shortcuts"}
          </h2>
          <button
            type="button"
            onClick={close}
            aria-label="Close modal"
            className="rounded-lg p-1 text-text-muted transition hover:bg-surface hover:text-text"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="max-h-[65vh] overflow-y-auto px-5 py-4">
          {activeModal === "usage" && (() => {
            const total = Math.max(1, contextWindow);
            const pct = Math.min(100, Math.round((usedTokens / total) * 100));
            const cachePct =
              tokenBreakdown.input > 0
                ? Math.round((tokenBreakdown.cached / tokenBreakdown.input) * 100)
                : 0;
            const seg = (n: number) => `${Math.min(100, (n / total) * 100)}%`;
            return (
              <div className="flex flex-col gap-4">
                <div className="flex items-baseline justify-between">
                  <span className="text-[22px] font-semibold tabular-nums text-white">
                    {usedTokens.toLocaleString()}
                    <span className="ml-1.5 text-[13px] font-normal text-text-muted">
                      / {contextWindow.toLocaleString()} tokens ({pct}%)
                    </span>
                  </span>
                  <span className="rounded-full border border-teal/30 bg-teal/10 px-2.5 py-0.5 text-[11px] font-semibold text-teal">
                    cache {cachePct}%
                  </span>
                </div>
                <div className="flex h-2.5 w-full overflow-hidden rounded-full bg-surface">
                  <div className="h-full bg-cyan" style={{ width: seg(tokenBreakdown.input) }} />
                  <div className="h-full bg-violet" style={{ width: seg(tokenBreakdown.reasoning) }} />
                  <div className="h-full bg-teal" style={{ width: seg(tokenBreakdown.output) }} />
                </div>
                <div className="grid grid-cols-2 gap-2.5 text-[12.5px]">
                  <div className="rounded-lg border border-border bg-surface/60 px-3 py-2">
                    <div className="text-text-muted">Input tokens</div>
                    <div className="mt-0.5 font-mono-code font-semibold text-cyan">
                      {tokenBreakdown.input.toLocaleString()}
                    </div>
                  </div>
                  <div className="rounded-lg border border-border bg-surface/60 px-3 py-2">
                    <div className="text-text-muted">Output tokens</div>
                    <div className="mt-0.5 font-mono-code font-semibold text-teal">
                      {tokenBreakdown.output.toLocaleString()}
                    </div>
                  </div>
                  <div className="rounded-lg border border-border bg-surface/60 px-3 py-2">
                    <div className="text-text-muted">Cached reads</div>
                    <div className="mt-0.5 font-mono-code font-semibold text-white">
                      {tokenBreakdown.cached.toLocaleString()}
                    </div>
                  </div>
                  <div className="rounded-lg border border-border bg-surface/60 px-3 py-2">
                    <div className="text-text-muted">Reasoning tokens</div>
                    <div className="mt-0.5 font-mono-code font-semibold text-violet">
                      {tokenBreakdown.reasoning.toLocaleString()}
                    </div>
                  </div>
                </div>
              </div>
            );
          })()}

          {activeModal === "mcp" && (
            <div className="flex flex-col gap-3">
              <div className="flex items-center justify-end gap-2">
                <button
                  type="button"
                  onClick={() => void trustWorkspaceMcp()}
                  className="inline-flex h-7 items-center gap-1.5 rounded-lg border border-teal/30 bg-teal/10 px-2.5 text-[11.5px] font-semibold text-teal hover:bg-teal/20"
                >
                  <ShieldCheck className="h-3.5 w-3.5" />
                  <span>Trust workspace</span>
                </button>
                <button
                  type="button"
                  onClick={() => void refreshMcp()}
                  className="inline-flex h-7 items-center gap-1 rounded-lg border border-border bg-surface px-2.5 text-[11.5px] text-text-secondary hover:text-text"
                >
                  <RefreshCw className="h-3 w-3" />
                  <span>Refresh</span>
                </button>
              </div>
              {mcpServers.length === 0 ? (
                <p className="py-6 text-center text-[13px] text-text-muted">
                  No MCP servers configured. Install <code>g-code-browser</code> in <code>g-space</code>.
                </p>
              ) : (
                mcpServers.map((s) => (
                  <div
                    key={s.name}
                    className="rounded-lg border border-border bg-surface/70 px-3.5 py-2.5"
                  >
                    <div className="flex items-center justify-between">
                      <span className="font-mono-code text-[13px] font-semibold text-white">
                        {s.name}
                      </span>
                      <span
                        className={`rounded px-2 py-0.5 text-[10.5px] font-semibold ${
                          s.status === "connected"
                            ? "bg-teal/15 text-teal"
                            : s.status === "failed"
                              ? "bg-rose/15 text-rose"
                              : "bg-amber/15 text-amber"
                        }`}
                      >
                        {s.status} · {s.tool_count} tools
                      </span>
                    </div>
                    {s.error && (
                      <p className="mt-1 font-mono-code text-[11px] text-rose">{s.error}</p>
                    )}
                  </div>
                ))
              )}
            </div>
          )}

          {activeModal === "services" && (
            <div className="flex flex-col gap-3">
              <div className="flex justify-end">
                <button
                  type="button"
                  onClick={() => void refreshServices()}
                  className="inline-flex h-7 items-center gap-1 rounded-lg border border-border bg-surface px-2.5 text-[11.5px] text-text-secondary hover:text-text"
                >
                  <RefreshCw className="h-3 w-3" />
                  <span>Refresh</span>
                </button>
              </div>
              {services.length === 0 ? (
                <p className="py-6 text-center text-[13px] text-text-muted">
                  No background services running.
                </p>
              ) : (
                services.map((s) => (
                  <div
                    key={s.name}
                    className="flex items-center justify-between gap-3 rounded-lg border border-border bg-surface/70 px-3.5 py-2.5"
                  >
                    <div className="min-w-0">
                      <div className="font-mono-code text-[13px] font-semibold text-white">
                        {s.name}
                      </div>
                      <div className="truncate font-mono-code text-[11px] text-text-muted">
                        {s.command}
                      </div>
                    </div>
                    {s.running && (
                      <button
                        type="button"
                        onClick={() => void stopService(s.name)}
                        className="inline-flex h-7 shrink-0 items-center gap-1 rounded-lg bg-rose/15 px-2.5 text-[11.5px] font-semibold text-rose hover:bg-rose/25"
                      >
                        <Square className="h-3 w-3 fill-current" />
                        <span>Stop</span>
                      </button>
                    )}
                  </div>
                ))
              )}
            </div>
          )}

          {activeModal === "skills" && (
            <div className="flex flex-col gap-2.5">
              <div className="flex justify-end">
                <button
                  type="button"
                  onClick={() => void refreshSkills()}
                  className="inline-flex h-7 items-center gap-1 rounded-lg border border-border bg-surface px-2.5 text-[11.5px] text-text-secondary hover:text-text"
                >
                  <RefreshCw className="h-3 w-3" />
                  <span>Refresh</span>
                </button>
              </div>
              {skills.length === 0 ? (
                <p className="py-6 text-center text-[13px] text-text-muted">
                  No <code>SKILL.md</code> skills found in this workspace or globally.
                </p>
              ) : (
                skills.map((sk) => (
                  <button
                    key={`${sk.scope}-${sk.name}`}
                    type="button"
                    onClick={() => {
                      close();
                      sendMessage(`Load and follow the \`${sk.name}\` skill.`);
                    }}
                    className="rounded-lg border border-border bg-surface/70 px-3.5 py-2.5 text-left transition hover:border-cyan/40 hover:bg-surface"
                  >
                    <div className="flex items-center justify-between">
                      <span className="font-mono-code text-[13px] font-semibold text-cyan">
                        {sk.name}
                      </span>
                      <span className="text-[10.5px] text-text-muted">{sk.scope}</span>
                    </div>
                    <p className="mt-0.5 text-[12px] text-text-secondary">{sk.description}</p>
                  </button>
                ))
              )}
            </div>
          )}

          {activeModal === "model" && (() => {
            const providers = availableProfiles.length > 0
              ? availableProfiles
              : [{ profile, model, has_key: true }];
            const activeProv = providers.find((p) => p.profile === selectedProvider) ?? providers[0];
            const liveList = catalogCache[activeProv.profile] ?? [];
            const q = modelFilter.trim().toLowerCase();
            const fallbackEntries: HubModelEntry[] = [{ id: activeProv.model, display_name: "Default model" }];
            const sourceList = liveList.length > 0 ? liveList : fallbackEntries;
            const filtered = q
              ? sourceList.filter(
                  (m) =>
                    m.id.toLowerCase().includes(q) ||
                    (m.display_name ?? "").toLowerCase().includes(q)
                )
              : sourceList;
            return (
              <div className="flex h-[420px] flex-col gap-3 md:flex-row">
                {/* Left pane: Providers */}
                <div className="flex w-full shrink-0 flex-col gap-1 overflow-y-auto border-b border-border pb-3 md:w-[210px] md:border-b-0 md:border-r md:pb-0 md:pr-3">
                  <div className="px-2 pb-1 text-[10.5px] font-semibold uppercase tracking-wider text-text-muted">
                    Providers ({providers.length})
                  </div>
                  {providers.map((p) => {
                    const isSel = p.profile === activeProv.profile;
                    const isCurrent = p.profile === profile;
                    return (
                      <button
                        key={p.profile}
                        type="button"
                        onClick={() => {
                          setSelectedProvider(p.profile);
                          setModelFilter("");
                          void loadCatalog(p.profile);
                        }}
                        className={`flex w-full items-center justify-between gap-2 rounded-xl border px-3 py-2 text-left transition ${
                          isSel
                            ? "border-cyan/40 bg-cyan/10 text-white"
                            : "border-transparent bg-surface/40 text-text-secondary hover:bg-surface hover:text-text"
                        }`}
                      >
                        <span className="flex min-w-0 items-center gap-2">
                          <span
                            className={`h-2 w-2 shrink-0 rounded-full ${
                              p.has_key === false ? "bg-text-muted/40" : "bg-teal"
                            }`}
                          />
                          <span className="truncate font-mono-code text-[12.5px] font-semibold">
                            {p.profile}
                          </span>
                        </span>
                        {isCurrent && (
                          <span className="shrink-0 text-[10px] font-semibold text-cyan">
                            active
                          </span>
                        )}
                      </button>
                    );
                  })}
                </div>

                {/* Right pane: Live searchable model list */}
                <div className="flex min-w-0 flex-1 flex-col gap-2.5">
                  <div className="flex items-center gap-2">
                    <div className="relative min-w-0 flex-1">
                      <Search className="pointer-events-none absolute left-3 top-2.5 h-3.5 w-3.5 text-text-muted" />
                      <input
                        value={modelFilter}
                        onChange={(e) => setModelFilter(e.target.value)}
                        placeholder={`Search ${activeProv.profile} models (${liveList.length})...`}
                        className="h-8.5 w-full rounded-lg border border-border bg-surface pl-8 pr-3 text-[12.5px] text-text placeholder:text-text-muted outline-none focus:border-cyan/50"
                      />
                    </div>
                    <button
                      type="button"
                      onClick={() => void loadCatalog(activeProv.profile, true)}
                      title="Refresh live model catalog"
                      className="inline-flex h-8.5 shrink-0 items-center gap-1 rounded-lg border border-border bg-surface px-2.5 text-[11.5px] text-text-secondary transition hover:border-cyan/40 hover:text-cyan"
                    >
                      <RefreshCw className={`h-3.5 w-3.5 ${catalogLoading ? "animate-spin" : ""}`} />
                      <span>Refresh</span>
                    </button>
                  </div>

                  {catalogError && (
                    <div className="rounded-lg border border-amber/35 bg-amber/10 px-3 py-2 text-[11.5px] text-amber">
                      {catalogError}
                    </div>
                  )}

                  <div className="min-h-0 flex-1 overflow-y-auto pr-1">
                    {catalogLoading && liveList.length === 0 ? (
                      <div className="flex h-full items-center justify-center gap-2 text-[12.5px] text-text-muted">
                        <Loader2 className="h-4 w-4 animate-spin text-cyan" />
                        <span>Fetching live models from {activeProv.profile}…</span>
                      </div>
                    ) : filtered.length === 0 ? (
                      <p className="py-8 text-center text-[12.5px] text-text-muted">
                        No models match “{modelFilter}”.
                      </p>
                    ) : (
                      <div className="flex flex-col gap-1">
                        {filtered.map((m) => {
                          const isCurrent = activeProv.profile === profile && m.id === model;
                          return (
                            <button
                              key={m.id}
                              type="button"
                              onClick={() => {
                                void switchModel(activeProv.profile, m.id);
                                close();
                              }}
                              className={`flex w-full items-center justify-between gap-2 rounded-lg border px-3 py-2 text-left transition ${
                                isCurrent
                                  ? "border-cyan/45 bg-cyan/10 text-cyan"
                                  : "border-transparent bg-surface/50 text-text hover:border-border hover:bg-surface"
                              }`}
                            >
                              <div className="min-w-0">
                                <div className="truncate font-mono-code text-[12.5px]">
                                  {m.id}
                                </div>
                                {m.display_name && m.display_name !== m.id && (
                                  <div className="truncate text-[11px] text-text-muted">
                                    {m.display_name}
                                  </div>
                                )}
                              </div>
                              {isCurrent && <Check className="h-4 w-4 shrink-0 text-cyan" />}
                            </button>
                          );
                        })}
                      </div>
                    )}
                  </div>

                  <form
                    onSubmit={(e) => {
                      e.preventDefault();
                      const m = customModel.trim();
                      if (!m) return;
                      void switchModel(activeProv.profile, m);
                      setCustomModel("");
                      close();
                    }}
                    className="flex gap-2 border-t border-border pt-2.5"
                  >
                    <input
                      value={customModel}
                      onChange={(e) => setCustomModel(e.target.value)}
                      placeholder={`Custom model ID for ${activeProv.profile}...`}
                      className="h-8 min-w-0 flex-1 rounded-lg border border-border bg-surface px-3 font-mono-code text-[12px] text-text placeholder:text-text-muted outline-none focus:border-cyan/50"
                    />
                    <button
                      type="submit"
                      disabled={!customModel.trim()}
                      className="h-8 shrink-0 rounded-lg bg-cyan px-3 text-[12px] font-semibold text-[#090b16] transition hover:bg-[#9ee0ff] disabled:opacity-40"
                    >
                      Use
                    </button>
                  </form>
                </div>
              </div>
            );
          })()}

          {activeModal === "help" && (
            <div className="flex flex-col gap-4">
              <div className="flex flex-col gap-1">
                <div className="mb-1 text-[10.5px] font-semibold uppercase tracking-wider text-text-muted">
                  Slash Commands
                </div>
                {SLASH_COMMANDS.map((c) => (
                  <div
                    key={c.cmd}
                    className="flex items-center justify-between gap-4 rounded-lg px-2.5 py-1.5 text-[12.5px] hover:bg-surface/70"
                  >
                    <span className="font-mono-code font-semibold text-cyan">{c.cmd}</span>
                    <span className="text-right text-text-secondary">{c.desc}</span>
                  </div>
                ))}
              </div>
              <div className="flex flex-col gap-1 border-t border-border pt-3">
                <div className="mb-1 text-[10.5px] font-semibold uppercase tracking-wider text-text-muted">
                  Keyboard Shortcuts
                </div>
                {[
                  ["Enter", "Send message / run slash command"],
                  ["Shift + Enter", "Insert newline"],
                  ["Tab", "Autocomplete selected slash command"],
                  ["↑ / ↓", "Navigate slash commands or prompt history"],
                  ["Esc", "Clear slash menu / close modal"],
                ].map(([k, d]) => (
                  <div
                    key={k}
                    className="flex items-center justify-between gap-4 rounded-lg px-2.5 py-1 text-[12px]"
                  >
                    <span className="font-mono-code text-violet">{k}</span>
                    <span className="text-text-secondary">{d}</span>
                  </div>
                ))}
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
