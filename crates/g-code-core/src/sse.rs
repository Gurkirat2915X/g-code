//! Incremental Server-Sent Events (SSE) byte-stream parser.

use crate::provider::ProviderError;

/// Single parsed Server-Sent Event frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

/// Incremental byte buffer that extracts complete [`SseEvent`] frames across arbitrary network chunks.
#[derive(Debug, Default)]
pub struct SseParser {
    buf: Vec<u8>,
    state: SseFrameState,
}

#[derive(Debug, Default)]
struct SseFrameState {
    current_event: Option<String>,
    data_lines: String,
    has_data: bool,
}

impl SseParser {
    /// Creates an empty SSE frame parser.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds raw bytes from an HTTP chunk and returns all complete SSE frames parsed so far.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<SseEvent>, ProviderError> {
        self.buf.extend_from_slice(bytes);
        let mut events = Vec::new();
        let mut cursor = 0usize;

        // Scan on raw `\n` (`0x0A`) because `0x0A` never appears inside multi-byte UTF-8 sequences.
        while let Some(rel_nl) = self.buf[cursor..].iter().position(|&b| b == b'\n') {
            let line_end = cursor + rel_nl;
            let mut slice = &self.buf[cursor..line_end];
            if slice.last() == Some(&b'\r') {
                slice = &slice[..slice.len() - 1];
            }
            let line = std::str::from_utf8(slice).map_err(|e| {
                ProviderError::InvalidStream(format!("invalid UTF-8 in SSE line: {e}"))
            })?;
            self.state.process_line(line, &mut events);
            cursor = line_end + 1;
        }
        if cursor > 0 {
            self.buf.drain(..cursor);
        }

        Ok(events)
    }

    /// Flushes any trailing buffered line or pending frame at end-of-stream.
    pub fn finish(&mut self) -> Result<Option<SseEvent>, ProviderError> {
        let mut events = Vec::new();
        if !self.buf.is_empty() {
            let mut raw_line = std::mem::take(&mut self.buf);
            if raw_line.last() == Some(&b'\r') {
                raw_line.pop();
            }
            let line = String::from_utf8(raw_line).map_err(|e| {
                ProviderError::InvalidStream(format!("invalid UTF-8 in SSE tail: {e}"))
            })?;
            self.state.process_line(&line, &mut events);
        }
        self.state.flush_event(&mut events);
        Ok(events.into_iter().next())
    }
}

impl SseFrameState {
    fn process_line(&mut self, line: &str, out: &mut Vec<SseEvent>) {
        if line.is_empty() {
            self.flush_event(out);
            return;
        }
        if line.starts_with(':') {
            return;
        }

        let (field, value) = match line.split_once(':') {
            Some((field, rest)) => (field, rest.strip_prefix(' ').unwrap_or(rest)),
            None => (line, ""),
        };

        match field {
            "event" => self.current_event = Some(value.to_string()),
            "data" => {
                if self.has_data {
                    self.data_lines.push('\n');
                }
                self.data_lines.push_str(value);
                self.has_data = true;
            }
            _ => {}
        }
    }

    fn flush_event(&mut self, out: &mut Vec<SseEvent>) {
        if !self.has_data {
            self.current_event = None;
            return;
        }
        out.push(SseEvent {
            event: self.current_event.take(),
            data: std::mem::take(&mut self.data_lines),
        });
        self.has_data = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chunked_frames_with_split_utf8_and_comments() {
        let payload = concat!(
            ": OPENROUTER PROCESSING\n\n",
            "data: {\"text\":\"hi 🚀\"}\r\n\r\n",
            "event: content_block_delta\n",
            "data: line1\n",
            "data: line2\n\n",
            "data: [DONE]\n\n"
        )
        .as_bytes();

        let mut parser = SseParser::new();
        let mut collected = Vec::new();

        // Feed tiny 3-byte chunks so multi-byte emoji (`🚀`) splits mid-sequence.
        for chunk in payload.chunks(3) {
            collected.extend(parser.feed(chunk).unwrap());
        }
        if let Some(tail) = parser.finish().unwrap() {
            collected.push(tail);
        }

        assert_eq!(
            collected,
            vec![
                SseEvent {
                    event: None,
                    data: "{\"text\":\"hi 🚀\"}".into(),
                },
                SseEvent {
                    event: Some("content_block_delta".into()),
                    data: "line1\nline2".into(),
                },
                SseEvent {
                    event: None,
                    data: "[DONE]".into(),
                },
            ]
        );
    }

    #[test]
    fn finish_flushes_unterminated_trailing_frame() {
        let mut parser = SseParser::new();
        assert!(parser.feed(b"data: partial-end").unwrap().is_empty());

        let last = parser.finish().unwrap();
        assert_eq!(
            last,
            Some(SseEvent {
                event: None,
                data: "partial-end".into(),
            })
        );
    }
}
