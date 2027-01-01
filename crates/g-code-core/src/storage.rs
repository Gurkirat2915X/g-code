//! Crash-safe append-only JSONL chat session storage and resume support.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::model::{ContentBlock, Message, Role};

static SESSION_SEQ: AtomicU64 = AtomicU64::new(0);

/// Header record stored on line 1 of every `<id>.jsonl` chat file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMeta {
    pub id: String,
    pub title: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub cwd: String,
    pub profile: String,
    pub model: String,
}

/// One append-only JSONL entry inside a session file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionRecord {
    Meta(SessionMeta),
    Turn {
        timestamp: u64,
        role: Role,
        #[serde(default)]
        thinking: String,
        #[serde(default)]
        content: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        blocks: Vec<ContentBlock>,
    },
    ModelChanged {
        timestamp: u64,
        profile: String,
        model: String,
    },
    Compacted {
        timestamp: u64,
        summary: String,
        #[serde(default)]
        kept_from_turn_idx: usize,
    },
    TodosUpdated {
        timestamp: u64,
        #[serde(default)]
        todos: Vec<crate::todo::TodoItem>,
    },
    Checkpoint {
        timestamp: u64,
        #[serde(default)]
        tree_sha: Option<String>,
        #[serde(default)]
        history_len: usize,
        #[serde(default)]
        entries_len: usize,
    },
}

/// Compact summary shown in the Session Picker list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub cwd: String,
    pub profile: String,
    pub model: String,
    pub turn_count: usize,
}

/// Single restored turn reconstructed from disk.
#[derive(Debug, Clone, PartialEq)]
pub struct RestoredTurn {
    pub role: Role,
    pub thinking: String,
    pub content: String,
    pub blocks: Vec<ContentBlock>,
}

/// Complete restored session ready to load into the TUI and LLM history.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedSession {
    pub meta: SessionMeta,
    pub current_profile: String,
    pub current_model: String,
    pub turns: Vec<RestoredTurn>,
    pub compacted: Option<(String, usize)>,
    pub todos: Vec<crate::todo::TodoItem>,
    pub checkpoints: Vec<(Option<String>, usize, usize)>,
}

impl LoadedSession {
    /// Converts stored turns back into canonical [`Message`] history for the LLM.
    pub fn to_messages(&self) -> Vec<Message> {
        let (mut msgs, start_idx) = match &self.compacted {
            Some((summary, idx)) => (
                vec![crate::compact::build_compacted_seed_message(summary)],
                (*idx).min(self.turns.len()),
            ),
            None => (Vec::new(), 0),
        };
        for t in &self.turns[start_idx..] {
            if !t.blocks.is_empty() {
                msgs.push(Message {
                    role: t.role.clone(),
                    content: t.blocks.clone(),
                });
                continue;
            }
            match t.role {
                Role::User => msgs.push(Message::user(t.content.clone())),
                Role::Assistant => {
                    let mut content = Vec::new();
                    if !t.thinking.is_empty() {
                        content.push(ContentBlock::Thinking {
                            thinking: t.thinking.clone(),
                        });
                    }
                    if !t.content.is_empty() {
                        content.push(ContentBlock::Text {
                            text: t.content.clone(),
                        });
                    }
                    if !content.is_empty() {
                        msgs.push(Message {
                            role: Role::Assistant,
                            content,
                        });
                    }
                }
                Role::System | Role::Tool => {}
            }
        }
        msgs
    }
}

/// File-backed JSONL session store under `%LOCALAPPDATA%\g-code\sessions`.
#[derive(Debug, Clone)]
pub struct SessionStore {
    dir: PathBuf,
    /// Serializes appends across all clones of this store (Arc-shared) so concurrent
    /// writers cannot interleave records in the same `.jsonl` file.
    append_lock: Arc<Mutex<()>>,
}

