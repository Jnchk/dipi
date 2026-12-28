//! Pure markdown parsing helpers (tables, links) shared by frontends.

use crate::presentation::session_text::{char_display_width, display_width};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableAlign {
    Left,
    Right,
    Center,
}

pub fn split_table_row(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let trimmed = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix('|').unwrap_or(trimmed);
    trimmed
        .split('|')
        .map(|cell| cell.trim().to_string())
        .collect()
}

pub fn is_table_separator(line: &str) -> bool {
    if !line.contains('-') {
        return false;
    }
    let cells = split_table_row(line);
    !cells.is_empty()
        && cells.iter().all(|cell| {
            !cell.is_empty()
                && cell.contains('-')
                && cell.chars().all(|c| c == '-' || c == ':' || c == ' ')
        })
}

/// Validate a markdown link target for OSC 8 hyperlink output. Only simple
/// `http(s)`/`mailto` URLs without control/whitespace characters are allowed;
/// other schemes (`javascript:`, `data:`, `file:`, ...) and injection attempts
/// return `None` so the terminal only shows plain text fallback.
pub fn sanitize_osc8_url(raw: &str) -> Option<String> {
    let url = raw.trim();
    if url.is_empty() || url.len() > 2048 {
        return None;
    }
    if url.chars().any(|c| {
        c.is_control()
            || c.is_whitespace()
            || c == '\u{7f}'
            // Rendered control pictures produced by terminal-control sanitization
            // (for example ESC -> ␛, BEL -> ␇) or the C1 replacement char must
            // never survive into an OSC 8 URI.
            || ('\u{2400}'..='\u{2426}').contains(&c)
            || c == '\u{fffd}'
    }) {
        return None;
    }
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
    {
        Some(url.to_string())
    } else {
        None
    }
}

pub fn table_aligns(separators: &[String], cols: usize) -> Vec<TableAlign> {
    (0..cols)
        .map(|i| {
            let sep = separators.get(i).map(String::as_str).unwrap_or("---");
            if sep.starts_with(':') && sep.ends_with(':') {
                TableAlign::Center
            } else if sep.ends_with(':') {
                TableAlign::Right
            } else {
                TableAlign::Left
            }
        })
        .collect()
}

pub fn table_column_widths(natural: &[usize], max_width: usize, overhead: usize) -> Vec<usize> {
    let mins = vec![1usize; natural.len()];
    table_column_widths_with_min(natural, max_width, overhead, &mins)
}

pub fn table_column_widths_with_min(
    natural: &[usize],
    max_width: usize,
    overhead: usize,
    min_widths: &[usize],
) -> Vec<usize> {
    let min_for = |i: usize| min_widths.get(i).copied().unwrap_or(1).max(1);
    let mut widths: Vec<usize> = natural
        .iter()
        .enumerate()
        .map(|(i, w)| (*w).clamp(min_for(i), max_width.max(1)))
        .collect();
    while widths.iter().sum::<usize>() + overhead > max_width {
        let Some((widest, _)) = widths
            .iter()
            .enumerate()
            .filter(|(i, w)| **w > min_for(*i))
            .max_by_key(|(_, w)| **w)
        else {
            break;
        };
        widths[widest] -= 1;
    }
    widths
}

