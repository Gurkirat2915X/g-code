# g-code

A lightweight, high-performance coding agent harness written in Rust.

## Core Differentiators

- **Shadow-Git Time-Travel Checkpoints:** Captures lightweight content snapshots before every file edit or shell command in an isolated shadow git index—giving deterministic rollback without polluting your repository's `.git` history.
- **Native `tree-sitter` Repo Map:** Extracts structural outlines (symbols, signatures, line ranges) natively in Rust so the agent navigates large codebases with minimal token waste.
- **Dual-Headed Runtime:**
  - **Primary UI (`ratatui` TUI):** Fast startup, minimal memory footprint, zero browser overhead.
  - **Optional Web Inspector:** Headless core streams structured `AgentEvent`s so an optional local HTTP/SSE server can expose context budgets, tool timings, and session replays.
- **Capability Sandbox & Guardrails:** Explicit read/write/command policies, hard timeouts, and smart output truncation.
- **Visible Context Budget & Surgical Pruning:** Live breakdown of context usage (`system`, `repo map`, `files`, `tool outputs`) with targeted compaction.

## Planned Structure

```text
g-code/
├── crates/
│   ├── g-code-core/   # LLM client, agent loop, tools, checkpoints, tree-sitter map
│   ├── g-code-tui/    # Lightweight terminal UI (ratatui + crossterm)
│   └── g-code-cli/    # Binary entrypoint (`g-code`)
└── README.md
```

## Status

Initial repository setup. Architecture and Step 1 coming next.
