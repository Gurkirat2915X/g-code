# g-code

A fast, lightweight AI coding assistant & terminal workspace written in **Rust** (`ratatui` + `tokio` + `reqwest`).

![g-code UI demo](assets/demo.gif)

---

## Highlights (`v0.1.0`)

- **Fast Native TUI:** Pure-Rust `ratatui` + `crossterm` interface with an animated `G-CODE` splash reveal (`lightweight agent harness`), low memory footprint, and zero browser/Electron overhead.
- **Full CommonMark + GFM Markdown:** Headings, bold/italic/strikethrough, task lists, blockquotes, fenced code blocks, `<br>` breaks, and viewport-fitted multi-line tables, plus collapsible thinking blocks (`Ctrl+T`, minimized by default).
- **Searchable Two-Pane Model Switcher (`Ctrl+M` / `/model`):** Live `/models` fetching with independent Provider search and Model search panes, free-only filter (`Ctrl+F`), `+ Add Provider (Ctrl+A)`, and `Ctrl+D` to save a global default.
- **Multi-Provider Support:** Built-in presets for **NVIDIA NIM**, **OpenRouter**, and **OpenAI** (with free-tier defaults), plus custom OpenAI-compatible endpoints via `/setup`.
- **Chat-Scoped Sessions (`Ctrl+S` / `/sessions`):** Crash-safe append-only JSONL history under `%LOCALAPPDATA%\g-code\sessions\`. Each chat keeps its own linked provider & model across `-c` / `-r` resumes without affecting new chats.
- **Secret Mode (`--secret` / `Ctrl+P` / `/secret`):** Dedicated magenta stealth theme that suppresses all disk session writes (`Ctrl+P` or `/normal` to switch back).
- **Consistent Keyboard & Mouse Controls:** Full mouse click + scroll-wheel support and a single contextual **`[☰ Options · Ctrl+H]`** footer across every screen.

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

1. **Add an API Key (`Enter`):** Select a provider (`nvidia`, `openrouter`, `openai`) and paste your key, or highlight **`+ Add custom OpenAI-compatible provider`** to configure custom endpoints (e.g. Groq, Together, local OpenAI servers).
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
│   └── demo.gif         # Animated terminal UI walkthrough
├── crates/
│   ├── g-code-core/     # Async HTTP pool, OpenAI-compat SSE client, config/auth, JSONL sessions
│   ├── g-code-tui/      # Interactive ratatui UI, markdown/table renderer, modals, splash
│   └── g-code-cli/      # `g-code` CLI entrypoint, setup, doctor, Windows/Unix installer
├── installer/
│   ├── install.ps1      # PowerShell installer wrapper
│   └── g-code.iss       # Inno Setup Windows installer script
├── Cargo.toml
└── README.md
```
