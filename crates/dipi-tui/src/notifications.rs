use crate::selection::strip_ansi_sequences;
use crate::theme::{
    ERROR_NOTIFICATION_TTL, INFO_NOTIFICATION_TTL, NOTIFICATION_BG, NOTIFICATION_ERROR_STYLE,
    NOTIFICATION_GAP_ROWS, NOTIFICATION_INFO_STYLE, NOTIFICATION_MARGIN_RIGHT,
    NOTIFICATION_MARGIN_TOP, NOTIFICATION_MAX_PILL_WIDTH, NOTIFICATION_SUCCESS_STYLE,
    NOTIFICATION_WARNING_STYLE, RESET, SUCCESS_NOTIFICATION_TTL,
};
use dipi_client::presentation::session_text::char_display_width;
use dipi_client::presentation::session_text::display_width;
use dipi_client::presentation::session_text::wrap_text;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotificationKey {
    Copied,
    Status,
    Action,
    Retry,
    Connection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotificationLevel {
    Success,
    Info,
    Warning,
    Error,
}

impl NotificationLevel {
    pub(crate) fn style(self) -> &'static str {
        match self {
            NotificationLevel::Success => NOTIFICATION_SUCCESS_STYLE,
            NotificationLevel::Info => NOTIFICATION_INFO_STYLE,
            NotificationLevel::Warning => NOTIFICATION_WARNING_STYLE,
            NotificationLevel::Error => NOTIFICATION_ERROR_STYLE,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Notification {
    pub(crate) key: NotificationKey,
    pub(crate) text: String,
    pub(crate) level: NotificationLevel,
    pub(crate) expires_at: Option<std::time::Instant>,
}

pub(crate) fn notification_level_for_info(level: &str) -> (NotificationLevel, std::time::Duration) {
    match level {
        "success" => (NotificationLevel::Success, SUCCESS_NOTIFICATION_TTL),
        "error" => (NotificationLevel::Error, ERROR_NOTIFICATION_TTL),
        "warning" => (NotificationLevel::Warning, INFO_NOTIFICATION_TTL),
        _ => (NotificationLevel::Info, INFO_NOTIFICATION_TTL),
    }
}

pub(crate) fn classify_status_notification(text: &str) -> (NotificationLevel, std::time::Duration) {
    let lower = text.to_lowercase();
    let is_error = ["failed", "error", "invalid", "cannot", "unable"]
        .iter()
        .any(|needle| lower.contains(needle));
    if is_error {
        (NotificationLevel::Error, ERROR_NOTIFICATION_TTL)
    } else if text.starts_with("Pending:")
        || text.starts_with("Confirm")
        || text.starts_with("Waiting for your answer")
        || text.starts_with("Deleting session")
    {
        (NotificationLevel::Warning, INFO_NOTIFICATION_TTL)
    } else {
        (NotificationLevel::Info, INFO_NOTIFICATION_TTL)
    }
}

pub(crate) fn upsert_notification_item(list: &mut Vec<Notification>, item: Notification) {
    if let Some(pos) = list.iter().position(|existing| existing.key == item.key) {
        list.remove(pos);
    }
    list.insert(0, item);
}

pub(crate) fn prune_notification_items(
    list: &mut Vec<Notification>,
    now: std::time::Instant,
) -> Vec<NotificationKey> {
    let mut removed = Vec::new();
    list.retain(|notification| {
        if notification
            .expires_at
            .is_some_and(|deadline| now >= deadline)
        {
            removed.push(notification.key);
            false
        } else {
            true
        }
    });
    removed
}

pub(crate) fn with_notification_bg(raw: &str) -> String {
    let rebg = format!("{RESET}{NOTIFICATION_BG}");
    format!("{NOTIFICATION_BG}{}{RESET}", raw.replace(RESET, &rebg))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotificationOverlayRow {
    pub(crate) row_offset: usize,
    pub(crate) segment: String,
}

pub(crate) fn build_notification_overlay_rows(
    notifications: &[Notification],
    cols: usize,
    max_rows: usize,
) -> (usize, Vec<NotificationOverlayRow>) {
    if notifications.is_empty() || max_rows == 0 {
        return (0, Vec::new());
    }
    let max_pill_width = NOTIFICATION_MAX_PILL_WIDTH
        .min(cols.saturating_sub(NOTIFICATION_MARGIN_RIGHT + 1))
        .max(8);
    let max_text_width = max_pill_width.saturating_sub(4).max(4);
    let wrapped: Vec<Vec<String>> = notifications
        .iter()
        .map(|notification| wrap_text(&notification.text, max_text_width))
        .collect();
    let pill_widths: Vec<usize> = wrapped
        .iter()
        .map(|lines| {
            let text_width = lines
                .iter()
                .map(|line| display_width(line))
                .max()
                .unwrap_or(0);
            (text_width + 4).min(max_pill_width)
        })
        .collect();
    let rect_width = pill_widths.iter().copied().max().unwrap_or(0);
    let mut rows = Vec::new();
    'outer: for (idx, notification) in notifications.iter().enumerate() {
        let lines = &wrapped[idx];
        let text_max_width = lines
            .iter()
            .map(|line| display_width(line))
            .max()
            .unwrap_or(0);
        let pill_width = pill_widths[idx];
        let style = notification.level.style();
        for line in lines {
            if rows.len() >= max_rows {
                break 'outer;
            }
            let line_width = display_width(line);
            let mut text_padded = line.clone();
            if line_width < text_max_width {
                text_padded.push_str(&" ".repeat(text_max_width - line_width));
            }
            let raw = format!("{style}▌{RESET} {style}{text_padded}{RESET} {style}▐{RESET}");
            let pill = with_notification_bg(&raw);
            let leading = rect_width.saturating_sub(pill_width);
            rows.push(NotificationOverlayRow {
                row_offset: rows.len(),
                segment: format!("{}{pill}", " ".repeat(leading)),
            });
        }
        if idx + 1 < notifications.len() {
            for _ in 0..NOTIFICATION_GAP_ROWS {
                if rows.len() >= max_rows {
                    break 'outer;
                }
                rows.push(NotificationOverlayRow {
                    row_offset: rows.len(),
                    segment: " ".repeat(rect_width),
                });
            }
        }
    }
    (rect_width, rows)
}

pub(crate) fn ansi_prefix_to_width(line: &str, max_width: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            out.push(c);
            match chars.peek().copied() {
                Some('[') => {
                    out.push(chars.next().unwrap());
                    for n in chars.by_ref() {
                        out.push(n);
                        if ('@'..='~').contains(&n) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    out.push(chars.next().unwrap());
                    let mut esc = false;
                    for n in chars.by_ref() {
                        out.push(n);
                        if n == '\x07' || (esc && n == '\\') {
                            break;
                        }
                        esc = n == '\x1b';
                    }
                }
                Some(_) => out.push(chars.next().unwrap()),
                None => {}
            }
            continue;
        }
        let width = char_display_width(c);
        if used + width > max_width {
            break;
        }
        out.push(c);
        used += width;
        if used == max_width {
            break;
        }
    }
    out
}

pub(crate) fn draw_notification_overlay(
    frame: &mut [String],
    notifications: &[Notification],
    cols: usize,
    rows: usize,
) {
    let max_rows = rows.saturating_sub(NOTIFICATION_MARGIN_TOP + 1);
    let (rect_width, overlay_rows) = build_notification_overlay_rows(notifications, cols, max_rows);
    if rect_width == 0 || cols < NOTIFICATION_MARGIN_RIGHT + rect_width {
        return;
    }
    let start_col = cols - NOTIFICATION_MARGIN_RIGHT - rect_width;
    for overlay_row in overlay_rows {
        let row_idx = NOTIFICATION_MARGIN_TOP + overlay_row.row_offset;
        if row_idx >= frame.len() || row_idx >= rows.saturating_sub(1) {
            continue;
        }
        let prefix = ansi_prefix_to_width(&frame[row_idx], start_col);
        let mut line = prefix;
        let prefix_width = display_width(&strip_ansi_sequences(&line));
        if prefix_width < start_col {
            line.push_str(&" ".repeat(start_col - prefix_width));
        }
        line.push_str(RESET);
        line.push_str(&overlay_row.segment);
        frame[row_idx] = line;
    }
}
