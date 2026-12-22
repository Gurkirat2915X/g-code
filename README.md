# g-code

A fast, lightweight autonomous AI coding agent & terminal workspace written in **Rust** (`ratatui` + `tokio` + `reqwest`) — supporting **Anthropic (Claude)**, **OpenRouter**, **NVIDIA NIM**, **OpenAI**, and custom OpenAI-compatible APIs with built-in file/shell tools, colored diff approvals, and zero browser or Node/Electron overhead.

![g-code v0.4.0 UI demo](assets/demo-v0.4.0.gif)

---

## Highlights (`v0.4.4`)

- **Localhost Daemon (`g-code serve`) & Decoupled `g-hub` Desktop App (~3.66 MB):**
  - Run `g-code serve [--port N]` to expose a zero-new-dependency `127.0.0.1` HTTP/1.1 + SSE daemon with ephemeral port + bearer token (`<data_dir>/server.json`).
  - **`g-hub.exe`** (Tauri v2 + React + TypeScript + Bun) connects directly to `g-code serve` with zero compile-time coupling to `g-code-core`, matching the TUI's deep-space design (`G-HUB` boot splash, blocky `G-CHAT` / `G-CODE` logos, shooting stars, `GSpaceOverlay` animations, full zero-dependency GFM Markdown tables/lists/links).
- **`/g-space` Store & Auto-Update:** One-click cosmic install, `✕ Uninstall` (`d` / click), real `manifest.json` version tracking, and silent startup auto-update for **`g-code-browser`** and **`g-hub`** (creates a Windows Desktop shortcut automatically; launch anytime with **`/g-hub`**).
- **Deep-Space UI, Simple Chat Mode & Harness Upgrades:** Edge-to-edge nebula + twinkling stars + shooting stars (3s boot splash & Ready screen), `/chat` & `/code` modes, framed scrollable thinking card, redesigned `/usage` modal, interactive Antigravity-style queue strip, `/checkpoints` rollback modal, async background subagents + split-pane live `/agents` inspector, `System32` shadow-git protection, and `CREATE_NO_WINDOW` across all Windows subprocesses.
- **Cutting-Edge Harness Upgrade (Zero Extra Bloat, ~6 MB Binary):**
  - **Parallel Read-Only Subagents (`task`) & `/agents` Modal:** Run `explore`, `review`, and `plan` subagents concurrently in a `JoinSet`, or isolate write-capable `general` workers in detached **`git worktree`** checkouts (`worktree: true`).
  - **Independent Critic `/review` Flow:** One-command read-only audit of `git diff` with prioritized findings (per `arXiv:2610.34577`).
  - **Hashline Anchored Edits (`hashlines: true` / `hashline_edits`):** Optional `LINE:HASH` optimistic-lock editing that eliminates whitespace retry loops and stale-read corruption.
  - **Lightweight Repo Map & Live Stdio LSP (`lsp`):** Dirty/reference-weighted `<repo_map>` in the system prompt + zero-dep `symbols` outline + bounded-timeout stdio JSON-RPC `definition`/`references`/`hover` for `rust-analyzer`, `typescript-language-server`, and `pylsp`.
  - **Context & Memory Engineering:** Anthropic **`cache_control` ephemeral breakpoints**, Observational Memory extraction on compaction, ACE-style incremental **`.g-code/MEMORY.md`** (`memory` tool), event-driven **`.g-code/rules/*.md`** glob rule injection, persistent JSONL **`todos`** (`/todos`) & **`/undo` / `/redo`** shadow git checkpoints.
  - **Security & Deterministic Guardrails:** Spill-to-disk tool output truncation (`.g-code/outputs/<id>.log`), automatic **API secret env-var scrubbing** in child shells, full **SSRF/private-IP guard** in `web_fetch`, deterministic **`[hooks]`** lifecycle scripts (`exit 2` blocks tool calls), and OS sandbox detection.
  - **Headless CI & Tracing (`g-code exec`):** Run non-interactively with `--json` NDJSON events, `--verify "<cmd>"`, `--trace <path>`, `--max-steps`, and `--auto`/`--yolo`.
- **Previously Shipped in `v0.3.x`:** Official `rmcp` MCP integration (`/mcp` with one-click Browser presets: `playwright`, `browse`, `chrome-devtools`), dynamic `tool_search`, local/global `SKILL.md` skills (`/skills`), hybrid `web_search` + `web_fetch`, multimodal clipboard/drag image paste (`Ctrl+V` / `Alt+V`), OpenCode-style native sounds (`/sound`), virtualized paging, and post-update **"What's New"** notes (`/whatsnew`).

