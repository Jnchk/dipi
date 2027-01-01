use dipi_client::presentation::session_text::display_width;

pub(crate) const RESET: &str = "\x1b[0m";

pub(crate) const BOLD: &str = "\x1b[1m";

pub(crate) const DIM: &str = "\x1b[2m";

pub(crate) const CYAN: &str = "\x1b[36m";

pub(crate) const GREEN: &str = "\x1b[32m";

pub(crate) const YELLOW: &str = "\x1b[33m";

pub(crate) const RED: &str = "\x1b[31m";

pub(crate) const LIGHT_RED: &str = "\x1b[38;5;203m"; // readable light red for failed commands/tools

pub(crate) const LIGHT_ORANGE: &str = "\x1b[38;5;215m"; // readable light orange for cancelled commands/thinking

pub(crate) const MAGENTA: &str = "\x1b[38;5;183m"; // readable light lavender for thinking blocks

pub(crate) const ITALIC: &str = "\x1b[3m";

pub(crate) const UNDERLINE: &str = "\x1b[4m";

pub(crate) const STRIKE: &str = "\x1b[9m";

pub(crate) const GRAY: &str = "\x1b[90m";

pub(crate) const SUMMARY_STYLE: &str = "\x1b[38;5;109m";

pub(crate) const COMPACTION_STATUS_STYLE: &str = "\x1b[38;5;220m";

pub(crate) const COMPACTION_SUMMARY_STYLE: &str = "\x1b[38;5;252m";

pub(crate) const EDITOR_FILE_REF_STYLE: &str = "\x1b[38;5;215m";

// Activity status scanner (opencode-style Knight Rider blocks): 8 cells, no spaces.
pub(crate) const ACTIVITY_SCANNER_WIDTH: usize = 8;

pub(crate) const ACTIVITY_TRAIL_STEPS: usize = 6;

pub(crate) const ACTIVITY_HOLD_END: usize = 9;

pub(crate) const ACTIVITY_HOLD_START: usize = 30;

pub(crate) const ACTIVITY_FRAME_MS: u64 = 40;

pub(crate) const ACTIVITY_TRAIL_STYLES: [&str; ACTIVITY_TRAIL_STEPS] = [
    "\x1b[38;5;226m", // bright yellow lead
    "\x1b[38;5;220m", // gold bloom
    "\x1b[38;5;214m", // amber
    "\x1b[38;5;172m", // ochre
    "\x1b[38;5;136m", // brown trail
    "\x1b[38;5;94m",  // dim brown trail
];

pub(crate) const ACTIVITY_INACTIVE_STYLES: [&str; ACTIVITY_TRAIL_STEPS] = [
    "\x1b[38;5;235m",
    "\x1b[38;5;236m",
    "\x1b[38;5;237m",
    "\x1b[38;5;238m",
    "\x1b[38;5;239m",
    "\x1b[38;5;240m",
];

pub(crate) const FOOTER_HINTS: &str = "Enter send · Ctrl+J newline · Ctrl+B sidebar · Ctrl+U unread/streaming · Ctrl+F find · Ctrl+T select · Ctrl+N new session · PgUp/PgDn scroll · Ctrl+O details · Esc abort · Ctrl+C cancel/quit · /help";

pub(crate) const REVERSE: &str = "\x1b[7m";

pub(crate) const SIDEBAR_HOVER_STYLE: &str = "\x1b[48;5;238m";

pub(crate) const SIDEBAR_CURRENT_HOVER_STYLE: &str = "\x1b[7;48;5;238m";

pub(crate) const SIDEBAR_UNREAD_HOVER_STYLE: &str = "\x1b[1;48;5;238m";

pub(crate) const SELECT_STYLE: &str = "\x1b[1;97;44m"; // bright white on blue

pub(crate) const ATTACHMENT_PREVIEW_STYLE: &str = "\x1b[48;5;236;38;5;215m";

pub(crate) const SEARCH_MATCH_STYLE: &str = "\x1b[30;46m";

