# Architecture Decisions

## ADR-001: `g-modules` — Standalone Optional Capabilities Over MCP Stdio

- **Status:** Accepted
- **Date:** 2026-12-21

### Context
As `g-code` grows, specialized capabilities like browser automation (`chromiumoxide`), heavy language tooling, database inspectors, media processors, or OS-specific integrations carry large dependency trees, slower compile times, and crash/hang risks that do not belong inside the core `~6.5 MB` `g-code.exe` binary.

### Decision
Before adding any heavy, optional, or external-process capability directly into `g-code-core`, `g-code-tui`, or `g-code-cli`, evaluate building it as a **`g-module`** under **`g-space/modules/`**:

1. **Repo layout:** `g-space/modules/<name>/` (e.g., `g-space/modules/g-code-browser` → `g-code-browser.exe`) with its **own independent semver version** (`version = "0.1.0"`).
2. **Install & data layout (Option 1 — isolated under `data_dir`):**
   - Binary: `<data_dir>/g-space/modules/<name>/<name>[.exe]`
   - Data / profile: `<data_dir>/g-space/modules/<name>/data/`
   - Windows example: `%LOCALAPPDATA%\g-code\g-space\modules\g-code-browser\g-code-browser.exe`
   - macOS example: `~/Library/Application Support/g-code/g-space/modules/g-code-browser/g-code-browser`
   - Linux example: `~/.local/share/g-code/g-space/modules/g-code-browser/g-code-browser`
3. **Excluded from `default-members`** in the root `Cargo.toml` so default `g-code` builds stay fast and `g-code.exe` stays lean (`~6.5 MB`).
4. **Standard MCP stdio transport** so `g-code` consumes it through the existing `rmcp` bridge (including automatic PNG screenshot forwarding to vision models!) — making every `g-module` automatically usable by other MCP clients too (Claude Code, OpenCode, Cursor, Codex CLI).
5. **Process & crash isolation** — if a `g-module` hangs, crashes, or leaks memory, only that module restarts; `g-code.exe` stays responsive.
6. **Discoverable in TUI via `/g-space` (and `/mcp` presets)** so users can inspect installed modules, paths, and status without leaving the chat workspace.

### First `g-module`
- **`g-space/modules/g-code-browser`** (`v0.1.0`) — standalone pure-Rust headless Edge/Chrome automation server powered by `chromiumoxide` with persistent cookies, DOM snapshots, mouse/keyboard actions, console/`4xx`/`5xx` capture, and vision-ready PNG screenshots.

---

## ADR-002: `g-hub` — Lightweight Desktop App (Tauri v2 + Embedded `g-code-core`)

- **Status:** Superseded (by ADR-003)
- **Date:** 2026-12-22

### Context
Most users prefer a visual desktop workspace alongside or instead of the terminal TUI, with separate **Chat**, **`g-code`** (coding agent), and **`g-space`** (modules) sections — similar to Claude Desktop.

### Decision
1. **Location & packaging:** `g-space/g-hub/` with its own version, **excluded from root `default-members`** so `g-code.exe` stays lean (`~6.6 MB`).
2. **Runtime stack:** **Tauri v2** embedding `g-code-core` directly in Rust (`src-tauri/`) + **React + Vite + Tailwind CSS v4 + Zustand + `lucide-react`**, managed locally with **Bun** (zero Electron, zero Node runtime in production).
3. **Shared state with TUI:** `g-hub` reads and writes the exact same `config.toml`, `auth.json`, `sessions/*.jsonl`, `MEMORY.md`, shadow-git checkpoints, and `<data_dir>/g-space/modules/` directory — so conversations and installed `g-modules` work seamlessly across both TUI and desktop.
4. **Performance & size budget:** Pure CSS GPU-composited deep-space animations (no heavy JS canvas/WebGL frameworks), lean dependency tree, and ~8–12 MB target binary via Windows WebView2.

---

## ADR-003: `g-hub` — Pure-Rust `iced` Desktop App (Supersedes ADR-002)

- **Status:** Accepted
- **Date:** 2026-12-29 (shipped in `v0.4.8`, `73f691b`)

### Context
ADR-002 selected **Tauri v2 + React/Vite/Tailwind via Windows WebView2**. That stack reintroduces a system web runtime, a JavaScript toolchain (Bun/Node), and a second language surface into an otherwise pure-Rust suite — conflicting with the zero-bloat, single-binary positioning of `g-code` and the desktop app's `0 WebView2` promise.

### Decision
Rewrite `g-hub` as a **pure-Rust `iced 0.13`** app (`wgpu` GPU-accelerated, `canvas` feature) with a minimal dependency tree — only `iced`, `reqwest` (rustls, blocking), `serde`/`serde_json`:

1. **Zero WebView2, zero Electron, zero JS runtime/toolchain** — the desktop app shares the language, build system, and skills of the rest of the suite; no Bun/Node needed to build it.
2. **Thin daemon client, not an embedded core:** `g-hub` talks to the same `g-code serve` daemon as the TUI — discovers it via `<data_dir>/server.json` (ephemeral port + bearer token), auto-spawns `g-code serve --auto-exit` when absent, and shuts it down on exit (`src/daemon.rs`).
3. **Shared state via files, not duplicated logic:** same `config.toml`, `auth.json`, sessions, `MEMORY.md`, shadow-git checkpoints, and `g-space/modules/` as the TUI — conversations and installed modules work seamlessly across both interfaces.
4. **Own size-first release profile:** `opt-level = "z"`, `lto = "thin"`, `strip = true`, `codegen-units = 1`; still excluded from root `default-members` so default builds stay lean.

### Consequences
- ADR-002's Tauri v2 / React / Bun stack is fully removed from the repository; all UI work stays in Rust.
- The deep-space visual identity is preserved through iced `canvas` rendering — no CSS/JS animation frameworks.
