//! Zero-dependency content-hash line anchoring (`hashline`) for stale-safe, token-efficient edits.
//! Format inspired by Oh My Pi (`12:a3|line text`).

/// Computes a deterministic 2-hex-character FNV-1a content hash for a single line.
pub fn line_hash(line: &str) -> String {
    let trimmed = line.trim_end_matches('\r');
    let mut h: u32 = 0x811c9dc5;
    for b in trimmed.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    format!("{:02x}", (h ^ (h >> 8) ^ (h >> 16)) & 0xff)
}

/// Computes a short 4-hex-char optimistic-lock tag for an entire file.
pub fn file_tag(content: &str) -> String {
    let mut h: u32 = 0x811c9dc5;
    for b in content.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    format!("{:04x}", (h ^ (h >> 16)) & 0xffff)
}

/// Formats `content` with `LINE:HASH|text` prefixes starting at 1-based `start_line`.
pub fn format_hashlines(content: &str, start_line: usize) -> String {
    let tag = file_tag(content);
    let mut out = format!("#hashline:{tag}\n");
    for (offset, line) in content.lines().enumerate() {
        let num = start_line + offset;
        let hash = line_hash(line);
        out.push_str(&format!("{num}:{hash}|{line}\n"));
    }
    out
}

/// One anchored replacement operation targeting inclusive 1-based `[start, end]` lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashlineEdit {
    pub start_line: usize,
    pub start_hash: String,
    pub end_line: usize,
    pub end_hash: String,
    pub replacement: String,
}

/// Applies anchored `HashlineEdit`s bottom-up with optimistic hash verification.
/// Rejects stale edits instead of silently corrupting the file.
pub fn apply_hashline_edits(content: &str, edits: &[HashlineEdit]) -> Result<String, String> {
    if edits.is_empty() {
        return Err("No hashline edits supplied.".into());
    }
    let has_crlf = content.contains("\r\n");
    let eol = if has_crlf { "\r\n" } else { "\n" };
    let trailing_newline = content.ends_with('\n');
    let mut lines: Vec<String> = content.lines().map(ToOwned::to_owned).collect();

    let mut sorted = edits.to_vec();
    sorted.sort_by(|a, b| b.start_line.cmp(&a.start_line));

    // Validate bounds and reject overlapping ranges against the original line count first.
    let orig_len = lines.len();
    for (i, edit) in sorted.iter().enumerate() {
        if edit.start_line == 0 || edit.end_line < edit.start_line || edit.end_line > orig_len {
            return Err(format!(
                "Hashline range {}:{} out of bounds (file has {orig_len} lines).",
                edit.start_line, edit.end_line,
            ));
        }
        if i > 0 && edit.end_line >= sorted[i - 1].start_line {
            return Err(format!(
                "Overlapping hashline edits: {}:{} overlaps {}:{}.",
                edit.start_line, edit.end_line, sorted[i - 1].start_line, sorted[i - 1].end_line
            ));
        }
    }

    for edit in sorted {
        let s_idx = edit.start_line - 1;
        let e_idx = edit.end_line - 1;
        let actual_start = line_hash(&lines[s_idx]);
        if !actual_start.eq_ignore_ascii_case(&edit.start_hash) {
            return Err(format!(
                "Stale start hash at line {}: expected `{}`, found `{actual_start}`. Re-read the file with `hashlines: true`.",
                edit.start_line, edit.start_hash
            ));
        }
        let actual_end = line_hash(&lines[e_idx]);
        if !actual_end.eq_ignore_ascii_case(&edit.end_hash) {
            return Err(format!(
                "Stale end hash at line {}: expected `{}`, found `{actual_end}`. Re-read the file with `hashlines: true`.",
                edit.end_line, edit.end_hash
            ));
        }
        let rep_lines: Vec<String> = if edit.replacement.is_empty() {
            Vec::new()
        } else {
            edit.replacement.lines().map(ToOwned::to_owned).collect()
        };
        lines.splice(s_idx..=e_idx, rep_lines);
    }

    let mut result = lines.join(eol);
    if trailing_newline && !result.is_empty() {
        result.push_str(eol);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_applies_and_rejects_stale_hashline_edits() {
        let src = "fn main() {\n    println!(\"hi\");\n}\n";
        let formatted = format_hashlines(src, 1);
        assert!(formatted.starts_with("#hashline:"));
        let h2 = line_hash("    println!(\"hi\");");

        let ok = apply_hashline_edits(
            src,
            &[HashlineEdit {
                start_line: 2,
                start_hash: h2.clone(),
                end_line: 2,
                end_hash: h2,
                replacement: "    println!(\"hello world\");".into(),
            }],
        )
        .unwrap();
        assert!(ok.contains("hello world"));

        let stale = apply_hashline_edits(
            src,
            &[HashlineEdit {
                start_line: 2,
                start_hash: "00".into(),
                end_line: 2,
                end_hash: "00".into(),
                replacement: "nope".into(),
            }],
        );
        assert!(stale.is_err());
    }
}
