# g-code

A fast, lightweight autonomous AI coding agent & terminal workspace written in **Rust** (`ratatui` + `tokio` + `reqwest`) — supporting **Anthropic (Claude)**, **OpenRouter**, **NVIDIA NIM**, **OpenAI**, and custom OpenAI-compatible APIs with built-in file/shell tools, colored diff approvals, and zero browser or Node/Electron overhead.

![g-code v0.2.0 UI demo](assets/demo-v0.2.0.gif)

---

## Highlights (`v0.3.0`)

- **Official `rmcp` MCP Integration (`/mcp`):** Connect global `[mcp.servers]` (`config.toml`) and project `.mcp.json` / `.g-code/mcp.json` servers over **stdio** or **Streamable HTTP** with `${VAR}` env expansion, workspace trust verification before spawning repo stdio commands, `mcp__*` permission gating (`readOnlyHint` aware), and `g-code doctor` diagnostics.
- **Dynamic Toolset (`tool_search`) & Context Compaction (`/compact`):** MCP tools register as deferred schemas activated on demand via `tool_search` (preserving prompt-cache prefixes). Context auto-compacts at **75%** (`150k/200k`) using structured 6-section summarization plus non-destructive wire micro-compaction, `G-CODE.md` / `AGENTS.md` instructions, and `SessionRecord::Compacted` JSONL checkpoints.
- **Local & Global Agent Skills (`/skills` & `/<skill>`):** Progressive-disclosure `SKILL.md` discovery across `.g-code/skills`, `.agents/skills`, and `.claude/skills` (project overrides global), browser modal (`/skills`), direct `/<skill>` invocation, and auto-allowed `load_skill`.
- **Multimodal Vision & Clipboard/Drag Paste:** Attach screenshots or diagrams via `Ctrl+V` / `Alt+V` (OS clipboard via `arboard`), drag-and-drop file path paste, `/image <path>`, or agent `read_file` on PNG/JPEG/WebP/GIF images (auto-scaled to `<= 1568px` PNG/original bytes across Anthropic and OpenAI-compatible VL endpoints).
- **O(viewport) Virtualization & 40-Entry History Paging:** Virtualized chat rendering + paged loading (`"↑ Load earlier messages"`) keep long resumed transcripts responsive.
- **Post-Update Release Notes Screen (`/whatsnew`):** Self-updates (`g-code update` / `/update`) save the GitHub release notes and open a scrollable **"What's New"** Markdown modal automatically after restart.
- **Autonomous Agent Loop, Services & 3-Tier Policy (`Ask` / `Auto` / `Yolo`):** Built-in `read_file`, `list_files`, `grep`, CRLF-safe `edit_file`, `write_file`, `run_command`, persistent background `service` manager (`/services`), multi-provider (`Anthropic` + `OpenAI-compat`), Secret Mode (`Ctrl+P`), and chat-scoped JSONL sessions (`Ctrl+S`).

---

## Built-in Agent Tools & Permissions

Every prompt runs inside a workspace-aware coding loop (`cwd`, OS/shell, Git branch/dirty count, top-level files) with collapsible tool cards and live colored unified diffs:

| Tool | Capabilities | `Ask` (default) | `Auto` (`--auto`) | `Yolo` (`--yolo`) |
| :--- | :--- | :---: | :---: | :---: |
| `read_file` | 1-based line slices, continuation hint, OR PNG/JPEG/WebP/GIF vision image | Auto (workspace) | Auto | Auto |
| `list_files` | Bounded depth walk, glob `pattern`, `.gitignore` aware | Auto (workspace) | Auto | Auto |
| `grep` | `file_pattern`, `files_only`, `context_lines`, `.gitignore` | Auto (workspace) | Auto | Auto |
| `write_file` | Create/overwrite UTF-8 files + parent dir creation + diff | Prompt `[Y/A/N]` | Auto (workspace) | Auto |
| `edit_file` | CRLF-safe exact & multi-hunk `edits` + unified diff | Prompt `[Y/A/N]` | Auto (workspace) | Auto |
| `run_command` | Timeout + head/tail cap + live streamed output + prefix scope | Prompt `[Y/A/N]` | Prompt `[Y/A/N]` | Auto |
| `service` | Persistent background services (`start`/`logs`/`restart`/`stop`/`list`) | Logs/list auto | Logs/list auto | Auto |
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
g-code --auto                          Auto-approve workspace edits (still asks on shell)
g-code --yolo                          Auto-approve all workspace tools & shell commands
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
│   └── demo-v0.2.0.gif  # Animated terminal UI walkthrough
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
