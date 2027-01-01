# g-code

A fast, lightweight autonomous AI coding agent and developer workspace written in **Rust**.

Use it in the terminal (**`g-code`** TUI built with `ratatui`), on the desktop (**`G-HUB`** built with `iced` — zero Electron, zero WebView2), or headless in CI (**`g-code exec`**). Both interfaces connect to the same local **`g-code serve`** daemon and share your configuration, API keys, sessions, and `g-space` extensions.

![g-code UI demo](assets/demo-v0.4.8.gif)

---

## The Suite

| Component | Stack | Purpose |
| :--- | :--- | :--- |
| **`g-code`** | Rust · `ratatui` · `tokio` | Interactive terminal coding agent with deep-space animations, colored diff approvals, mouse + keyboard modals, and synthesized sci-fi sounds. |
| **`G-HUB`** | Rust · `iced` (`wgpu`) | Native GPU-accelerated desktop app (`0` WebView2) featuring **`G-CODE`** (workspace coding) and **`G-CHAT`** (simple chat), streaming diffs, tool approvals, live `Ctrl+K` model catalog, and shared settings. |
| **`g-code-setup`** | Rust · `ratatui` · `curl` | Lightweight standalone installer wizard (~`0.8 MB`) with mouse support for fresh installs, updates, adding/removing modules, repair, and uninstall. |
| **`g-code-browser`** | Optional `g-space` module | Browser automation MCP server for opening pages, clicking elements, checking console errors, and capturing screenshots. |

---

## Key Features

- **Multi-Provider Support:** Works with **OpenCode Go** (GLM, Kimi, Grok, DeepSeek — subscription gateway), **Anthropic (Claude)**, **OpenRouter**, **NVIDIA NIM**, **OpenAI**, and any custom OpenAI-compatible endpoint.
- **No Forced Defaults:** Starts clean with no hardcoded provider — if no API keys exist on first launch, `g-code` opens the interactive `/setup` wizard automatically.
- **Unified Settings (`/settings`):** Configure `max_steps`, web search provider (`auto`, `duckduckgo`, `tavily`, `brave`, `exa`), default model, provider/search API keys, and sci-fi sound toggles (`startup`, `complete`, `permission`, `error`, `tool`) in one place — shared live between TUI and `G-HUB`.
- **Decoupled Localhost Daemon (`g-code serve`):** Zero-bloat `127.0.0.1` HTTP/1.1 + SSE runtime with ephemeral port + bearer token (`<data_dir>/server.json`). `G-HUB` discovers or auto-spawns it cleanly and shuts it down on exit.
- **Deep-Space UI & Themes:** Breathing nebula, parallax starfield, randomized diagonal shooting stars, 3D extruded `G-CODE` banner, ringed planet, smooth boot splash, and **Stealth Plum** Secret Mode (`Ctrl+P` / `--secret`, zero disk history).
- **Modern Coding Harness:**
  - **Parallel Subagents (`task`) & `/agents`:** Concurrent `explore`, `review`, and `plan` workers, plus write-capable `general` workers isolated in detached `git worktree` checkouts.
  - **Independent `/review`:** One-command read-only audit of `git diff` with prioritized findings.
  - **Hashline Edits & Repo Map:** Optional `LINE:HASH` optimistic-lock edits (`hashlines: true`), weighted `<repo_map>`, zero-dep `symbols` outline, and stdio JSON-RPC `lsp`.
  - **Memory, Rules & Checkpoints:** Incremental `.g-code/MEMORY.md`, glob-matched `.g-code/rules/*.md`, session-persisted `todos`, and shadow-git `/undo` / `/redo` checkpoints.
  - **Security & Guardrails:** Automatic API secret scrubbing in child shells, SSRF/private-IP protection in `web_fetch`, spill-to-disk output truncation, and deterministic `[hooks]` scripts.