impl SessionStore {
    /// Creates a store rooted at `dir`.
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            append_lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Creates a new `.jsonl` session file with a derived title from `first_prompt`.
    pub fn create_session(
        &self,
        first_prompt: &str,
        cwd: &str,
        profile: &str,
        model: &str,
    ) -> io::Result<SessionMeta> {
        fs::create_dir_all(&self.dir)?;
        let now = unix_now_secs();
        let seq = SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
        let id = format!("{now}-{:x}-{seq:02}", std::process::id());
        let meta = SessionMeta {
            id: id.clone(),
            title: derive_title(first_prompt),
            created_at: now,
            updated_at: now,
            cwd: cwd.to_string(),
            profile: profile.to_string(),
            model: model.to_string(),
        };
        self.append_record(&id, &SessionRecord::Meta(meta.clone()))?;
        Ok(meta)
    }

    /// Appends one user or assistant message turn to an existing session.
    pub fn append_turn(
        &self,
        session_id: &str,
        role: Role,
        thinking: &str,
        content: &str,
    ) -> io::Result<u64> {
        let now = unix_now_secs();
        self.append_record(
            session_id,
            &SessionRecord::Turn {
                timestamp: now,
                role,
                thinking: thinking.to_string(),
                content: content.to_string(),
                blocks: Vec::new(),
            },
        )?;
        Ok(now)
    }

    /// Appends a compaction checkpoint so resuming uses the summary seed plus `kept_from_turn_idx..`.
    pub fn append_compacted(
        &self,
        session_id: &str,
        summary: &str,
        kept_from_turn_idx: usize,
    ) -> io::Result<u64> {
        let now = unix_now_secs();
        self.append_record(
            session_id,
            &SessionRecord::Compacted {
                timestamp: now,
                summary: summary.to_string(),
                kept_from_turn_idx,
            },
        )?;
        Ok(now)
    }

    /// Persists the current agent todo checklist snapshot for session resume.
    pub fn append_todos(
        &self,
        session_id: &str,
        todos: &[crate::todo::TodoItem],
    ) -> io::Result<u64> {
        let now = unix_now_secs();
        self.append_record(
            session_id,
            &SessionRecord::TodosUpdated {
                timestamp: now,
                todos: todos.to_vec(),
            },
        )?;
        Ok(now)
    }

    /// Persists an `/undo` checkpoint so git-snapshot restoration survives restart.
    pub fn append_checkpoint(
        &self,
        session_id: &str,
        tree_sha: Option<String>,
        history_len: usize,
        entries_len: usize,
    ) -> io::Result<u64> {
        let now = unix_now_secs();
        self.append_record(
            session_id,
            &SessionRecord::Checkpoint {
                timestamp: now,
                tree_sha,
                history_len,
                entries_len,
            },
        )?;
        Ok(now)
    }