---

## Built-in Agent Tools & Permissions

Every prompt runs inside a workspace-aware coding loop (`cwd`, OS/shell, Git branch/dirty count, `<repo_map>`, `<project_memory>`) with collapsible tool cards and tinted unified diffs:

| Tool | Capabilities | `Ask` (`--ask`) | `Auto` (default) | `Yolo` (`--yolo`) |
| :--- | :--- | :---: | :---: | :---: |
| `read_file` | Line slices, optional `hashlines: true`, OR PNG/JPEG/WebP/GIF image | Auto (workspace) | Auto | Auto |
| `list_files` | Bounded depth walk, glob `pattern`, `.gitignore` aware | Auto (workspace) | Auto | Auto |
| `grep` | `file_pattern`, `files_only`, `context_lines`, `.gitignore` | Auto (workspace) | Auto | Auto |
| `lsp` | Zero-dep `symbols` + stdio JSON-RPC `definition`/`references`/`hover` | Auto (workspace) | Auto | Auto |
| `write_file` | Create/overwrite UTF-8 files + parent dir creation + diff | Prompt `[Y/A/N]` | Auto (workspace) | Auto |
| `edit_file` | CRLF-safe exact, multi-hunk `edits`, fuzzy fallback, & `hashline_edits` | Prompt `[Y/A/N]` | Auto (workspace) | Auto |
| `apply_patch` | Multi-file unified patch applicator | Prompt `[Y/A/N]` | Auto (workspace) | Auto |
| `run_command` | Secret-scrubbed shell, timeout, spill-to-disk cap, live streaming | Prompt `[Y/A/N]` | Prompt `[Y/A/N]` | Auto |
| `service` | Persistent background services (`start`/`logs`/`restart`/`stop`/`list`) | Logs/list auto | Logs/list auto | Auto |
| `task` | Isolated subagents (`explore`/`review`/`plan`/`general`, `worktree`) | Subagent policy | Subagent policy | Auto |
| `todowrite` / `todoread` | Session-persisted task checklist | Auto | Auto | Auto |
| `memory` | ACE-style incremental `.g-code/MEMORY.md` (`read`/`add`/`confirm`/`remove`) | Auto | Auto | Auto |
| `web_search` / `web_fetch` | Hybrid web search (Tavily/Brave/Exa/DDG) + SSRF-safe page reader | Search auto | Auto | Auto |
| `load_skill` / `tool_search` | Read verified `SKILL.md` & activate deferred MCP tools | Auto | Auto | Auto |
| `mcp__*` | External `rmcp` MCP tools (stdio / Streamable HTTP) | `readOnlyHint` auto | `readOnlyHint` auto | Auto |

---

## Installation & Setup

### Option 1: Download Prebuilt Windows Binary (Recommended)