pub(crate) const SEARCH_CURRENT_STYLE: &str = "\x1b[1;30;43m";

pub(crate) const COPIED_NOTICE: &str = "Copied selected content";

pub(crate) const NOTIFICATION_BG: &str = "\x1b[48;5;236m";

pub(crate) const NOTIFICATION_SUCCESS_STYLE: &str = "\x1b[38;5;114m";

pub(crate) const NOTIFICATION_INFO_STYLE: &str = "\x1b[38;5;183m";

pub(crate) const NOTIFICATION_WARNING_STYLE: &str = "\x1b[38;5;220m";

pub(crate) const NOTIFICATION_ERROR_STYLE: &str = "\x1b[38;5;203m";

pub(crate) const NOTIFICATION_MARGIN_TOP: usize = 1;

pub(crate) const NOTIFICATION_MARGIN_RIGHT: usize = 2;

pub(crate) const NOTIFICATION_GAP_ROWS: usize = 1;

pub(crate) const NOTIFICATION_MAX_PILL_WIDTH: usize = 44;

pub(crate) const COPIED_NOTIFICATION_TTL: std::time::Duration = std::time::Duration::from_secs(3);

pub(crate) const SUCCESS_NOTIFICATION_TTL: std::time::Duration = std::time::Duration::from_secs(3);

pub(crate) const INFO_NOTIFICATION_TTL: std::time::Duration = std::time::Duration::from_secs(4);

pub(crate) const ERROR_NOTIFICATION_TTL: std::time::Duration = std::time::Duration::from_secs(6);

pub(crate) const AUTOCOMPLETE_MAX_ROWS: usize = 12;

pub(crate) const SIDEBAR_SESSION_ITEM_HEIGHT: usize = 2;

pub(crate) const STREAMING_SPINNER_FRAMES: [&str; 10] =
    ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub(crate) const SIDEBAR_SPINNER_TICK_FRAMES: usize = 4; // 4 * 40ms = 160ms per glyph

pub(crate) const SIDEBAR_SESSIONS_TOP: usize = 3;

pub(crate) const MAIN_CONTENT_MIN_WIDTH: usize = 64;

pub(crate) const RIGHT_SPACE_DEFAULT_WIDTH: usize = 32;

pub(crate) const SIDEBAR_MIN_WIDTH: usize = 8;

pub(crate) const SIDEBAR_MAX_WIDTH: usize = 60;

pub(crate) const SIDEBAR_RIGHT_PADDING: usize = 2;

pub(crate) const SIDEBAR_FLAG_GAP: usize = 1;

pub(crate) const DIVIDER_HIT_HALF_WIDTH: usize = 2;

pub(crate) const EDITOR_PREFIX_WIDTH: usize = 2;

pub(crate) const AUTO_EDITOR_MAX_ROWS: usize = 8;

pub(crate) const SCROLLBAR_WIDTH: usize = 1;

pub(crate) const SCROLLBAR_TRACK_STYLE: &str = "\x1b[38;5;238m";

pub(crate) const SCROLLBAR_THUMB_STYLE: &str = "\x1b[38;5;250m";

pub(crate) const INPUT_FOOTER_BOTTOM_GAP: usize = 1;

pub(crate) const INPUT_FOOTER_PAD_X: usize = 1;

pub(crate) const INPUT_FOOTER_BG: &str = "\x1b[48;5;236m";

pub(crate) const INPUT_FOOTER_CWD_STYLE: &str = "\x1b[38;5;81m";

pub(crate) const INPUT_FOOTER_STATUS_STYLE: &str = "\x1b[38;5;220m";

pub(crate) const INPUT_FOOTER_IDLE_STYLE: &str = "\x1b[38;5;109m";

pub(crate) const INPUT_FOOTER_MODEL_STYLE: &str = "\x1b[38;5;183m";

pub(crate) const INPUT_FOOTER_THINKING_STYLE: &str = "\x1b[38;5;215m";