    /// Appends a rich canonical [`Message`] (including tool calls, tool results, or images) to a session.
    pub fn append_message(&self, session_id: &str, msg: &Message) -> io::Result<u64> {
        let has_rich_blocks = msg.content.iter().any(|b| {
            matches!(
                b,
                ContentBlock::ToolCall { .. }
                    | ContentBlock::ToolResult { .. }
                    | ContentBlock::Image { .. }
            )
        });
        let thinking = msg
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Thinking { thinking } => Some(thinking.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("");
        let content = msg.text();
        let now = unix_now_secs();
        self.append_record(
            session_id,
            &SessionRecord::Turn {
                timestamp: now,
                role: msg.role.clone(),
                thinking,
                content,
                blocks: if has_rich_blocks {
                    msg.content.clone()
                } else {
                    Vec::new()
                },
            },
        )?;
        Ok(now)
    }

    /// Records a mid-session `/model` switch so resuming restores the latest active model.
    pub fn append_model_change(
        &self,
        session_id: &str,
        profile: &str,
        model: &str,
    ) -> io::Result<()> {
        let now = unix_now_secs();
        self.append_record(
            session_id,
            &SessionRecord::ModelChanged {
                timestamp: now,
                profile: profile.to_string(),
                model: model.to_string(),
            },
        )
    }

    /// Loads a session's metadata, latest model, and turns from disk.
    pub fn load_session(&self, session_id: &str) -> io::Result<LoadedSession> {
        let path = self.session_path(session_id);
        let file = File::open(&path)?;
        let reader = BufReader::new(file);

        let mut meta: Option<SessionMeta> = None;
        let mut current_profile = String::new();
        let mut current_model = String::new();
        let mut turns = Vec::new();
        let mut compacted: Option<(String, usize)> = None;
        let mut todos: Vec<crate::todo::TodoItem> = Vec::new();
        let mut checkpoints: Vec<(Option<String>, usize, usize)> = Vec::new();

        for (line_idx, line_res) in reader.lines().enumerate() {
            let line = line_res?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(record) = serde_json::from_str::<SessionRecord>(trimmed) else {
                // Tolerate a truncated trailing line after an abrupt crash, but surface it
                // so corruption does not silently swallow conversation turns.
                eprintln!(
                    "warning: session file {}:{}: skipping unparseable JSONL line",
                    self.session_path(session_id).display(),
                    line_idx + 1
                );
                continue;
            };
            match record {
                SessionRecord::Meta(m) => {
                    current_profile = m.profile.clone();
                    current_model = m.model.clone();
                    meta = Some(m);
                }
                SessionRecord::Turn {
                    timestamp,
                    role,
                    thinking,
                    content,
                    blocks,
                } => {
                    if let Some(m) = &mut meta {
                        m.updated_at = m.updated_at.max(timestamp);
                    }
                    turns.push(RestoredTurn {
                        role,
                        thinking,
                        content,
                        blocks,
                    });
                }
                SessionRecord::ModelChanged {
                    timestamp,
                    profile,
                    model,
                } => {
                    if let Some(m) = &mut meta {
                        m.updated_at = m.updated_at.max(timestamp);
                    }
                    current_profile = profile;
                    current_model = model;
                }
                SessionRecord::Compacted {
                    timestamp,
                    summary,
                    kept_from_turn_idx,
                } => {
                    if let Some(m) = &mut meta {
                        m.updated_at = m.updated_at.max(timestamp);
                    }
                    compacted = Some((summary, kept_from_turn_idx));
                }
                SessionRecord::TodosUpdated {
                    timestamp,
                    todos: next_todos,
                } => {
                    if let Some(m) = &mut meta {
                        m.updated_at = m.updated_at.max(timestamp);
                    }
                    todos = next_todos;
                }
                SessionRecord::Checkpoint {
                    timestamp,
                    tree_sha,
                    history_len,
                    entries_len,
                } => {
                    if let Some(m) = &mut meta {
                        m.updated_at = m.updated_at.max(timestamp);
                    }
                    checkpoints.push((tree_sha, history_len, entries_len));
                    if checkpoints.len() > 20 {
                        checkpoints.remove(0);
                    }
                }
            }
        }

        let meta = meta.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("session '{session_id}' missing meta header"),
            )
        })?;

        Ok(LoadedSession {
            meta,
            current_profile,
            current_model,
            turns,
            compacted,
            todos,
            checkpoints,
        })
    }

    /// Lists all valid sessions sorted newest-first by `updated_at` without deserializing full turn payloads.
    pub fn list_sessions(&self) -> io::Result<Vec<SessionSummary>> {
        if !self.dir.exists() {
            return Ok(Vec::new());
        }

        let mut summaries = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            if let Ok(summary) = load_session_summary(&path) {
                summaries.push(summary);
            }
        }

        summaries.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        Ok(summaries)
    }

    /// Returns the most recent saved session globally (newest-first across all directories).
    pub fn latest_session(&self) -> io::Result<Option<SessionSummary>> {
        Ok(self.list_sessions()?.into_iter().next())
    }

    /// Returns the most recent session matching `cwd`, or the most recent global session.
    pub fn latest_for_cwd(&self, cwd: &str) -> io::Result<Option<SessionSummary>> {
        let all = self.list_sessions()?;
        if let Some(matched) = all.iter().find(|s| s.cwd.eq_ignore_ascii_case(cwd)) {
            return Ok(Some(matched.clone()));
        }
        Ok(all.into_iter().next())
    }

    /// Deletes a stored session `.jsonl` file.
    pub fn delete_session(&self, session_id: &str) -> io::Result<()> {
        let path = self.session_path(session_id);
        if path.exists() {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    fn session_path(&self, session_id: &str) -> PathBuf {
        let safe: String = session_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.dir.join(format!("{safe}.jsonl"))
    }

    fn append_record(&self, session_id: &str, record: &SessionRecord) -> io::Result<()> {
        let json = serde_json::to_string(record).map_err(io::Error::other)?;
        // Build the full record as one atomic unit (json + newline) so a concurrent
        // writer can never interleave mid-line, then hold the store-wide append lock.
        let mut line = json;
        line.push('\n');
        let _append_guard = self.append_lock.lock().unwrap_or_else(|e| e.into_inner());
        fs::create_dir_all(&self.dir)?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.session_path(session_id))?;
        file.write_all(line.as_bytes())?;
        file.flush()
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum LightSessionLine {
    Meta(SessionMeta),
    Turn {
        timestamp: u64,
    },
    ModelChanged {
        timestamp: u64,
        profile: String,
        model: String,
    },
    Compacted {
        timestamp: u64,
    },
    TodosUpdated {
        timestamp: u64,
    },
    Checkpoint {
        timestamp: u64,
    },
}

fn extract_turn_timestamp_fast(trimmed: &str) -> Option<u64> {
    if !trimmed.starts_with("{\"type\":\"turn\"") || !trimmed.ends_with('}') {
        return None;
    }
    let mut cap = trimmed.len().min(128);
    while cap > 0 && !trimmed.is_char_boundary(cap) {
        cap -= 1;
    }
    let head = &trimmed[..cap];
    let needle = "\"timestamp\":";
    let pos = head.find(needle)?;
    let rest = head[pos + needle.len()..].trim_start();
    let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len == 0 {
        return None;
    }
    rest[..digits_len].parse::<u64>().ok()
}

fn load_session_summary(path: &Path) -> io::Result<SessionSummary> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut meta: Option<SessionMeta> = None;
    let mut current_profile = String::new();
    let mut current_model = String::new();
    let mut turn_count = 0usize;
    let mut line = String::new();

    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(timestamp) = extract_turn_timestamp_fast(trimmed) {
            turn_count += 1;
            if let Some(m) = &mut meta {
                m.updated_at = m.updated_at.max(timestamp);
            }
            continue;
        }
        let Ok(rec) = serde_json::from_str::<LightSessionLine>(trimmed) else {
            continue;
        };
        match rec {
            LightSessionLine::Meta(m) => {
                current_profile = m.profile.clone();
                current_model = m.model.clone();
                meta = Some(m);
            }
            LightSessionLine::Turn { timestamp } => {
                turn_count += 1;
                if let Some(m) = &mut meta {
                    m.updated_at = m.updated_at.max(timestamp);
                }
            }
            LightSessionLine::ModelChanged {
                timestamp,
                profile,
                model,
            } => {
                if let Some(m) = &mut meta {
                    m.updated_at = m.updated_at.max(timestamp);
                }
                current_profile = profile;
                current_model = model;
            }
            LightSessionLine::Compacted { timestamp }
            | LightSessionLine::TodosUpdated { timestamp }
            | LightSessionLine::Checkpoint { timestamp } => {
                if let Some(m) = &mut meta {
                    m.updated_at = m.updated_at.max(timestamp);
                }
            }
        }
    }

    let meta = meta.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing meta"))?;
    Ok(SessionSummary {
        id: meta.id,
        title: meta.title,
        created_at: meta.created_at,
        updated_at: meta.updated_at,
        cwd: meta.cwd,
        profile: current_profile,
        model: current_model,
        turn_count,
    })
}

