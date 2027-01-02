use crate::render::streaming_spinner;
use crate::theme::{
    ACTIVITY_SCANNER_WIDTH, BOLD, COMPACTION_STATUS_STYLE, CONTENT_COLUMN, CYAN, GRAY, ITALIC,
    RESET, SEARCH_CURRENT_STYLE, SEARCH_MATCH_STYLE, SIDEBAR_SPINNER_TICK_FRAMES, STRIKE,
    UNDERLINE, YELLOW,
};
use crate::transcript::activity_scanner_cell;
use dipi_client::presentation::markdown::TableAlign;
use dipi_client::presentation::markdown::is_table_separator;
use dipi_client::presentation::markdown::sanitize_osc8_url;
use dipi_client::presentation::markdown::split_table_row;
use dipi_client::presentation::markdown::table_aligns;
use dipi_client::presentation::markdown::table_column_widths_with_min;
use dipi_client::presentation::markdown::wrap_table_cell;
use dipi_client::presentation::session_text::char_display_width;
use dipi_client::presentation::session_text::display_width;
use dipi_client::presentation::session_text::sanitize_control_chars;
use dipi_client::presentation::session_text::wrap_text;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkSpan {
    pub(crate) start_col: usize,
    pub(crate) end_col: usize,
    pub(crate) uri: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SearchMatch {
    pub(crate) line: usize,
    pub(crate) start_col: usize,
    pub(crate) end_col: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LineSource {
    pub(crate) entry: usize,
    pub(crate) block: u16,
    pub(crate) line_start: usize,
    pub(crate) line_end: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RenderedSource {
    pub(crate) entry: usize,
    pub(crate) block: u16,
}

#[derive(Clone, Debug)]
pub(crate) struct RenderedLine {
    pub(crate) segments: Vec<(String, String)>,
    /// OSC 8 hyperlink regions as 0-based display-column ranges within the line.
    pub(crate) links: Vec<LinkSpan>,
    /// Leading display columns in the main pane that are pure UI decoration
    /// (indent/bar/prefix) and must be stripped when copying text.
    pub(crate) copy_prefix_width: usize,
    /// True when this row is a soft-wrapped continuation of the previous source
    /// line and should be joined back without a newline when copied.
    pub(crate) copy_join_previous: bool,
    /// True when this row is pure UI decoration (e.g. code fence lines) and
    /// should be skipped entirely by screen-text copy.
    pub(crate) copy_skip: bool,
    /// Original transcript source for `/copy selection raw`.
    pub(crate) source: Option<LineSource>,
    /// Trailing animated activity scanner rendered dynamically at display time.
    pub(crate) activity_indicator: bool,
    /// Leading animated spinner rendered dynamically at display time.
    pub(crate) dynamic_spinner: bool,
}

impl RenderedLine {
    pub(crate) fn plain(text: impl Into<String>, style: impl Into<String>) -> Self {
        let text = text.into();
        let style = style.into();
        if text.is_empty() {
            Self {
                segments: Vec::new(),
                links: Vec::new(),
                copy_prefix_width: 0,
                copy_join_previous: false,
                copy_skip: false,
                source: None,
                activity_indicator: false,
                dynamic_spinner: false,
            }
        } else {
            Self {
                segments: vec![(text, style)],
                links: Vec::new(),
                copy_prefix_width: 0,
                copy_join_previous: false,
                copy_skip: false,
                source: None,
                activity_indicator: false,
                dynamic_spinner: false,
            }
        }
    }
    pub(crate) fn activity(text: impl Into<String>, style: impl Into<String>) -> Self {
        let mut line = Self::plain(text, style);
        line.activity_indicator = true;
        line
    }
    pub(crate) fn with_dynamic_spinner(mut self) -> Self {
        self.dynamic_spinner = true;
        self
    }
    pub(crate) fn with_copy_prefix(mut self, width: usize) -> Self {
        self.copy_prefix_width = width;
        self
    }
    pub(crate) fn with_copy_join_previous(mut self) -> Self {
        self.copy_join_previous = true;
        self
    }
    pub(crate) fn with_copy_skip(mut self) -> Self {
        self.copy_skip = true;
        self
    }
    pub(crate) fn text_width(&self) -> usize {
        self.segments
            .iter()
            .map(|(text, _)| display_width(text))
            .sum()
    }
    pub(crate) fn prepend(&mut self, text: &str, style: &str) {
        if text.is_empty() {
            return;
        }
        let shift = display_width(text);
        for link in &mut self.links {
            link.start_col = link.start_col.saturating_add(shift);
            link.end_col = link.end_col.saturating_add(shift);
        }
        if let Some(first) = self.segments.first_mut()
            && first.1 == style
        {
            first.0.insert_str(0, text);
            return;
        }
        self.segments
            .insert(0, (text.to_string(), style.to_string()));
    }
    pub(crate) fn plain_text(&self) -> String {
        self.segments.iter().map(|(t, _)| t.as_str()).collect()
    }

    pub(crate) fn with_search_highlights(&self, ranges: &[(usize, usize, bool)]) -> Self {
        if ranges.is_empty() {
            return Self {
                segments: self.segments.clone(),
                links: self.links.clone(),
                copy_prefix_width: self.copy_prefix_width,
                copy_join_previous: self.copy_join_previous,
                copy_skip: self.copy_skip,
                source: self.source,
                activity_indicator: self.activity_indicator,
                dynamic_spinner: self.dynamic_spinner,
            };
        }
        let mut segments: Vec<(String, String)> = Vec::new();
        let mut col = 0usize;
        for (raw_text, style) in &self.segments {
            let text = sanitize_rendered_segment(raw_text);
            for c in text.chars() {
                let w = char_display_width(c);
                let current = ranges
                    .iter()
                    .find(|(start, end, _)| col >= *start && col < *end);
                let next_style = match current {
                    Some((_, _, true)) => SEARCH_CURRENT_STYLE.to_string(),
                    Some((_, _, false)) => SEARCH_MATCH_STYLE.to_string(),
                    None => style.clone(),
                };
                if let Some(last) = segments.last_mut()
                    && last.1 == next_style
                {
                    last.0.push(c);
                } else {
                    segments.push((c.to_string(), next_style));
                }
                col += w;
            }
        }
        Self {
            segments,
            links: self.links.clone(),
            copy_prefix_width: self.copy_prefix_width,
            copy_join_previous: self.copy_join_previous,
            copy_skip: self.copy_skip,
            source: self.source,
            activity_indicator: self.activity_indicator,
            dynamic_spinner: self.dynamic_spinner,
        }
    }

    pub(crate) fn is_blank(&self) -> bool {
        self.segments.iter().all(|(t, _)| t.trim().is_empty())
    }
    pub(crate) fn to_ansi_with_frame(
        &self,
        width: usize,
        animation_frame: usize,
        osc8: bool,
    ) -> String {
        let mut out = String::new();
        let mut used = 0usize;
        let mut clipped = false;
        if self.dynamic_spinner && width > 0 {
            out.push_str(COMPACTION_STATUS_STYLE);
            out.push_str(streaming_spinner(
                animation_frame / SIDEBAR_SPINNER_TICK_FRAMES,
            ));
            used = 1;
            let prefix_width = CONTENT_COLUMN.min(width);
            while used < prefix_width {
                out.push(' ');
                used += 1;
            }
            out.push_str(RESET);
        }
        if self.links.is_empty() || !osc8 {
            'segments: for (raw_text, style) in &self.segments {
                let text = sanitize_rendered_segment(raw_text);
                let mut chunk = String::new();
                for c in text.chars() {
                    let w = char_display_width(c);
                    if used + w > width {
                        if !chunk.is_empty() {
                            out.push_str(style);
                            out.push_str(&chunk);
                            out.push_str(RESET);
                        }
                        clipped = true;
                        break 'segments;
                    }
                    chunk.push(c);
                    used += w;
                }
                if !chunk.is_empty() {
                    out.push_str(style);
                    out.push_str(&chunk);
                    out.push_str(RESET);
                }
            }
        } else {
            'segments: for (raw_text, style) in &self.segments {
                let text = sanitize_rendered_segment(raw_text);
                let mut chunk = String::new();
                let mut chunk_link: Option<&str> = None;
                for c in text.chars() {
                    let w = char_display_width(c);
                    if used + w > width {
                        push_ansi_chunk(&mut out, &chunk, style, chunk_link);
                        clipped = true;
                        break 'segments;
                    }
                    let link = self
                        .links
                        .iter()
                        .find(|span| used >= span.start_col && used < span.end_col)
                        .map(|span| span.uri.as_str());
                    if !chunk.is_empty() && link != chunk_link {
                        push_ansi_chunk(&mut out, &chunk, style, chunk_link);
                        chunk.clear();
                    }
                    chunk_link = link;
                    chunk.push(c);
                    used += w;
                }
                push_ansi_chunk(&mut out, &chunk, style, chunk_link);
            }
        }
        if self.activity_indicator && !clipped && used < width {
            out.push_str(YELLOW);
            out.push(' ');
            out.push_str(RESET);
            used += 1;
            for char_index in 0..ACTIVITY_SCANNER_WIDTH {
                if used >= width {
                    break;
                }
                let (glyph, style) = activity_scanner_cell(animation_frame, char_index);
                out.push_str(style);
                out.push(glyph);
                out.push_str(RESET);
                used += 1;
            }
        }
        out
    }
}

pub(crate) fn compute_search_matches(
    lines: &[RenderedLine],
    query: &str,
    case_sensitive: bool,
) -> Vec<SearchMatch> {
    if query.is_empty() {
        return Vec::new();
    }
    let query_chars: Vec<char> = if case_sensitive {
        query.chars().collect()
    } else {
        query.chars().flat_map(|c| c.to_lowercase()).collect()
    };
    if query_chars.is_empty() {
        return Vec::new();
    }
    let mut matches = Vec::new();
    for (line_idx, line) in lines.iter().enumerate() {
        let text = line.plain_text();
        let orig: Vec<char> = text.chars().collect();
        if orig.is_empty() {
            continue;
        }
        let mut lowered: Vec<char> = Vec::new();
        let mut lowered_to_orig: Vec<usize> = Vec::new();
        for (orig_idx, c) in orig.iter().enumerate() {
            if case_sensitive {
                lowered.push(*c);
                lowered_to_orig.push(orig_idx);
            } else {
                for lc in c.to_lowercase() {
                    lowered.push(lc);
                    lowered_to_orig.push(orig_idx);
                }
            }
        }
        let mut start = 0usize;
        while start + query_chars.len() <= lowered.len() {
            if lowered[start..start + query_chars.len()] == query_chars[..] {
                let orig_start = lowered_to_orig[start];
                let orig_end = lowered_to_orig[start + query_chars.len() - 1] + 1;
                let start_col: usize = orig[..orig_start]
                    .iter()
                    .map(|c| char_display_width(*c))
                    .sum();
                let end_col: usize = orig[..orig_end]
                    .iter()
                    .map(|c| char_display_width(*c))
                    .sum();
                if end_col > start_col {
                    matches.push(SearchMatch {
                        line: line_idx,
                        start_col,
                        end_col,
                    });
                }
                start += query_chars.len().max(1);
            } else {
                start += 1;
            }
        }
    }
    matches
}

pub(crate) fn sanitize_rendered_segment(text: &str) -> std::borrow::Cow<'_, str> {
    if text.chars().any(char::is_control) {
        let safe = sanitize_control_chars(text).replace('\n', "␊");
        std::borrow::Cow::Owned(safe)
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

pub(crate) fn push_ansi_chunk(out: &mut String, chunk: &str, style: &str, link: Option<&str>) {
    if chunk.is_empty() {
        return;
    }
    if let Some(uri) = link {
        out.push_str("\x1b]8;;");
        out.push_str(uri);
        out.push_str("\x1b\\");
    }
    out.push_str(style);
    out.push_str(chunk);
    out.push_str(RESET);
    if link.is_some() {
        out.push_str("\x1b]8;;\x1b\\");
    }
}

pub(crate) fn push_rendered_span(target: &mut Vec<(String, String)>, text: &str, style: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = target.last_mut()
        && last.1 == style
    {
        last.0.push_str(text);
    } else {
        target.push((text.to_string(), style.to_string()));
    }
}

pub(crate) fn starts_with_chars(chars: &[char], idx: usize, marker: &str) -> bool {
    let marker_chars: Vec<char> = marker.chars().collect();
    idx + marker_chars.len() <= chars.len()
        && chars[idx..idx + marker_chars.len()] == marker_chars[..]
}

pub(crate) fn find_marker(chars: &[char], from: usize, marker: &str) -> Option<usize> {
    let marker_chars: Vec<char> = marker.chars().collect();
    if marker_chars.is_empty() || chars.len() < marker_chars.len() || from > chars.len() {
        return None;
    }
    (from..=chars.len() - marker_chars.len())
        .find(|&i| chars[i..i + marker_chars.len()] == marker_chars[..])
}

#[derive(Clone, Debug)]
pub(crate) struct MarkdownSpan {
    pub(crate) text: String,
    pub(crate) style: String,
    pub(crate) link: Option<String>,
}

pub(crate) fn push_markdown_span(
    target: &mut Vec<MarkdownSpan>,
    text: &str,
    style: &str,
    link: Option<&str>,
) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = target.last_mut()
        && last.style == style
        && last.link.as_deref() == link
    {
        last.text.push_str(text);
    } else {
        target.push(MarkdownSpan {
            text: text.to_string(),
            style: style.to_string(),
            link: link.map(str::to_string),
        });
    }
}

pub(crate) fn flush_raw_markdown_span(
    target: &mut Vec<MarkdownSpan>,
    buf: &mut String,
    style: &str,
    link: Option<&str>,
) {
    if !buf.is_empty() {
        push_markdown_span(target, buf, style, link);
        buf.clear();
    }
}

pub(crate) fn strip_inline_controls(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

pub(crate) fn parse_inline_markdown(text: &str, base_style: &str) -> Vec<MarkdownSpan> {
    parse_inline_markdown_inner(text, base_style, None)
}

pub(crate) fn parse_inline_markdown_inner(
    text: &str,
    base_style: &str,
    link: Option<&str>,
) -> Vec<MarkdownSpan> {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<MarkdownSpan> = Vec::new();
    let mut buf = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '`'
            && let Some(end) = find_marker(&chars, i + 1, "`")
        {
            flush_raw_markdown_span(&mut out, &mut buf, base_style, link);
            let inner: String = chars[i + 1..end].iter().collect();
            let inner = strip_inline_controls(&inner);
            push_markdown_span(&mut out, &inner, &format!("{base_style}{CYAN}"), link);
            i = end + 1;
            continue;
        }
        if chars[i] == '['
            && let Some(label_end) = find_marker(&chars, i + 1, "](")
            && let Some(url_end) = find_marker(&chars, label_end + 2, ")")
        {
            flush_raw_markdown_span(&mut out, &mut buf, base_style, link);
            let raw_label: String = chars[i + 1..label_end].iter().collect();
            let raw_url: String = chars[label_end + 2..url_end].iter().collect();
            let safe_url = sanitize_osc8_url(&raw_url);
            let label = strip_inline_controls(&raw_label);
            let mut inner = parse_inline_markdown_inner(
                &label,
                &format!("{base_style}{UNDERLINE}{CYAN}"),
                safe_url.as_deref(),
            );
            out.append(&mut inner);
            if !raw_url.is_empty() && raw_url != raw_label {
                let display_url = strip_inline_controls(&raw_url);
                push_markdown_span(
                    &mut out,
                    &format!(" ({display_url})"),
                    base_style,
                    safe_url.as_deref(),
                );
            }
            i = url_end + 1;
            continue;
        }
        if starts_with_chars(&chars, i, "***")
            && let Some(end) = find_marker(&chars, i + 3, "***")
        {
            flush_raw_markdown_span(&mut out, &mut buf, base_style, link);
            let inner: String = chars[i + 3..end].iter().collect();
            let mut spans =
                parse_inline_markdown_inner(&inner, &format!("{base_style}{BOLD}{ITALIC}"), link);
            out.append(&mut spans);
            i = end + 3;
            continue;
        }
        if (starts_with_chars(&chars, i, "**") || starts_with_chars(&chars, i, "__"))
            && let Some(end) = find_marker(&chars, i + 2, if chars[i] == '*' { "**" } else { "__" })
        {
            flush_raw_markdown_span(&mut out, &mut buf, base_style, link);
            let inner: String = chars[i + 2..end].iter().collect();
            let mut spans =
                parse_inline_markdown_inner(&inner, &format!("{base_style}{BOLD}"), link);
            out.append(&mut spans);
            i = end + 2;
            continue;
        }
        if starts_with_chars(&chars, i, "~~")
            && let Some(end) = find_marker(&chars, i + 2, "~~")
        {
            flush_raw_markdown_span(&mut out, &mut buf, base_style, link);
            let inner: String = chars[i + 2..end].iter().collect();
            let mut spans =
                parse_inline_markdown_inner(&inner, &format!("{base_style}{STRIKE}"), link);
            out.append(&mut spans);
            i = end + 2;
            continue;
        }
        if chars[i] == '*'
            && let Some(end) = find_marker(&chars, i + 1, "*")
            && end > i + 1
        {
            flush_raw_markdown_span(&mut out, &mut buf, base_style, link);
            let inner: String = chars[i + 1..end].iter().collect();
            let mut spans =
                parse_inline_markdown_inner(&inner, &format!("{base_style}{ITALIC}"), link);
            out.append(&mut spans);
            i = end + 1;
            continue;
        }
        if chars[i] == '_'
            && (i == 0 || chars[i - 1].is_whitespace())
            && let Some(end) = find_marker(&chars, i + 1, "_")
            && end > i + 1
            && (end + 1 == chars.len() || !chars[end + 1].is_alphanumeric())
        {
            flush_raw_markdown_span(&mut out, &mut buf, base_style, link);
            let inner: String = chars[i + 1..end].iter().collect();
            let mut spans =
                parse_inline_markdown_inner(&inner, &format!("{base_style}{ITALIC}"), link);
            out.append(&mut spans);
            i = end + 1;
            continue;
        }
        if !chars[i].is_control() {
            buf.push(chars[i]);
        }
        i += 1;
    }
    flush_raw_markdown_span(&mut out, &mut buf, base_style, link);
    out
}

pub(crate) fn push_link_span(links: &mut Vec<LinkSpan>, start: usize, end: usize, uri: &str) {
    if start >= end {
        return;
    }
    if let Some(last) = links.last_mut()
        && last.uri == uri
        && last.end_col == start
    {
        last.end_col = end;
        return;
    }
    if links
        .last()
        .is_some_and(|last| last.uri == uri && last.start_col <= start && last.end_col >= end)
    {
        return;
    }
    links.push(LinkSpan {
        start_col: start,
        end_col: end,
        uri: uri.to_string(),
    });
}

pub(crate) fn wrap_spans(spans: &[MarkdownSpan], width: usize) -> Vec<RenderedLine> {
    let width = width.max(4);
    let mut lines: Vec<RenderedLine> = Vec::new();
    let mut current: Vec<(String, String)> = Vec::new();
    let mut links: Vec<LinkSpan> = Vec::new();
    let mut used = 0usize;
    for span in spans {
        let mut chunk = String::new();
        let mut chunk_start_col = used;
        for c in span.text.chars() {
            let w = char_display_width(c);
            if used > 0 && used + w > width {
                if !chunk.is_empty() {
                    push_rendered_span(&mut current, &chunk, &span.style);
                    if let Some(uri) = &span.link {
                        push_link_span(&mut links, chunk_start_col, used, uri);
                    }
                    chunk.clear();
                }
                lines.push(RenderedLine {
                    segments: std::mem::take(&mut current),
                    links: std::mem::take(&mut links),
                    copy_prefix_width: 0,
                    copy_join_previous: false,
                    copy_skip: false,
                    source: None,
                    activity_indicator: false,
                    dynamic_spinner: false,
                });
                used = 0;
                chunk_start_col = 0;
            }
            if chunk.is_empty() {
                chunk_start_col = used;
            }
            chunk.push(c);
            used += w;
        }
        if !chunk.is_empty() {
            push_rendered_span(&mut current, &chunk, &span.style);
            if let Some(uri) = &span.link {
                push_link_span(&mut links, chunk_start_col, used, uri);
            }
        }
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(RenderedLine {
            segments: current,
            links,
            copy_prefix_width: 0,
            copy_join_previous: false,
            copy_skip: false,
            source: None,
            activity_indicator: false,
            dynamic_spinner: false,
        });
    }
    lines
}

pub(crate) fn markdown_cell_plain(cell: &str) -> String {
    parse_inline_markdown(cell, "")
        .into_iter()
        .map(|span| span.text)
        .collect()
}

pub(crate) fn pad_table_cell(text: &str, width: usize, align: TableAlign) -> String {
    let pad = width.saturating_sub(display_width(text));
    match align {
        TableAlign::Left => format!("{text}{}", " ".repeat(pad)),
        TableAlign::Right => format!("{}{text}", " ".repeat(pad)),
        TableAlign::Center => {
            let left = pad / 2;
            let right = pad - left;
            format!("{}{}{}", " ".repeat(left), text, " ".repeat(right))
        }
    }
}

pub(crate) fn render_markdown_table(
    lines: &[&str],
    start: usize,
    width: usize,
    base_style: &str,
    out: &mut Vec<RenderedLine>,
) -> usize {
    let header = split_table_row(lines[start]);
    let separators = split_table_row(lines[start + 1]);
    let cols = header.len().max(separators.len()).max(1);
    let aligns: Vec<TableAlign> = table_aligns(&separators, cols);

    let mut raw_rows: Vec<Vec<String>> = vec![header];
    let mut idx = start + 2;
    while idx < lines.len() {
        let trimmed = lines[idx].trim();
        if trimmed.is_empty() || !trimmed.contains('|') || trimmed.starts_with("```") {
            break;
        }
        raw_rows.push(split_table_row(lines[idx]));
        idx += 1;
    }

    let rows: Vec<Vec<String>> = raw_rows
        .iter()
        .map(|row| {
            let mut cells: Vec<String> = row.iter().map(|c| markdown_cell_plain(c)).collect();
            cells.resize(cols, String::new());
            cells
        })
        .collect();

    let mut natural = vec![1usize; cols];
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            natural[i] = natural[i].max(display_width(cell));
        }
    }

    let max_width = width.saturating_sub(2).max(10);
    let overhead = 3 * cols + 1;
    let min_widths: Vec<usize> = (0..cols)
        .map(|i| {
            let has_wide = rows.iter().any(|row| {
                row.get(i)
                    .is_some_and(|cell| cell.chars().any(|ch| char_display_width(ch) > 1))
            });
            if has_wide { 2 } else { 1 }
        })
        .collect();
    let min_total: usize = min_widths.iter().sum();
    if max_width <= overhead + min_total {
        // Extremely narrow terminal: fall back to wrapped plain rows instead of clipping columns.
        for row in &rows {
            let line = format!("  {}", row.join(" | "));
            for wrapped in wrap_text(&line, width.max(8)) {
                out.push(RenderedLine::plain(wrapped, base_style));
            }
        }
        return idx;
    }

    let widths: Vec<usize> =
        table_column_widths_with_min(&natural, max_width, overhead, &min_widths);
    let wrapped_rows: Vec<Vec<Vec<String>>> = rows
        .iter()
        .map(|row| {
            row.iter()
                .enumerate()
                .map(|(i, cell)| wrap_table_cell(cell, widths[i]))
                .collect()
        })
        .collect();

    let border = |left: &str, mid: &str, right: &str| -> String {
        let segments: Vec<String> = widths.iter().map(|w| "─".repeat(w + 2)).collect();
        format!("  {left}{}{right}", segments.join(mid))
    };
    let format_row = |cells: &[Vec<String>], style_row: bool| -> Vec<RenderedLine> {
        let style = if style_row {
            format!("{base_style}{BOLD}")
        } else {
            base_style.to_string()
        };
        let height = cells.iter().map(Vec::len).max().unwrap_or(1).max(1);
        let mut row_lines = Vec::with_capacity(height);
        for line_idx in 0..height {
            let mut line = String::from("  │");
            for (i, cell_lines) in cells.iter().enumerate() {
                let text = cell_lines.get(line_idx).map(String::as_str).unwrap_or("");
                let fitted = pad_table_cell(text, widths[i], aligns[i]);
                line.push(' ');
                line.push_str(&fitted);
                line.push_str(" │");
            }
            row_lines.push(RenderedLine::plain(line, style.clone()));
        }
        row_lines
    };

    out.push(RenderedLine::plain(border("┌", "┬", "┐"), GRAY));
    out.extend(format_row(&wrapped_rows[0], true));
    out.push(RenderedLine::plain(border("├", "┼", "┤"), GRAY));
    for row in wrapped_rows.iter().skip(1) {
        out.extend(format_row(row, false));
    }
    out.push(RenderedLine::plain(border("└", "┴", "┘"), GRAY));
    idx
}

