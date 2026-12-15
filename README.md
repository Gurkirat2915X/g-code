# g-code

A fast, lightweight autonomous AI coding agent & terminal workspace written in **Rust** (`ratatui` + `tokio` + `reqwest`) — supporting **Anthropic (Claude)**, **OpenRouter**, **NVIDIA NIM**, **OpenAI**, and custom OpenAI-compatible APIs with built-in file/shell tools, colored diff approvals, and zero browser or Node/Electron overhead.

![g-code v0.2.0 UI demo](assets/demo-v0.2.0.gif)

---

## Highlights (`v0.2.0`)

- **Autonomous Agent Loop & Built-in Coding Tools:** Multi-step execution loop (`read_file` with continuation hints, `list_files`, `.gitignore`-aware `grep` with glob/`files_only`/`context_lines`, CRLF-safe multi-hunk `edit_file`, `write_file`, and live-streamed `run_command`) with collapsible tool cards and colored diffs.
- **3-Tier Permission Policy (`Ask` / `Auto` / `Yolo`):** Default **`Ask`** auto-allows workspace reads and prompts with `[Allow Y] · [Always A] · [Deny N]` (prefix-scoped for commands like `cmd:cargo test`); **`Auto`** (`/auto` / `--auto`) auto-allows workspace edits while gating shell commands; **`Yolo`** (`/yolo` / `--yolo`) auto-approves all workspace tools & commands.
- **Multi-Provider Support (OpenAI-Compat + Anthropic Claude):** Native **`AnthropicProvider`** (`/v1/messages`, `/v1/models`) alongside **NVIDIA NIM**, **OpenRouter**, **OpenAI**, and custom endpoints via `/setup` and `Ctrl+M`.
- **Fast Native TUI & Markdown:** Pure-Rust `ratatui` + `crossterm` UI with fixed-height scrollable command palette (`↑↓` / wheel), 200k context ring + `Ctrl+U` breakdown modal, top-right version indicator, GitHub release self-updater (`/update`), and **Secret Mode** (`Ctrl+P` / `/secret`).
- **Chat-Scoped Sessions (`Ctrl+S` / `/sessions`):** Crash-safe append-only JSONL history preserving messages, tool calls, tool results, and linked model per chat across `-c` / `-r` resumes.

---

## Built-in Agent Tools & Permissions

Every prompt runs inside a workspace-aware coding loop (`cwd`, OS/shell, Git branch/dirty count, top-level files) with collapsible tool cards and live colored unified diffs:

| Tool | Capabilities | `Ask` (default) | `Auto` (`--auto`) | `Yolo` (`--yolo`) |
| :--- | :--- | :---: | :---: | :---: |
| `read_file` | 1-based line slices + `start_line` continuation hint | Auto (workspace) | Auto | Auto |
| `list_files` | Bounded depth walk, glob `pattern`, `.gitignore` aware | Auto (workspace) | Auto | Auto |
| `grep` | `file_pattern`, `files_only`, `context_lines`, `.gitignore` | Auto (workspace) | Auto | Auto |
| `write_file` | Create/overwrite UTF-8 files + parent dir creation + diff | Prompt `[Y/A/N]` | Auto (workspace) | Auto |
| `edit_file` | CRLF-safe exact & multi-hunk `edits` + unified diff | Prompt `[Y/A/N]` | Auto (workspace) | Auto |
| `run_command` | Timeout + head/tail cap + live streamed output + prefix scope | Prompt `[Y/A/N]` | Prompt `[Y/A/N]` | Auto |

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
| Resume or manage saved chats | `Ctrl+S` | `/sessions` |
| Configure providers, keys & default | — | `/setup` |
| Token & 200k context breakdown | `Ctrl+U` | `/usage` |
| Switch tool permission tier | Click header pill | `/ask`, `/auto`, `/yolo` |
| Expand / minimize thinking blocks | `Ctrl+T` | `/thinking` |
| Start a new chat (resets to default) | `Ctrl+L` | `/new`, `/clear` |
| Toggle Secret Mode / return normal | `Ctrl+P` | `/secret`, `/normal` |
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