/// Wrap a table cell's plain text to a display width (CJK/wide characters and
/// combining marks aware). Word boundaries are preferred for space-separated
/// text; long words and CJK runs break by display width. Never truncates.
pub fn wrap_table_cell(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for paragraph in text.split('\n') {
        if paragraph.trim().is_empty() {
            out.push(String::new());
            continue;
        }
        let mut current = String::new();
        let mut used = 0usize;
        for word in paragraph.split_whitespace() {
            let word_w = display_width(word);
            if !current.is_empty() && used + 1 + word_w > width {
                out.push(std::mem::take(&mut current));
                used = 0;
            }
            if current.is_empty() && word_w <= width {
                current.push_str(word);
                used = word_w;
                continue;
            }
            if !current.is_empty() && used + 1 + word_w <= width {
                current.push(' ');
                current.push_str(word);
                used += 1 + word_w;
                continue;
            }
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
                used = 0;
            }
            for ch in word.chars() {
                let cw = char_display_width(ch);
                if !current.is_empty() && used + cw > width {
                    out.push(std::mem::take(&mut current));
                    used = 0;
                }
                current.push(ch);
                used += cw;
            }
            if used > width {
                out.push(std::mem::take(&mut current));
                used = 0;
            }
        }
        if !current.is_empty() {
            out.push(current);
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_split_align_and_shrink_columns() {
        assert_eq!(split_table_row("| a | b |"), vec!["a", "b"]);
        assert!(is_table_separator("| --- | :---: | ---: |"));
        assert!(!is_table_separator("| a | b |"));
        let aligns = table_aligns(&["---".into(), ":---:".into(), "---:".into()], 3);
        assert_eq!(
            aligns,
            vec![TableAlign::Left, TableAlign::Center, TableAlign::Right]
        );
        assert_eq!(table_column_widths(&[10, 20], 20, 7), vec![7, 6]);
        assert_eq!(
            table_column_widths_with_min(&[10, 20], 20, 7, &[2, 2]),
            vec![7, 6]
        );
    }

    #[test]
    fn osc8_url_sanitization() {
        assert_eq!(
            sanitize_osc8_url(" https://openai.com/a?b=c ").as_deref(),
            Some("https://openai.com/a?b=c")
        );
        assert_eq!(
            sanitize_osc8_url("mailto:user@example.com").as_deref(),
            Some("mailto:user@example.com")
        );
        assert!(sanitize_osc8_url("http://localhost:8080").is_some());
        assert!(sanitize_osc8_url("javascript:alert(1)").is_none());
        assert!(sanitize_osc8_url("data:text/html,<h1>x</h1>").is_none());
        assert!(sanitize_osc8_url("file:///etc/passwd").is_none());
        assert!(sanitize_osc8_url("https://a.com/\x1b]8;;evil\x07").is_none());
        assert!(sanitize_osc8_url("https://a.com/␛]8;;evil␇").is_none());
        assert!(sanitize_osc8_url("https://a.com/\u{fffd}").is_none());
        assert!(sanitize_osc8_url("https://a.com/with space").is_none());
        assert!(sanitize_osc8_url("").is_none());
    }

    #[test]
    fn wraps_table_cells_without_truncation() {
        let lines = wrap_table_cell("a very long cell value that wraps", 12);
        assert_eq!(lines.join(" "), "a very long cell value that wraps");
        assert!(lines.iter().all(|line| display_width(line) <= 12));
        let cjk = wrap_table_cell("中文表格单元格需要自动换行", 8);
        assert_eq!(cjk.join(""), "中文表格单元格需要自动换行");
        assert!(cjk.iter().all(|line| display_width(line) <= 8));
        let long_word = wrap_table_cell("abcdefghijklmnop", 5);
        assert_eq!(long_word, vec!["abcde", "fghij", "klmno", "p"]);
        assert!(wrap_table_cell("", 5)[0].is_empty());
    }
}

/// A fenced code block extracted from markdown content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FencedCodeBlock {
    pub language: Option<String>,
    pub code: String,
}

/// Extract fenced code blocks (` ``` ` or `~~~`, at least 3 markers) in
/// chronological order. Text inside fences is preserved verbatim (no fence
/// lines), with an optional info-string language label.
pub fn fenced_code_blocks(markdown: &str) -> Vec<FencedCodeBlock> {
    let mut blocks = Vec::new();
    let lines: Vec<&str> = markdown.split('\n').collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();
        let marker = if trimmed.starts_with("```") {
            Some('`')
        } else if trimmed.starts_with("~~~") {
            Some('~')
        } else {
            None
        };
        let Some(marker_char) = marker else {
            i += 1;
            continue;
        };
        let fence_len = trimmed.chars().take_while(|c| *c == marker_char).count();
        if fence_len < 3 {
            i += 1;
            continue;
        }
        let info = trimmed[fence_len..].trim();
        let language = if info.is_empty() {
            None
        } else {
            Some(info.split_whitespace().next().unwrap_or(info).to_string())
        };
        let mut code_lines: Vec<&str> = Vec::new();
        i += 1;
        while i < lines.len() {
            let close_candidate = lines[i].trim_start();
            let closing = close_candidate
                .chars()
                .take_while(|c| *c == marker_char)
                .count();
            if closing >= fence_len && close_candidate[closing..].trim().is_empty() {
                i += 1;
                break;
            }
            code_lines.push(lines[i].trim_end_matches('\r'));
            i += 1;
        }
        blocks.push(FencedCodeBlock {
            language,
            code: code_lines.join("\n"),
        });
    }
    blocks
}

#[cfg(test)]
mod fenced_code_tests {
    use super::*;

    #[test]
    fn extracts_backtick_and_tilde_blocks_preserving_content() {
        let md = "intro\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\nmid\n~~~\nplain ~~~ inside\n~~~\ntext";
        let blocks = fenced_code_blocks(md);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].language.as_deref(), Some("rust"));
        assert_eq!(blocks[0].code, "fn main() {\n    println!(\"hi\");\n}");
        assert_eq!(blocks[1].language, None);
        assert_eq!(blocks[1].code, "plain ~~~ inside");
    }
}