- **Extensions (`g-space` & MCP):** Official `rmcp` MCP support (`/mcp`), local/global `SKILL.md` skills (`/skills`), dynamic `tool_search`, and one-click `g-space` module management.
- **Headless CI (`g-code exec`):** Non-interactive runs with `--json` NDJSON streaming, `--verify "<cmd>"`, `--trace <path>`, and `--max-steps`.

---

## Quick Start

### Option 1: Standalone Installer Wizard (Recommended on Windows)

1. Download **`g-code-setup.exe`** from the [Latest Release](https://github.com/Gurkirat2915X/g-code/releases/latest).
2. Run it and select the components you want (`g-code`, `G-HUB Desktop`, `g-code-browser`).
   - Handles **Fresh Install**, **Update**, **Add / Remove Modules**, **Repair**, and **Uninstall**.
   - Adds `g-code` to your User `PATH` and creates a Desktop shortcut starting in `%USERPROFILE%`.
   - Prefers Windows Terminal (`wt.exe`) when available for crisp fonts and truecolor rendering.

### Option 2: Direct Binary Download

Download `g-code.exe` (and optionally `g-hub.exe`) from the [Latest Release](https://github.com/Gurkirat2915X/g-code/releases/latest), then run:

```powershell
.\g-code.exe install
g-code
```

### Option 3: Build From Source

Requires Rust `1.85+` (Edition `2024`).

```powershell
git clone https://github.com/Gurkirat2915X/g-code.git
cd g-code

# Terminal agent
cargo build --release -p g-code-cli

# Desktop workspace (G-HUB, pure-Rust iced)
cargo build --release --manifest-path g-space/g-hub/Cargo.toml

# Standalone installer wizard (ratatui)
cargo build --release --manifest-path g-space/g-code-setup/Cargo.toml
```

---

## First-Time Setup

If no API keys are configured on launch, `g-code` automatically opens **`/setup`** (open anytime with `g-code setup` or `/setup`):

1. **Add an API Key (`Enter`):** Choose a provider (`anthropic`, `nvidia`, `openrouter`, `openai`, `opencode-go`) or add a custom OpenAI-compatible endpoint.
2. **Test Live Connectivity (`Ctrl+T`):** Verifies the key against the provider's `/models` endpoint.
3. **Pick Default Model (`Ctrl+D`):** Selects your default model from the live catalog.
4. **Save (`Esc`):** Writes keys to `%APPDATA%\g-code\auth.json` and preferences to `%APPDATA%\g-code\config.toml`.

Check paths, keys, and live endpoints anytime:

```powershell
g-code doctor
```

> **Key Lookup Precedence:** Process environment (`OPENCODE_API_KEY`, `ANTHROPIC_API_KEY`, `OPENROUTER_API_KEY`, etc.) → local `.env` → `%APPDATA%\g-code\auth.json`.

---

## Built-in Tools & Permissions

| Tool | Capabilities | `Ask` (`--ask`) | `Auto` (default) | `Yolo` (`--yolo`) |
| :--- | :--- | :---: | :---: | :---: |
| `read_file` | Line slices, `hashlines: true`, or PNG/JPEG/WebP/GIF images | Auto (workspace) | Auto | Auto |
| `list_files` / `grep` | `.gitignore`-aware walk, glob patterns, context lines | Auto (workspace) | Auto | Auto |
| `lsp` | Zero-dep `symbols` + stdio JSON-RPC `definition`/`references`/`hover` | Auto (workspace) | Auto | Auto |
| `write_file` / `edit_file` | UTF-8 create/overwrite, CRLF-safe multi-hunk & `hashline_edits`, diff | Prompt | Auto (workspace) | Auto |
| `apply_patch` | Multi-file unified patch applicator | Prompt | Auto (workspace) | Auto |
| `run_command` | Secret-scrubbed shell, timeout, spill-to-disk cap, live streaming | Prompt | Prompt | Auto |
| `service` | Background services (`start`/`logs`/`restart`/`stop`/`list`) | Logs/list auto | Logs/list auto | Auto |
| `task` | Isolated subagents (`explore`/`review`/`plan`/`general`, `worktree`) | Policy | Policy | Auto |
| `todowrite` / `todoread` | Session-persisted task checklist | Auto | Auto | Auto |
| `memory` | Incremental `.g-code/MEMORY.md` (`read`/`add`/`confirm`/`remove`) | Auto | Auto | Auto |
| `web_search` / `web_fetch` | Tavily/Brave/Exa/DDG search + SSRF-safe page reader | Search auto | Auto | Auto |
| `load_skill` / `tool_search` | Read `SKILL.md` skills & activate deferred MCP tools | Auto | Auto | Auto |
| `mcp__*` | External `rmcp` MCP tools (stdio / Streamable HTTP) | `readOnlyHint` auto | `readOnlyHint` auto | Auto |

---

## CLI & TUI Reference

### CLI Commands

```text
g-code [OPTIONS] [profile[:model]]     Launch interactive Chat TUI
g-code serve [--port N]                Start localhost HTTP+SSE daemon for G-HUB & scripts
g-code setup                           Configure providers, API keys, and default model
g-code doctor                          Verify config/data paths, keys, and live /models
g-code update                          Check GitHub Releases, verify SHA-256, and update
g-code install | uninstall             Install/remove g-code.exe and manage User PATH
g-code -c | --continue                 Resume the latest chat in the current folder
g-code -r | --resume [id]              Open session picker or resume a specific session
g-code --ask | --auto | --yolo         Set tool permission mode
g-code --secret                        Start in Stealth Plum Secret Mode (no disk history)
g-code exec <prompt...>                Headless CI mode (--model, --json, --verify, --trace)
g-code -V | --version                  Show version
```

### TUI Shortcuts & Slash Commands

| Action | Shortcut | Command |
| :--- | :--- | :--- |
| Options & shortcuts | `Ctrl+H` / `F1` | `/help` |
| Shared settings page | — | `/settings` |
| Switch model (current chat) | `Ctrl+M` | `/model [profile[:model]]` |
| Manage providers & keys | — | `/setup` |
| Manage `g-space` modules | — | `/g-space`, `/g-hub` |
| Resume or delete sessions | `Ctrl+S` | `/sessions` |
| Manage MCP servers & trust | — | `/mcp` |
| Browse or invoke skills | — | `/skills`, `/<skill-name>` |
| Background services & subagents | — | `/services`, `/agents` |
| Diff review, todos & checkpoints | — | `/review`, `/todos`, `/undo`, `/redo` |
| Sound settings & test | — | `/sound [on\|off\|status\|test]` |
| Paste image / screenshot | `Ctrl+V` / `Alt+V` | `/image <path>` |
| Token usage & compaction | `Ctrl+U` | `/usage`, `/compact [focus]` |
| Expand/collapse thinking | `Ctrl+T` | `/thinking` |
| Permission tier | Header pill | `/ask`, `/auto`, `/yolo` |
| Secret Mode toggle | `Ctrl+P` | `/secret`, `/normal` |
| New chat / exit | `Ctrl+L` / `Ctrl+C` | `/new`, `/clear`, `/exit` |

---

## Repository Structure

```text
g-code/
├── assets/
│   └── demo-v0.4.8.gif          # TUI walkthrough GIF
├── crates/
│   ├── g-code-core/             # Daemon server, agent loop, providers, tools, MCP, sounds, sessions
│   ├── g-code-tui/              # ratatui terminal UI, cosmic animations, modals, diffs, settings
│   └── g-code-cli/              # CLI entrypoint, setup, doctor, updater, installer
├── g-space/
│   ├── g-hub/                   # Pure-Rust iced desktop app (G-CODE & G-CHAT, 0 WebView2)
│   ├── g-code-setup/            # Standalone ratatui installer wizard
│   └── modules/
│       └── g-code-browser/      # Optional browser automation MCP module
├── installer/
│   ├── install.ps1              # PowerShell installer script
│   └── g-code.iss               # Inno Setup script
├── Cargo.toml
└── README.md
```

## License

MIT
