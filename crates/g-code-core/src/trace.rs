//! OTel-compatible append-only JSONL trace exporter and cache/cost summary helpers.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// One structured span record suitable for offline evals and OTel ingestion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceSpan {
    pub timestamp_ms: u128,
    pub session_id: String,
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub cached_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// Lightweight file-backed span writer.
#[derive(Debug, Clone)]
pub struct TraceWriter {
    path: PathBuf,
    session_id: String,
}

impl TraceWriter {
    pub fn new(path: PathBuf, session_id: impl Into<String>) -> Self {
        Self {
            path,
            session_id: session_id.into(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn record(&self, mut span: TraceSpan) {
        if span.session_id.is_empty() {
            span.session_id = self.session_id.clone();
        }
        if span.timestamp_ms == 0 {
            span.timestamp_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
        }
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            && let Ok(line) = serde_json::to_string(&span)
        {
            let _ = writeln!(file, "{line}");
        }
    }
}

/// Aggregate stats computed from a trace JSONL file.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct TraceSummary {
    pub span_count: usize,
    pub error_count: usize,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
}

impl TraceSummary {
    pub fn cache_hit_rate(&self) -> f64 {
        let total = self.input_tokens + self.cached_tokens;
        if total == 0 {
            0.0
        } else {
            (self.cached_tokens as f64 / total as f64) * 100.0
        }
    }
}

/// Reads and summarizes a JSONL trace file.
pub fn summarize_trace_file(path: &Path) -> std::io::Result<TraceSummary> {
    let raw = fs::read_to_string(path)?;
    let mut sum = TraceSummary::default();
    for line in raw.lines() {
        let Ok(span) = serde_json::from_str::<TraceSpan>(line.trim()) else {
            continue;
        };
        sum.span_count += 1;
        if span.is_error {
            sum.error_count += 1;
        }
        sum.input_tokens += span.input_tokens;
        sum.cached_tokens += span.cached_tokens;
        sum.output_tokens += span.output_tokens;
    }
    Ok(sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_summarizes_trace_spans() {
        let path = std::env::temp_dir().join(format!(
            "g_code_trace_{}_{}.jsonl",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let writer = TraceWriter::new(path.clone(), "sess-1");
        writer.record(TraceSpan {
            timestamp_ms: 1,
            session_id: String::new(),
            kind: "llm_turn".into(),
            name: "step-1".into(),
            duration_ms: 420,
            input_tokens: 200,
            cached_tokens: 800,
            output_tokens: 90,
            is_error: false,
            detail: String::new(),
        });
        let summary = summarize_trace_file(&path).unwrap();
        assert_eq!(summary.span_count, 1);
        assert!((summary.cache_hit_rate() - 80.0).abs() < 0.01);
        let _ = fs::remove_file(&path);
    }
}