1. Download **`g-code.exe`** from the [Latest Release](https://github.com/Gurkirat2915X/g-code/releases/latest).
2. Double-click `g-code.exe` (or run `.\g-code.exe install` from PowerShell):
   - Installs to `%LOCALAPPDATA%\Programs\g-code\bin\g-code.exe` and adds it to your User `PATH`.
   - If `g-code` is already present in your `PATH`, re-running setup/install replaces the `.exe` in place without duplicating `PATH` entries.
3. Open any new terminal and run:
   ```powershell
   g-code
   ```

### Option 2: Build From Source

Requires Rust `1.85+` (Edition `2024`).

```powershell
git clone https://github.com/Gurkirat2915X/g-code.git
cd g-code
cargo build --release
.\target\release\g-code.exe install
```

Or install directly with the helper script:

```powershell
.\installer\install.ps1
```

---

## First-Time Provider & API Key Setup

If no API keys are detected on launch, `g-code` opens the interactive **Setup Wizard** automatically (open anytime with `g-code setup` or `/setup` inside chat):

1. **Add an API Key (`Enter`):** Select a provider (`anthropic`, `nvidia`, `openrouter`, `openai`) and paste your key, or highlight **`+ Add custom OpenAI-compatible provider`** to configure custom endpoints (e.g. Groq, Together, local OpenAI servers).
2. **Import from OpenCode (`Ctrl+I`, optional):** Automatically imports matching provider keys if OpenCode's `auth.json` exists on your machine.
3. **Test Live Connectivity (`Ctrl+T`):** Calls the provider's `/models` endpoint live to verify the key and show available model count.
4. **Pick Default Provider & Model (`Ctrl+D`):** Opens the live Model Picker so you choose your default model from the provider's catalog.
5. **Save (`Esc`):** Saves keys globally to `%APPDATA%\g-code\auth.json` and preferences to `%APPDATA%\g-code\config.toml`.

Verify paths, keys, and live endpoints anytime from the terminal:

```powershell
g-code doctor
```

> **Key Lookup Precedence:** Process Environment (`NVIDIA_API_KEY`, `OPENROUTER_API_KEY`, etc.) → Local `.env` file → Global `%APPDATA%\g-code\auth.json`.

---

## CLI Usage & TUI Reference

### CLI Commands & Flags

```text
g-code [OPTIONS] [profile[:model]]     Launch interactive Chat TUI
g-code setup                           Open Provider, Default Model & API Key Setup Wizard
g-code doctor                          Check config/data paths, API keys, and live /models
g-code update                          Check GitHub Releases, verify SHA-256, and update binary
g-code install                         Install or replace g-code.exe and register User PATH
g-code uninstall                       Remove installed g-code.exe and clean up User PATH
g-code help | -h | --help              Show CLI help message
g-code -V | --version                  Show version
g-code -c | --continue                 Resume the latest saved chat in this folder
g-code -r | --resume [id]              Open Session Picker or resume a specific session ID
g-code --secret                        Start in Secret Mode (stealth theme, no disk history)
g-code --ask                           Prompt on edits & shell commands
g-code --auto                          Default: auto-approve workspace edits (asks on shell)
g-code --yolo                          Auto-approve all workspace tools & shell commands
g-code exec <prompt...>                Headless CI agent mode (--model, --json, --verify, --trace, --max-steps)
g-code --no-update-check               Skip background GitHub release check on launch
g-code <profile[:model]> <prompt...>   Run a one-shot streaming query in the terminal
```

### TUI Slash Commands & Shortcuts

| Action | Shortcut | Slash Command |
| :--- | :--- | :--- |
| Options & commands dialog | `Ctrl+H` / `F1` | `/help` |
| Switch provider & model (this chat) | `Ctrl+M` | `/model [profile[:model]]` |
| Manage MCP servers & workspace trust | — | `/mcp` |
| Browse or run local & global skills | — | `/skills`, `/<skill-name>` |
| Inspect, restart, or stop services | — | `/services` |
| Inspect running/recent subagents | — | `/agents` |
| Independent read-only diff review | — | `/review [focus]` |
| Show session todo checklist | — | `/todos` |
| Undo / redo turn & git snapshot | — | `/undo`, `/redo` |
| Configure notification sounds | — | `/sound [on|off|test]` |
| Resume or manage saved chats | `Ctrl+S` | `/sessions` |
| Configure providers, keys & default | — | `/setup` |
| Attach image / paste screenshot | `Ctrl+V` / `Alt+V` | `/image <path>` |
| Compact older conversation turns | — | `/compact [focus]` |
| Token & 200k context breakdown | `Ctrl+U` | `/usage` |
| Switch tool permission tier | Click header pill | `/ask`, `/auto`, `/yolo` |
| Expand / minimize thinking blocks | `Ctrl+T` | `/thinking` |
| Start a new chat (resets to default) | `Ctrl+L` | `/new`, `/clear` |
| Toggle Secret Mode / return normal | `Ctrl+P` | `/secret`, `/normal` |
| View What's New release notes | — | `/whatsnew`, `/release` |
| Check & install GitHub release | — | `/update` |
| Exit `g-code` (or cancel stream) | `Ctrl+C` | `/exit`, `/quit` |

---

## Repository Structure

```text
g-code/
├── assets/
│   └── demo-v0.4.0.gif  # Animated Tokyo Night Storm UI walkthrough
├── crates/
│   ├── g-code-core/     # Async HTTP pool, OpenAI/Anthropic clients, agent loop, tools, policy, sessions
│   ├── g-code-tui/      # Interactive ratatui UI, approval cards, diffs, markdown/tables, modals
│   └── g-code-cli/      # `g-code` CLI entrypoint, setup, doctor, updater, installer
├── installer/
│   ├── install.ps1      # PowerShell installer wrapper
│   └── g-code.iss       # Inno Setup Windows installer script
├── Cargo.toml
└── README.md
```