/// Formats a compact human-readable relative age (`just now`, `5m ago`, `2h ago`, `3d ago`).
pub fn format_relative_age(updated_at: u64, now: u64) -> String {
    let diff = now.saturating_sub(updated_at);
    if diff < 60 {
        "just now".into()
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86_400 {
        format!("{}h ago", diff / 3600)
    } else {
        format!("{}d ago", diff / 86_400)
    }
}

pub fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn derive_title(prompt: &str) -> String {
    let first_line = prompt.lines().next().unwrap_or("").trim();
    let collapsed: String = first_line.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut title: String = collapsed.chars().take(54).collect();
    if collapsed.chars().count() > 54 {
        title.push_str("...");
    }
    if title.is_empty() {
        "Untitled chat".into()
    } else {
        title
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(name: &str) -> SessionStore {
        let dir = std::env::temp_dir().join(format!(
            "g_code_test_{name}_{}_{}",
            std::process::id(),
            unix_now_secs()
        ));
        let _ = fs::remove_dir_all(&dir);
        SessionStore::new(dir)
    }

    #[test]
    fn creates_appends_lists_resumes_and_deletes_sessions() {
        let store = temp_store("crud");

        let meta = store
            .create_session(
                "Explain Rust lifetimes with a tiny example",
                r"C:\Github\g-code",
                "nvidia",
                "nvidia/nemotron-3.5-super-vl-120b-a12b",
            )
            .unwrap();
        assert_eq!(meta.title, "Explain Rust lifetimes with a tiny example");

        store
            .append_turn(&meta.id, Role::User, "", "Explain Rust lifetimes")
            .unwrap();
        store
            .append_turn(
                &meta.id,
                Role::Assistant,
                "Think about &'a",
                "A lifetime ties borrows.",
            )
            .unwrap();
        store
            .append_model_change(&meta.id, "openrouter", "nvidia/nemotron-3.5-super-vl:free")
            .unwrap();

        let list = store.list_sessions().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].turn_count, 2);
        assert_eq!(list[0].profile, "openrouter");
        assert_eq!(list[0].model, "nvidia/nemotron-3.5-super-vl:free");

        let loaded = store.load_session(&meta.id).unwrap();
        assert_eq!(loaded.turns.len(), 2);
        let msgs = loaded.to_messages();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].text(), "Explain Rust lifetimes");
        assert_eq!(msgs[1].text(), "A lifetime ties borrows.");

        store.delete_session(&meta.id).unwrap();
        assert!(store.list_sessions().unwrap().is_empty());

        let _ = fs::remove_dir_all(store.dir());
    }

    #[test]
    fn tolerates_truncated_crash_line_at_end_of_jsonl() {
        let store = temp_store("crash_tail");
        let meta = store
            .create_session("Crash test", "/work", "nvidia", "m1")
            .unwrap();
        store.append_turn(&meta.id, Role::User, "", "hi").unwrap();

        // Simulate abrupt power loss mid-write.
        let mut file = OpenOptions::new()
            .append(true)
            .open(store.dir().join(format!("{}.jsonl", meta.id)))
            .unwrap();
        writeln!(file, "{{\"type\":\"turn\",\"broken\":").unwrap();

        let loaded = store.load_session(&meta.id).unwrap();
        assert_eq!(loaded.turns.len(), 1);

        let _ = fs::remove_dir_all(store.dir());
    }

    #[test]
    fn roundtrips_tool_calls_and_tool_results_in_jsonl() {
        let store = temp_store("tool_blocks");
        let meta = store
            .create_session(
                "Inspect Cargo.toml",
                "/work",
                "anthropic",
                "claude-sonnet-4-6",
            )
            .unwrap();

        store
            .append_message(&meta.id, &Message::user("Read Cargo.toml"))
            .unwrap();
        let assistant_call = Message {
            role: Role::Assistant,
            content: vec![
                ContentBlock::Text {
                    text: "Checking now.".into(),
                },
                ContentBlock::ToolCall {
                    id: "toolu_1".into(),
                    name: "read_file".into(),
                    arguments: serde_json::json!({"path": "Cargo.toml"}),
                },
            ],
        };
        store.append_message(&meta.id, &assistant_call).unwrap();
        let tool_res = Message::tool_result("toolu_1", "1 | [workspace]\n", false);
        store.append_message(&meta.id, &tool_res).unwrap();

        let loaded = store.load_session(&meta.id).unwrap();
        let msgs = loaded.to_messages();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[1], assistant_call);
        assert_eq!(msgs[2], tool_res);

        // Create a second session in another folder; latest_session picks the newest across folders.
        let newer = store
            .create_session("Other folder chat", "/other-proj", "nvidia", "m2")
            .unwrap();
        assert_ne!(newer.id, meta.id);
        let latest = store.latest_session().unwrap().unwrap();
        assert_eq!(latest.id, newer.id);
        assert_eq!(latest.cwd, "/other-proj");

        let _ = fs::remove_dir_all(store.dir());
    }

    #[test]
    fn roundtrips_user_image_blocks_in_jsonl() {
        let store = temp_store("image_blocks");
        let meta = store
            .create_session("Show a chart", "/work", "anthropic", "claude-sonnet-4-6")
            .unwrap();

        let user_msg = Message::user_with_images(
            "Render this diagram",
            vec![("image/png".into(), "aGVsbG8=".into(), None)],
        );
        store.append_message(&meta.id, &user_msg).unwrap();

        let loaded = store.load_session(&meta.id).unwrap();
        let msgs = loaded.to_messages();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0], user_msg);
        assert!(matches!(msgs[0].content[1], ContentBlock::Image { .. }));

        let _ = fs::remove_dir_all(store.dir());
    }

    #[test]
    fn restores_compacted_seed_plus_retained_tail_without_losing_disk_turns() {
        let store = temp_store("compacted");
        let meta = store
            .create_session("Compacted chat", "/work", "nvidia", "m1")
            .unwrap();
        store.append_turn(&meta.id, Role::User, "", "u0").unwrap();
        store.append_turn(&meta.id, Role::Assistant, "", "a0").unwrap();
        store.append_turn(&meta.id, Role::User, "", "u1").unwrap();
        store.append_turn(&meta.id, Role::Assistant, "", "a1").unwrap();
        store
            .append_compacted(&meta.id, "Summary of turn 0", 2)
            .unwrap();

        let loaded = store.load_session(&meta.id).unwrap();
        assert_eq!(loaded.turns.len(), 4);
        let msgs = loaded.to_messages();
        assert_eq!(msgs.len(), 3);
        assert!(msgs[0].text().contains("Summary of turn 0"));
        assert_eq!(msgs[1].text(), "u1");
        assert_eq!(msgs[2].text(), "a1");

        let summary = store
            .list_sessions()
            .unwrap()
            .into_iter()
            .find(|s| s.id == meta.id)
            .unwrap();
        assert_eq!(summary.turn_count, 4);

        let _ = fs::remove_dir_all(store.dir());
    }

    #[test]
    fn roundtrips_todos_and_checkpoints_without_inflating_turn_count() {
        let store = temp_store("todos_checkpoints");
        let meta = store
            .create_session("Track todos", "/work", "anthropic", "claude-sonnet-4-6")
            .unwrap();
        store.append_turn(&meta.id, Role::User, "", "start").unwrap();
        let todos = vec![crate::todo::TodoItem {
            id: "1".into(),
            content: "Add cache breakpoints".into(),
            status: crate::todo::TodoStatus::Completed,
        }];
        store.append_todos(&meta.id, &todos).unwrap();
        store
            .append_checkpoint(&meta.id, Some("abc123def".into()), 1, 1)
            .unwrap();

        let loaded = store.load_session(&meta.id).unwrap();
        assert_eq!(loaded.todos, todos);
        assert_eq!(loaded.checkpoints, vec![(Some("abc123def".into()), 1, 1)]);

        let summary = store
            .list_sessions()
            .unwrap()
            .into_iter()
            .find(|s| s.id == meta.id)
            .unwrap();
        assert_eq!(summary.turn_count, 1);

        let _ = fs::remove_dir_all(store.dir());
    }
}