pub(crate) fn render_markdown_lines(
    text: &str,
    width: usize,
    base_style: &str,
) -> Vec<RenderedLine> {
    render_markdown_lines_with_source(text, width, base_style, None)
}

pub(crate) fn render_markdown_lines_with_source(
    text: &str,
    width: usize,
    base_style: &str,
    origin: Option<RenderedSource>,
) -> Vec<RenderedLine> {
    let sanitized = sanitize_control_chars(text);
    let mut out = Vec::new();
    let mut code_fence: Option<(char, usize)> = None;
    let lines: Vec<&str> = sanitized.split('\n').collect();
    let mut idx = 0usize;
    while idx < lines.len() {
        let out_start = out.len();
        let source_start = idx;
        let raw = lines[idx];
        let trimmed = raw.trim_end();
        let leading = trimmed.trim_start();
        let fence_char = if leading.starts_with("```") {
            Some('`')
        } else if leading.starts_with("~~~") {
            Some('~')
        } else {
            None
        };
        if let Some(fc) = fence_char {
            let marker_len = leading.chars().take_while(|c| *c == fc).count();
            if code_fence.is_none() {
                let info = leading[marker_len..].trim();
                let label: String = info
                    .split_whitespace()
                    .next()
                    .unwrap_or("code")
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(24)
                    .collect();
                let label = if label.is_empty() {
                    "code".into()
                } else {
                    label
                };
                code_fence = Some((fc, marker_len));
                out.push(RenderedLine::plain(format!("  ╰─ {label} ─"), GRAY).with_copy_skip());
                idx += 1;
            } else if code_fence.is_some_and(|(open_fc, open_len)| {
                open_fc == fc && marker_len >= open_len && leading[marker_len..].trim().is_empty()
            }) {
                code_fence = None;
                out.push(RenderedLine::plain("  ╰─ end code ─", GRAY).with_copy_skip());
                idx += 1;
            } else {
                // Mismatched fence or non-closing fence line inside a code
                // block is rendered as source.
                let inner_width = width.saturating_sub(4).max(4);
                for (wrapped_idx, wrapped) in wrap_text(raw, inner_width).into_iter().enumerate() {
                    let mut line = RenderedLine::plain(
                        format!("  │ {wrapped}"),
                        format!("{base_style}{CYAN}"),
                    )
                    .with_copy_prefix(4);
                    if wrapped_idx > 0 {
                        line = line.with_copy_join_previous();
                    }
                    out.push(line);
                }
                idx += 1;
            }
        } else if code_fence.is_some() {
            let inner_width = width.saturating_sub(4).max(4);
            for (wrapped_idx, wrapped) in wrap_text(raw, inner_width).into_iter().enumerate() {
                let mut line =
                    RenderedLine::plain(format!("  │ {wrapped}"), format!("{base_style}{CYAN}"))
                        .with_copy_prefix(4);
                if wrapped_idx > 0 {
                    line = line.with_copy_join_previous();
                }
                out.push(line);
            }
            idx += 1;
        } else if trimmed.contains('|')
            && idx + 1 < lines.len()
            && is_table_separator(lines[idx + 1])
            && split_table_row(trimmed).len() == split_table_row(lines[idx + 1]).len()
        {
            idx = render_markdown_table(&lines, idx, width, base_style, &mut out);
        } else {
            let leading_spaces = trimmed.chars().take_while(|c| *c == ' ').count();
            let rest = trimmed.trim_start();
            if rest.is_empty() {
                out.push(RenderedLine::plain("", ""));
                idx += 1;
            } else {
                let heading_hashes = rest.chars().take_while(|c| *c == '#').count();
                if (1..=6).contains(&heading_hashes)
                    && rest.chars().nth(heading_hashes) == Some(' ')
                {
                    let content = rest[heading_hashes + 1..]
                        .trim()
                        .trim_end_matches('#')
                        .trim_end()
                        .to_string();
                    let style = format!("{base_style}{BOLD}");
                    let mut spans = parse_inline_markdown(&content, &style);
                    let mut with_prefix = vec![MarkdownSpan {
                        text: "  ".into(),
                        style: base_style.into(),
                        link: None,
                    }];
                    with_prefix.append(&mut spans);
                    out.extend(wrap_spans(&with_prefix, width));
                    idx += 1;
                } else if rest == "---" || rest == "***" || rest == "___" {
                    out.push(RenderedLine::plain(
                        format!("  {}", "─".repeat(width.saturating_sub(4).clamp(3, 60))),
                        GRAY,
                    ));
                    idx += 1;
                } else {
                    let (prefix, content, style) = if let Some(body) = rest
                        .strip_prefix("- ")
                        .or_else(|| rest.strip_prefix("* "))
                        .or_else(|| rest.strip_prefix("+ "))
                    {
                        (
                            format!("  {}• ", " ".repeat(leading_spaces)),
                            body.to_string(),
                            base_style.to_string(),
                        )
                    } else if let Some(body) = rest.strip_prefix("> ") {
                        (
                            format!("  {}│ ", " ".repeat(leading_spaces)),
                            body.to_string(),
                            format!("{base_style}{ITALIC}"),
                        )
                    } else {
                        (
                            format!("  {}", " ".repeat(leading_spaces)),
                            rest.to_string(),
                            base_style.to_string(),
                        )
                    };
                    let mut spans = parse_inline_markdown(&content, &style);
                    let mut with_prefix = vec![MarkdownSpan {
                        text: prefix,
                        style: base_style.to_string(),
                        link: None,
                    }];
                    with_prefix.append(&mut spans);
                    out.extend(wrap_spans(&with_prefix, width));
                    idx += 1;
                }
            }
        }
        if let Some(origin) = origin {
            let range_end = idx.saturating_sub(1).max(source_start);
            for line in &mut out[out_start..] {
                if line.source.is_none() {
                    line.source = Some(LineSource {
                        entry: origin.entry,
                        block: origin.block,
                        line_start: source_start,
                        line_end: range_end,
                    });
                }
            }
        }
    }
    out
}
