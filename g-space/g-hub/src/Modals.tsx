import { useState } from "react";
import { X, RefreshCw, ShieldCheck, Square, Check, Search } from "lucide-react";
import { SLASH_COMMANDS, useHubStore } from "./store";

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

  if (!activeModal) return null;

  const close = () => openModal(null);

  return (
    <div
      className="fixed inset-0 z-40 flex items-center justify-center bg-[#070914]/75 p-4 backdrop-blur-sm"
      onClick={close}
    >
      <div
        className="w-full max-w-[540px] overflow-hidden rounded-2xl border border-border bg-chrome/98 shadow-2xl"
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
            const q = modelFilter.trim().toLowerCase();
            const entries = availableProfiles.length > 0
              ? availableProfiles
              : [{ profile, model }];
            const filtered = q
              ? entries.filter(
                  (p) =>
                    p.profile.toLowerCase().includes(q) ||
                    p.model.toLowerCase().includes(q)
                )
              : entries;
            return (
              <div className="flex flex-col gap-3">
                <div className="relative">
                  <Search className="pointer-events-none absolute left-3 top-2.5 h-3.5 w-3.5 text-text-muted" />
                  <input
                    value={modelFilter}
                    onChange={(e) => setModelFilter(e.target.value)}
                    placeholder="Filter profiles or models..."
                    className="h-8.5 w-full rounded-lg border border-border bg-surface pl-8 pr-3 text-[12.5px] text-text placeholder:text-text-muted outline-none focus:border-cyan/50"
                  />
                </div>
                <div className="flex flex-col gap-1.5">
                  {filtered.length === 0 ? (
                    <p className="py-4 text-center text-[12.5px] text-text-muted">
                      No matching profile or model.
                    </p>
                  ) : (
                    filtered.map((p) => {
                      const active = p.profile === profile && p.model === model;
                      return (
                        <button
                          key={`${p.profile}:${p.model}`}
                          type="button"
                          onClick={() => {
                            void switchModel(p.profile, p.model);
                            close();
                          }}
                          className={`flex w-full items-center justify-between gap-3 rounded-xl border px-3.5 py-2.5 text-left transition ${
                            active
                              ? "border-cyan/40 bg-cyan/10"
                              : "border-border bg-surface/60 hover:border-border-strong hover:bg-surface"
                          }`}
                        >
                          <div className="min-w-0">
                            <div className="text-[11px] font-semibold uppercase tracking-wider text-violet">
                              {p.profile}
                            </div>
                            <div className="truncate font-mono-code text-[12.5px] text-white">
                              {p.model}
                            </div>
                          </div>
                          {active && <Check className="h-4 w-4 shrink-0 text-cyan" />}
                        </button>
                      );
                    })
                  )}
                </div>
                <form
                  onSubmit={(e) => {
                    e.preventDefault();
                    const m = customModel.trim();
                    if (!m) return;
                    void switchModel(profile, m);
                    setCustomModel("");
                    close();
                  }}
                  className="flex gap-2 border-t border-border pt-3"
                >
                  <input
                    value={customModel}
                    onChange={(e) => setCustomModel(e.target.value)}
                    placeholder={`Custom model for ${profile}...`}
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