pub(crate) const INPUT_FOOTER_CONTEXT_STYLE: &str = "\x1b[38;5;114m";

pub(crate) const INPUT_FOOTER_CONTEXT_WARN_STYLE: &str = "\x1b[38;5;220m";

pub(crate) const INPUT_FOOTER_CONTEXT_HIGH_STYLE: &str = "\x1b[38;5;203m";

pub(crate) const INPUT_FOOTER_SEP_STYLE: &str = "\x1b[38;5;60m";

pub(crate) const MAX_PENDING_PROMPTS: usize = 5;

pub(crate) const PENDING_PROMPT_PREFIX_WIDTH: usize = 6; // "steer " / "queue "

pub(crate) const PENDING_PROMPT_CANCEL: &str = "[✕]";

pub(crate) const PENDING_PROMPT_BUTTON_RESERVE: usize = 4; // " [✕]"

pub(crate) const BOLD_CYAN: &str = "\x1b[1;36m";

// Light orange background with dark text for user prompt blocks.
pub(crate) const PROMPT_STYLE: &str = "\x1b[1;38;5;235;48;5;215m";

pub(crate) const CONTENT_COLUMN: usize = 4;

// Outer phase fold: arrow at 2, category icon at 4, text at 6.
// Child fold blocks (thinking / command / MCP) indent one step deeper: fold
// arrow at 4, icon at 6, name/label at 8. Detail call/result headers share icon
// column 6 + name column 8; output/thinking bodies are plain column 10 text
// with no vertical bar decoration.
pub(crate) const NESTED_MARKER_INDENT: &str = "    ";

pub(crate) const NESTED_CONTENT_INDENT: &str = "      ";

pub(crate) const NESTED_CALL_CONTINUATION: &str = "        ";

// Thinking body marker: a same-color dot appears only on the first rendered line,
// aligned with the child fold icon (◌/⌘/↳); text starts one space after it,
// aligning with the Thinking/bash label. Continuation rows keep the text column.
pub(crate) const NESTED_THINKING_PREFIX: &str = "      · ";

pub(crate) const NESTED_THINKING_CONTINUATION: &str = "        ";

pub(crate) const NESTED_OUTPUT_PREFIX: &str = "          ";

pub(crate) const NESTED_OUTPUT_MORE_PREFIX: &str = "          ";

pub(crate) const NESTED_OUTPUT_CONTINUATION: &str = "          ";

pub(crate) const OUTPUT_PREFIX: &str = "          ";

pub(crate) const OUTPUT_MORE_PREFIX: &str = "          ";

pub(crate) const OUTPUT_CONTINUATION: &str = "          ";

pub(crate) fn bottom_button_position(
    sidebar_w: usize,
    main_w: usize,
    transcript_h: usize,
) -> Option<(usize, usize, usize)> {
    if transcript_h < 2 || main_w < 5 {
        return None;
    }
    let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
    // One blank row below (the last transcript row) and the scrollbar gutter +
    // right border + one blank transcript column to the right.
    let end = main_x + main_w - 2;
    let start = end.checked_sub(2)?;
    if start <= main_x {
        return None;
    }
    Some((transcript_h, start, end))
}

pub(crate) fn content_marker(icon: &str) -> String {
    format!(
        "{icon}{}",
        " ".repeat(CONTENT_COLUMN.saturating_sub(display_width(icon)))
    )
}

/// Single-cell markers such as outer fold arrows and thinking circles sit at
/// column 2 with one separating space, keeping following text at column 4 while
/// moving them away from the left divider edge.
pub(crate) fn indented_marker(icon: &str) -> String {
    const MARKER_COLUMN: usize = 2;
    let width = display_width(icon);
    if MARKER_COLUMN + width < CONTENT_COLUMN {
        format!(
            "{}{}{}",
            " ".repeat(MARKER_COLUMN),
            icon,
            " ".repeat(CONTENT_COLUMN - MARKER_COLUMN - width)
        )
    } else {
        content_marker(icon)
    }
}
