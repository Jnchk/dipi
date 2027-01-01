use crate::backend::SessionBackend;
use crate::modes::PromptPlan;
use base64::Engine;
use dipi_ai::types::{AgentMessage, ContentBlock, StopReason};
use dipi_client::presentation::attachments::{
    LoadedAttachment, PendingImage, PendingTextFile, load_attachment, parse_attach_path,
};
use dipi_client::presentation::command_list::{
    AutocompleteItem, AutocompleteKind, builtin_commands, filter_command_items, filter_file_items,
};
use dipi_client::presentation::markdown::{
    TableAlign, is_table_separator, sanitize_osc8_url, split_table_row, table_aligns,
    table_column_widths_with_min, wrap_table_cell,
};
use dipi_client::presentation::session_text::{
    char_display_width, decode_control_chars, display_cwd, display_width, format_file_size,
    format_tokens, sanitize_control_chars, truncate_chars, wrap_text,
};
use dipi_client::presentation::tool_summary::{
    compact_args, file_edit_active_status, file_edit_status_text, file_edit_summary,
    format_duration_ms, is_command_or_mcp_name, is_file_tool, normalized_tool_status,
    tool_call_path, tool_category_icon, tool_fold_key, tool_result_status,
};
use dipi_client::terminal_caps::{
    ColorDepth, TerminalCapabilities, clipboard_command_from_env, degrade_ansi_colors,
    strip_osc8_sequences,
};
use dipi_client::view_model::{
    SessionPatch, SessionSnapshot, SessionViewModel, ViewEffect, ViewItemKind, ViewOp, ViewQuestion,
};
use dipi_core::agent::CompactionStatus;
use dipi_core::events::SessionEvent;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const CYAN: &str = "\x1b[36m";
const GREEN: &str = "\x1b[32m";
const YELLOW: &str = "\x1b[33m";
const RED: &str = "\x1b[31m";
const LIGHT_RED: &str = "\x1b[38;5;203m"; // readable light red for failed commands/tools
const LIGHT_ORANGE: &str = "\x1b[38;5;215m"; // readable light orange for cancelled commands/thinking
const MAGENTA: &str = "\x1b[38;5;183m"; // readable light lavender for thinking blocks
const ITALIC: &str = "\x1b[3m";
const UNDERLINE: &str = "\x1b[4m";
const STRIKE: &str = "\x1b[9m";
const GRAY: &str = "\x1b[90m";
const SUMMARY_STYLE: &str = "\x1b[38;5;109m";
const COMPACTION_STATUS_STYLE: &str = "\x1b[38;5;220m";
const COMPACTION_SUMMARY_STYLE: &str = "\x1b[38;5;252m";
const EDITOR_FILE_REF_STYLE: &str = "\x1b[38;5;215m";
// Activity status scanner (opencode-style Knight Rider blocks): 8 cells, no spaces.
const ACTIVITY_SCANNER_WIDTH: usize = 8;
const ACTIVITY_TRAIL_STEPS: usize = 6;
const ACTIVITY_HOLD_END: usize = 9;
const ACTIVITY_HOLD_START: usize = 30;
const ACTIVITY_FRAME_MS: u64 = 40;
const ACTIVITY_TRAIL_STYLES: [&str; ACTIVITY_TRAIL_STEPS] = [
    "\x1b[38;5;226m", // bright yellow lead
    "\x1b[38;5;220m", // gold bloom
    "\x1b[38;5;214m", // amber
    "\x1b[38;5;172m", // ochre
    "\x1b[38;5;136m", // brown trail
    "\x1b[38;5;94m",  // dim brown trail
];
const ACTIVITY_INACTIVE_STYLES: [&str; ACTIVITY_TRAIL_STEPS] = [
    "\x1b[38;5;235m",
    "\x1b[38;5;236m",
    "\x1b[38;5;237m",
    "\x1b[38;5;238m",
    "\x1b[38;5;239m",
    "\x1b[38;5;240m",
];
const FOOTER_HINTS: &str = "Enter send · Ctrl+J newline · Ctrl+B sidebar · Ctrl+U unread/streaming · Ctrl+F find · Ctrl+T select · Ctrl+N new session · PgUp/PgDn scroll · Ctrl+O details · Esc abort · Ctrl+C cancel/quit · /help";
const REVERSE: &str = "\x1b[7m";
const SIDEBAR_HOVER_STYLE: &str = "\x1b[48;5;238m";
const SIDEBAR_CURRENT_HOVER_STYLE: &str = "\x1b[7;48;5;238m";
const SIDEBAR_UNREAD_HOVER_STYLE: &str = "\x1b[1;48;5;238m";
const SELECT_STYLE: &str = "\x1b[1;97;44m"; // bright white on blue
const ATTACHMENT_PREVIEW_STYLE: &str = "\x1b[48;5;236;38;5;215m";
const SEARCH_MATCH_STYLE: &str = "\x1b[30;46m";
const SEARCH_CURRENT_STYLE: &str = "\x1b[1;30;43m";
const COPIED_NOTICE: &str = "Copied selected content";
const NOTIFICATION_BG: &str = "\x1b[48;5;236m";
const NOTIFICATION_SUCCESS_STYLE: &str = "\x1b[38;5;114m";
const NOTIFICATION_INFO_STYLE: &str = "\x1b[38;5;183m";
const NOTIFICATION_WARNING_STYLE: &str = "\x1b[38;5;220m";
const NOTIFICATION_ERROR_STYLE: &str = "\x1b[38;5;203m";
const NOTIFICATION_MARGIN_TOP: usize = 1;
const NOTIFICATION_MARGIN_RIGHT: usize = 2;
const NOTIFICATION_GAP_ROWS: usize = 1;
const NOTIFICATION_MAX_PILL_WIDTH: usize = 44;
const COPIED_NOTIFICATION_TTL: std::time::Duration = std::time::Duration::from_secs(3);
const SUCCESS_NOTIFICATION_TTL: std::time::Duration = std::time::Duration::from_secs(3);
const INFO_NOTIFICATION_TTL: std::time::Duration = std::time::Duration::from_secs(4);
const ERROR_NOTIFICATION_TTL: std::time::Duration = std::time::Duration::from_secs(6);
const AUTOCOMPLETE_MAX_ROWS: usize = 12;
const SIDEBAR_SESSION_ITEM_HEIGHT: usize = 2;
const STREAMING_SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const SIDEBAR_SPINNER_TICK_FRAMES: usize = 4; // 4 * 40ms = 160ms per glyph
const SIDEBAR_SESSIONS_TOP: usize = 3;
const MAIN_CONTENT_MIN_WIDTH: usize = 64;
const RIGHT_SPACE_DEFAULT_WIDTH: usize = 32;
const SIDEBAR_MIN_WIDTH: usize = 8;
const SIDEBAR_MAX_WIDTH: usize = 60;
const SIDEBAR_RIGHT_PADDING: usize = 2;
const SIDEBAR_FLAG_GAP: usize = 1;
const DIVIDER_HIT_HALF_WIDTH: usize = 2;
const EDITOR_PREFIX_WIDTH: usize = 2;
const AUTO_EDITOR_MAX_ROWS: usize = 8;
const SCROLLBAR_WIDTH: usize = 1;
const SCROLLBAR_TRACK_STYLE: &str = "\x1b[38;5;238m";
const SCROLLBAR_THUMB_STYLE: &str = "\x1b[38;5;250m";
const INPUT_FOOTER_BOTTOM_GAP: usize = 1;
const INPUT_FOOTER_PAD_X: usize = 1;
const INPUT_FOOTER_BG: &str = "\x1b[48;5;236m";
const INPUT_FOOTER_CWD_STYLE: &str = "\x1b[38;5;81m";
const INPUT_FOOTER_STATUS_STYLE: &str = "\x1b[38;5;220m";
const INPUT_FOOTER_IDLE_STYLE: &str = "\x1b[38;5;109m";
const INPUT_FOOTER_MODEL_STYLE: &str = "\x1b[38;5;183m";
const INPUT_FOOTER_THINKING_STYLE: &str = "\x1b[38;5;215m";
const INPUT_FOOTER_CONTEXT_STYLE: &str = "\x1b[38;5;114m";
const INPUT_FOOTER_CONTEXT_WARN_STYLE: &str = "\x1b[38;5;220m";
const INPUT_FOOTER_CONTEXT_HIGH_STYLE: &str = "\x1b[38;5;203m";
const INPUT_FOOTER_SEP_STYLE: &str = "\x1b[38;5;60m";
const MAX_PENDING_PROMPTS: usize = 5;
const PENDING_PROMPT_PREFIX_WIDTH: usize = 6; // "steer " / "queue "
const PENDING_PROMPT_CANCEL: &str = "[✕]";
const PENDING_PROMPT_BUTTON_RESERVE: usize = 4; // " [✕]"
const BOLD_CYAN: &str = "\x1b[1;36m";
// Light orange background with dark text for user prompt blocks.
const PROMPT_STYLE: &str = "\x1b[1;38;5;235;48;5;215m";
const CONTENT_COLUMN: usize = 4;
// Outer phase fold: arrow at 2, category icon at 4, text at 6.
// Child fold blocks (thinking / command / MCP) indent one step deeper: fold
// arrow at 4, icon at 6, name/label at 8. Detail call/result headers share icon
// column 6 + name column 8; output/thinking bodies are plain column 10 text
// with no vertical bar decoration.
const NESTED_MARKER_INDENT: &str = "    ";
const NESTED_CONTENT_INDENT: &str = "      ";
const NESTED_CALL_CONTINUATION: &str = "        ";
// Thinking body marker: a same-color dot appears only on the first rendered line,
// aligned with the child fold icon (◌/⌘/↳); text starts one space after it,
// aligning with the Thinking/bash label. Continuation rows keep the text column.
const NESTED_THINKING_PREFIX: &str = "      · ";
const NESTED_THINKING_CONTINUATION: &str = "        ";
const NESTED_OUTPUT_PREFIX: &str = "          ";
const NESTED_OUTPUT_MORE_PREFIX: &str = "          ";
const NESTED_OUTPUT_CONTINUATION: &str = "          ";
const OUTPUT_PREFIX: &str = "          ";
const OUTPUT_MORE_PREFIX: &str = "          ";
const OUTPUT_CONTINUATION: &str = "          ";

fn bottom_button_position(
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

fn content_marker(icon: &str) -> String {
    format!(
        "{icon}{}",
        " ".repeat(CONTENT_COLUMN.saturating_sub(display_width(icon)))
    )
}

/// Single-cell markers such as outer fold arrows and thinking circles sit at
/// column 2 with one separating space, keeping following text at column 4 while
/// moving them away from the left divider edge.
fn indented_marker(icon: &str) -> String {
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

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TuiLayoutPrefs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sidebar_width: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    right_width: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    input_rows: Option<usize>,
}

fn tui_state_version() -> u32 {
    1
}

/// Client-local TUI state persisted by the TUI (never by the serve daemon or
/// session JSONL). Currently holds per-session seen message counts and unread
/// flags; future client-local state can be added to this top-level object.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TuiSessionState {
    #[serde(default)]
    seen_messages: usize,
    #[serde(default)]
    unread: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TuiState {
    #[serde(default = "tui_state_version")]
    version: u32,
    #[serde(default)]
    sessions: BTreeMap<String, TuiSessionState>,
    #[serde(default)]
    layout: TuiLayoutPrefs,
}

impl Default for TuiState {
    fn default() -> Self {
        Self {
            version: tui_state_version(),
            sessions: BTreeMap::new(),
            layout: TuiLayoutPrefs::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResizeHandle {
    Sidebar,
    Right,
    Input,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HoverDivider {
    handle: ResizeHandle,
    x: usize,
    y: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScrollbarGeometry {
    max_top: usize,
    thumb_top: usize,
    thumb_height: usize,
    track_height: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScrollbarDrag {
    grab_offset: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotificationKey {
    Copied,
    Status,
    Action,
    Retry,
    Connection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotificationLevel {
    Success,
    Info,
    Warning,
    Error,
}

impl NotificationLevel {
    fn style(self) -> &'static str {
        match self {
            NotificationLevel::Success => NOTIFICATION_SUCCESS_STYLE,
            NotificationLevel::Info => NOTIFICATION_INFO_STYLE,
            NotificationLevel::Warning => NOTIFICATION_WARNING_STYLE,
            NotificationLevel::Error => NOTIFICATION_ERROR_STYLE,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Notification {
    key: NotificationKey,
    text: String,
    level: NotificationLevel,
    expires_at: Option<std::time::Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum QueueKind {
    Steer,
    Queue,
}

impl QueueKind {
    fn label(self) -> &'static str {
        match self {
            QueueKind::Steer => "steer",
            QueueKind::Queue => "queue",
        }
    }

    fn rpc_kind(self) -> &'static str {
        match self {
            QueueKind::Steer => "steer",
            QueueKind::Queue => "queue",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingPrompt {
    id: String,
    kind: QueueKind,
    text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingPromptBlock {
    /// `None` is a blank spacing row between compact prompt boxes.
    rows: Vec<Option<String>>,
    cancel_hits: Vec<PendingCancelHit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingCancelHit {
    row_offset: usize,
    button_start_col: usize, // 1-based within main content
    prompt_index: usize,
}

#[derive(Debug, Clone)]
enum Key {
    Char(char),
    Paste(String),
    Enter,
    CtrlEnter,
    CtrlE,
    Newline,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    JumpBottom,
    WheelUp { x: usize, y: usize },
    WheelDown { x: usize, y: usize },
    MouseDown { x: usize, y: usize },
    MouseDrag { x: usize, y: usize },
    MouseUp { x: usize, y: usize },
    MouseMove { x: usize, y: usize },
    Home,
    End,
    ShiftHome,
    ShiftEnd,
    ShiftUp,
    ShiftDown,
    ShiftLeft,
    ShiftRight,
    CtrlLeft,
    CtrlRight,
    CtrlZ,
    CtrlY,
    Tab,
    Esc,
    CtrlC,
    CtrlB,
    CtrlF,
    CtrlT,
    CtrlN,
    CtrlU,
    CtrlG,
    CtrlO,
    CtrlP,
    CtrlQ,
    CtrlR,
    ShiftTab,
}

#[allow(clippy::large_enum_variant)]
enum TuiMsg {
    Key(Key),
    Event {
        session_id: Option<String>,
        event: SessionEvent,
    },
    View(crate::backend::ViewFrame),
    Rpc {
        tag: String,
        result: Result<Value, String>,
    },
    Reconnected(Result<SessionBackend, String>),
    AttachLoaded {
        path: String,
        result: Result<LoadedAttachment, String>,
    },
    ConnectionClosed(String),
}

fn terminal_setup_sequence(caps: TerminalCapabilities) -> String {
    let mut setup = String::from("\x1b[?1049h\x1b[?25l");
    if caps.bracketed_paste {
        setup.push_str("\x1b[?2004h");
    }
    if caps.mouse {
        setup.push_str("\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h");
    }
    setup
}

fn terminal_teardown_sequence(caps: TerminalCapabilities) -> String {
    let mut teardown = String::new();
    if caps.mouse {
        teardown.push_str("\x1b[?1006l\x1b[?1003l\x1b[?1002l\x1b[?1000l");
    }
    if caps.bracketed_paste {
        teardown.push_str("\x1b[?2004l");
    }
    teardown.push_str("\x1b[0m\x1b[?25h\x1b[?1049l");
    teardown
}

#[cfg(unix)]
struct TerminalGuard {
    orig: libc::termios,
    caps: TerminalCapabilities,
}

#[cfg(unix)]
impl TerminalGuard {
    fn enter(caps: TerminalCapabilities) -> std::io::Result<Self> {
        unsafe {
            let mut term: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(libc::STDIN_FILENO, &mut term) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let orig = term;
            term.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN);
            term.c_iflag &= !(libc::IXON | libc::ICRNL | libc::BRKINT | libc::INPCK | libc::ISTRIP);
            term.c_cc[libc::VMIN] = 1;
            term.c_cc[libc::VTIME] = 0;
            if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &term) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // Alternate screen + hidden cursor; optional bracketed paste and SGR
            // mouse press/release/drag/motion tracking based on detected caps.
            print!("{}", terminal_setup_sequence(caps));
            let _ = std::io::stdout().flush();
            Ok(Self { orig, caps })
        }
    }
}

#[cfg(unix)]
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.orig);
        }
        print!("{}", terminal_teardown_sequence(self.caps));
        let _ = std::io::stdout().flush();
    }
}

#[cfg(windows)]
struct TerminalGuard {
    input: windows_sys::Win32::Foundation::HANDLE,
    output: windows_sys::Win32::Foundation::HANDLE,
    orig_input: u32,
    orig_output: u32,
    orig_output_cp: u32,
    caps: TerminalCapabilities,
}

#[cfg(windows)]
impl TerminalGuard {
    fn enter(caps: TerminalCapabilities) -> std::io::Result<Self> {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Console::{
            ENABLE_ECHO_INPUT, ENABLE_EXTENDED_FLAGS, ENABLE_LINE_INPUT, ENABLE_MOUSE_INPUT,
            ENABLE_PROCESSED_INPUT, ENABLE_PROCESSED_OUTPUT, ENABLE_QUICK_EDIT_MODE,
            ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, ENABLE_WINDOW_INPUT,
            GetConsoleMode, GetConsoleOutputCP, GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
            SetConsoleMode, SetConsoleOutputCP,
        };
        unsafe {
            let input = GetStdHandle(STD_INPUT_HANDLE);
            let output = GetStdHandle(STD_OUTPUT_HANDLE);
            if input.is_null()
                || input == INVALID_HANDLE_VALUE
                || output.is_null()
                || output == INVALID_HANDLE_VALUE
            {
                return Err(std::io::Error::last_os_error());
            }
            let mut orig_input = 0u32;
            if GetConsoleMode(input, &mut orig_input) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            let mut orig_output = 0u32;
            if GetConsoleMode(output, &mut orig_output) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            let new_input = (orig_input
                & !(ENABLE_ECHO_INPUT
                    | ENABLE_LINE_INPUT
                    | ENABLE_PROCESSED_INPUT
                    | ENABLE_MOUSE_INPUT
                    | ENABLE_QUICK_EDIT_MODE
                    | ENABLE_WINDOW_INPUT))
                | ENABLE_EXTENDED_FLAGS
                | ENABLE_VIRTUAL_TERMINAL_INPUT;
            let new_output =
                orig_output | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING;
            if SetConsoleMode(output, new_output) == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "Windows console does not support virtual terminal processing",
                ));
            }
            if SetConsoleMode(input, new_input) == 0 {
                let _ = SetConsoleMode(output, orig_output);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "Windows console does not support virtual terminal input (use Windows Terminal or Windows 10+)",
                ));
            }
            let orig_output_cp = GetConsoleOutputCP();
            let _ = SetConsoleOutputCP(65001);
            print!("{}", terminal_setup_sequence(caps));
            let _ = std::io::stdout().flush();
            Ok(Self {
                input,
                output,
                orig_input,
                orig_output,
                orig_output_cp,
                caps,
            })
        }
    }
}

#[cfg(windows)]
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Console::{SetConsoleMode, SetConsoleOutputCP};
        print!("{}", terminal_teardown_sequence(self.caps));
        let _ = std::io::stdout().flush();
        unsafe {
            let _ = SetConsoleMode(self.input, self.orig_input);
            let _ = SetConsoleMode(self.output, self.orig_output);
            let _ = SetConsoleOutputCP(self.orig_output_cp);
        }
    }
}

#[cfg(unix)]
fn terminal_size() -> (usize, usize) {
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        if libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) == 0
            && ws.ws_col > 0
            && ws.ws_row > 0
        {
            (ws.ws_col as usize, ws.ws_row as usize)
        } else {
            (80, 24)
        }
    }
}

#[cfg(windows)]
fn terminal_size() -> (usize, usize) {
    use windows_sys::Win32::System::Console::{
        CONSOLE_SCREEN_BUFFER_INFO, GetConsoleScreenBufferInfo, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    unsafe {
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
        if GetConsoleScreenBufferInfo(handle, &mut info) != 0 {
            let cols = info.srWindow.Right - info.srWindow.Left + 1;
            let rows = info.srWindow.Bottom - info.srWindow.Top + 1;
            if cols > 0 && rows > 0 {
                return (cols as usize, rows as usize);
            }
        }
        (80, 24)
    }
}

#[cfg(unix)]
fn read_byte_timeout(timeout_ms: i32) -> Option<u8> {
    unsafe {
        let mut fds = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        let r = libc::poll(&mut fds, 1, timeout_ms);
        if r > 0 && (fds.revents & libc::POLLIN) != 0 {
            let mut b = 0u8;
            if libc::read(
                libc::STDIN_FILENO,
                &mut b as *mut u8 as *mut libc::c_void,
                1,
            ) == 1
            {
                return Some(b);
            }
        }
        None
    }
}

#[cfg(unix)]
fn read_byte_blocking() -> Option<u8> {
    // Read directly from the fd: mixing std::io::stdin()'s internal buffer with
    // poll()/libc::read() in the escape parser would split sequences like ESC [ A
    // and leak "[A" into the editor when the wheel/arrow key is used.
    let mut b = 0u8;
    loop {
        let n = unsafe {
            libc::read(
                libc::STDIN_FILENO,
                &mut b as *mut u8 as *mut libc::c_void,
                1,
            )
        };
        if n == 1 {
            return Some(b);
        }
        if n == 0 {
            return None;
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return None;
    }
}

#[cfg(windows)]
#[derive(Default)]
struct WinInputPending {
    bytes: std::collections::VecDeque<u8>,
    high_surrogate: Option<u16>,
}

#[cfg(windows)]
thread_local! {
    static WIN_INPUT_PENDING: std::cell::RefCell<WinInputPending> =
        std::cell::RefCell::new(WinInputPending::default());
}

#[cfg(windows)]
fn win_wait_input(timeout_ms: Option<i32>) -> bool {
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE};
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    unsafe {
        let handle = GetStdHandle(STD_INPUT_HANDLE);
        match timeout_ms {
            Some(ms) => WaitForSingleObject(handle, ms.max(0) as u32) == WAIT_OBJECT_0,
            None => WaitForSingleObject(handle, u32::MAX) == WAIT_OBJECT_0,
        }
    }
}

#[cfg(windows)]
fn win_read_wchar(timeout_ms: Option<i32>) -> Option<u16> {
    use windows_sys::Win32::System::Console::{GetStdHandle, ReadConsoleW, STD_INPUT_HANDLE};
    if !win_wait_input(timeout_ms) {
        return None;
    }
    unsafe {
        let handle = GetStdHandle(STD_INPUT_HANDLE);
        let mut ch: u16 = 0;
        let mut read = 0u32;
        if ReadConsoleW(
            handle,
            &mut ch as *mut u16 as *mut core::ffi::c_void,
            1,
            &mut read,
            std::ptr::null(),
        ) != 0
            && read == 1
        {
            Some(ch)
        } else {
            None
        }
    }
}

#[cfg(windows)]
fn win_read_byte(timeout_ms: Option<i32>) -> Option<u8> {
    if let Some(byte) = WIN_INPUT_PENDING.with(|p| p.borrow_mut().bytes.pop_front()) {
        return Some(byte);
    }
    loop {
        let high = WIN_INPUT_PENDING.with(|p| p.borrow().high_surrogate);
        let ch = win_read_wchar(timeout_ms)?;
        let code_point = if let Some(high) = high {
            WIN_INPUT_PENDING.with(|p| p.borrow_mut().high_surrogate = None);
            if (0xDC00..=0xDFFF).contains(&ch) {
                0x10000 + (((high as u32 - 0xD800) << 10) | (ch as u32 - 0xDC00))
            } else {
                if (0xD800..=0xDBFF).contains(&ch) {
                    WIN_INPUT_PENDING.with(|p| p.borrow_mut().high_surrogate = Some(ch));
                }
                0xFFFD
            }
        } else if (0xD800..=0xDBFF).contains(&ch) {
            WIN_INPUT_PENDING.with(|p| p.borrow_mut().high_surrogate = Some(ch));
            continue;
        } else {
            ch as u32
        };
        let c = char::from_u32(code_point).unwrap_or('\u{FFFD}');
        let mut buf = [0u8; 4];
        let encoded = c.encode_utf8(&mut buf).as_bytes();
        if encoded.is_empty() {
            continue;
        }
        let rest = encoded[1..].to_vec();
        WIN_INPUT_PENDING.with(|p| {
            let mut state = p.borrow_mut();
            for b in rest.into_iter().rev() {
                state.bytes.push_front(b);
            }
        });
        return Some(encoded[0]);
    }
}

#[cfg(windows)]
fn read_byte_timeout(timeout_ms: i32) -> Option<u8> {
    win_read_byte(Some(timeout_ms))
}

#[cfg(windows)]
fn read_byte_blocking() -> Option<u8> {
    win_read_byte(None)
}

fn esc_timeout_ms() -> i32 {
    std::env::var("DIPI_TUI_ESC_TIMEOUT")
        .ok()
        .and_then(|v| v.trim().parse::<i32>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(60)
}

fn read_utf8_char(first: u8) -> char {
    if first < 0x80 {
        return first as char;
    }
    let len = if first & 0xe0 == 0xc0 {
        2
    } else if first & 0xf0 == 0xe0 {
        3
    } else {
        4
    };
    let mut bytes = vec![first];
    for _ in 1..len {
        if let Some(b) = read_byte_blocking() {
            bytes.push(b);
        }
    }
    String::from_utf8_lossy(&bytes)
        .chars()
        .next()
        .unwrap_or('?')
}

fn spawn_input_thread(tx: mpsc::UnboundedSender<TuiMsg>) {
    std::thread::spawn(move || {
        while let Some(first) = read_byte_blocking() {
            let key = if first == 0x1b {
                parse_escape()
            } else {
                match first {
                    0x02 => Some(Key::CtrlB),
                    0x03 => Some(Key::CtrlC),
                    0x05 => Some(Key::CtrlE),
                    0x06 => Some(Key::CtrlF),
                    0x0d => Some(Key::Enter),
                    0x0a => Some(Key::Newline),
                    0x0e => Some(Key::CtrlN),
                    0x7f | 0x08 => Some(Key::Backspace),
                    0x07 => Some(Key::CtrlG),
                    0x09 => Some(Key::Tab),
                    0x0f => Some(Key::CtrlO),
                    0x10 => Some(Key::CtrlP),
                    0x11 => Some(Key::CtrlQ),
                    0x12 => Some(Key::CtrlR),
                    0x14 => Some(Key::CtrlT),
                    0x15 => Some(Key::CtrlU),
                    0x19 => Some(Key::CtrlY),
                    0x1a => Some(Key::CtrlZ),
                    b if b < 0x20 => None,
                    b => Some(Key::Char(read_utf8_char(b))),
                }
            };
            if let Some(key) = key
                && tx.send(TuiMsg::Key(key)).is_err()
            {
                break;
            }
        }
    });
}

fn parse_escape() -> Option<Key> {
    let timeout = esc_timeout_ms();
    let Some(next) = read_byte_timeout(timeout) else {
        return Some(Key::Esc);
    };
    if next == b'\r' || next == b'\n' {
        // Legacy Alt+Enter sequence kept as a compatibility alias for Ctrl+Enter
        // (the Windows Terminal Alt+Enter shortcut is intercepted by the terminal).
        return Some(Key::CtrlEnter);
    }
    if next == b'O' {
        let b = read_byte_timeout(timeout)?;
        return parse_ss3_sequence(b as char);
    }
    if next != b'[' {
        return Some(Key::Esc);
    }
    let mut seq = String::new();
    loop {
        let b = read_byte_timeout(timeout)?;
        let c = b as char;
        seq.push(c);
        if b.is_ascii_alphabetic() || b == b'~' {
            break;
        }
        if seq.len() > 32 {
            return None;
        }
    }
    parse_csi_sequence(&seq)
}

fn parse_ss3_sequence(final_byte: char) -> Option<Key> {
    match final_byte {
        'A' => Some(Key::Up),
        'B' => Some(Key::Down),
        'C' => Some(Key::Right),
        'D' => Some(Key::Left),
        'H' => Some(Key::Home),
        'F' => Some(Key::End),
        _ => None,
    }
}

fn parse_csi_sequence(seq: &str) -> Option<Key> {
    if let Some(body) = seq.strip_prefix('<') {
        // SGR mouse report: <button;x;yM (press/wheel) or m (release).
        let pressed = seq.ends_with('M');
        let body = body.trim_end_matches(['M', 'm']);
        let fields: Vec<&str> = body.split(';').collect();
        let code = fields.first()?.parse::<u32>().ok()?;
        let base = code & !(4 | 8 | 16); // strip Shift/Alt/Ctrl modifier bits
        let x = fields.get(1)?.parse::<usize>().ok()?;
        let y = fields.get(2)?.parse::<usize>().ok()?;
        return match base {
            64 => Some(Key::WheelUp { x, y }),
            65 => Some(Key::WheelDown { x, y }),
            0 if pressed => Some(Key::MouseDown { x, y }),
            0 if !pressed => Some(Key::MouseUp { x, y }),
            32 if pressed => Some(Key::MouseDrag { x, y }),
            35 if pressed => Some(Key::MouseMove { x, y }),
            _ => None,
        };
    }
    if seq == "1;5F" || seq == "1;5~" {
        return Some(Key::JumpBottom);
    }
    if is_shift_enter_csi(seq) {
        return Some(Key::Newline);
    }
    if is_ctrl_enter_csi(seq) {
        return Some(Key::CtrlEnter);
    }
    if let Some(key) = parse_modified_arrow(seq) {
        return Some(key);
    }
    match seq {
        "A" => Some(Key::Up),
        "B" => Some(Key::Down),
        "C" => Some(Key::Right),
        "D" => Some(Key::Left),
        "H" | "1~" | "7~" => Some(Key::Home),
        "F" | "4~" | "8~" => Some(Key::End),
        "3~" => Some(Key::Delete),
        "5~" => Some(Key::PageUp),
        "6~" => Some(Key::PageDown),
        "2A" => Some(Key::ShiftUp),
        "2B" => Some(Key::ShiftDown),
        "2C" => Some(Key::ShiftRight),
        "2D" => Some(Key::ShiftLeft),
        "5C" => Some(Key::CtrlRight),
        "5D" => Some(Key::CtrlLeft),
        "Z" => Some(Key::ShiftTab),
        "200~" => {
            let mut bytes: Vec<u8> = Vec::new();
            let marker = b"\x1b[201~";
            while let Some(b) = read_byte_timeout(2000) {
                bytes.push(b);
                if bytes.ends_with(marker) {
                    bytes.truncate(bytes.len() - marker.len());
                    break;
                }
                if bytes.len() > 10 * 1024 * 1024 {
                    break;
                }
            }
            Some(Key::Paste(String::from_utf8_lossy(&bytes).into_owned()))
        }
        _ => None,
    }
}

fn parse_modified_arrow(seq: &str) -> Option<Key> {
    let last = seq.chars().last()?;
    let body = &seq[..seq.len() - last.len_utf8()];
    let mut parts = body.split(';');
    let first = parts.next()?;
    let modifier = parts.next()?.parse::<u32>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    if first != "1" {
        return None;
    }
    match (modifier, last) {
        (2, 'A') => Some(Key::ShiftUp),
        (2, 'B') => Some(Key::ShiftDown),
        (2, 'C') => Some(Key::ShiftRight),
        (2, 'D') => Some(Key::ShiftLeft),
        (2, 'H') => Some(Key::ShiftHome),
        (2, 'F') => Some(Key::ShiftEnd),
        (5, 'C') => Some(Key::CtrlRight),
        (5, 'D') => Some(Key::CtrlLeft),
        _ => None,
    }
}

fn csi_modifier_has_ctrl(modifier: u32) -> bool {
    modifier >= 1 && (modifier - 1) & 4 != 0
}

/// Recognize Shift+Enter (exact Shift modifier) terminal encodings:
/// CSI-u/kitty (`13;2u`, keypad `57414;2u`), xterm modifyOtherKeys
/// (`27;2;13~`), and variant `13;2~`.
fn is_shift_enter_csi(seq: &str) -> bool {
    if let Some(body) = seq.strip_suffix('u') {
        let fields: Vec<&str> = body.split(';').collect();
        let Some(code) = fields.first().and_then(|v| v.parse::<u32>().ok()) else {
            return false;
        };
        return matches!(code, 13 | 57414)
            && fields.get(1).and_then(|v| v.parse::<u32>().ok()) == Some(2);
    }
    if let Some(body) = seq.strip_suffix('~') {
        let fields: Vec<&str> = body.split(';').collect();
        if fields.len() == 3 && fields[0] == "27" && fields[2] == "13" {
            return fields[1] == "2";
        }
        if fields.len() == 2 && fields[0] == "13" {
            return fields[1] == "2";
        }
    }
    false
}

/// Recognize Ctrl+Enter terminal encodings:
/// - CSI-u / kitty keyboard: `13;5u` (with optional Shift/Alt bits; keypad 57414)
/// - xterm modifyOtherKeys: `27;5;13~`
/// - variant `13;5~`
fn is_ctrl_enter_csi(seq: &str) -> bool {
    if let Some(body) = seq.strip_suffix('u') {
        let fields: Vec<&str> = body.split(';').collect();
        let Some(code) = fields.first().and_then(|v| v.parse::<u32>().ok()) else {
            return false;
        };
        if !matches!(code, 13 | 57414) {
            return false;
        }
        if let Some(modifier) = fields.get(1).and_then(|v| v.parse::<u32>().ok())
            && !csi_modifier_has_ctrl(modifier)
        {
            return false;
        }
        return true;
    }
    if let Some(body) = seq.strip_suffix('~') {
        let fields: Vec<&str> = body.split(';').collect();
        if fields.len() == 3 && fields[0] == "27" && fields[2] == "13" {
            return fields[1]
                .parse::<u32>()
                .map(csi_modifier_has_ctrl)
                .unwrap_or(false);
        }
        if fields.len() == 2 && fields[0] == "13" {
            return fields[1]
                .parse::<u32>()
                .map(csi_modifier_has_ctrl)
                .unwrap_or(false);
        }
    }
    false
}

#[derive(Debug, Clone)]
enum Entry {
    User {
        text: String,
        image_count: usize,
    },
    Assistant {
        blocks: Vec<ContentBlock>,
        stop_reason: StopReason,
        error_message: Option<String>,
        streaming: bool,
        tokens: u64,
    },
    Tool {
        id: String,
        name: String,
        args: Value,
        status: String, // running, done, error
        output: String,
        duration_ms: Option<u64>,
    },
    ToolResult {
        tool_call_id: String,
        name: String,
        content: String,
        is_error: bool,
    },
    Info {
        text: String,
        level: &'static str, // info, error, success
    },
    CompactionSummary {
        summary: String,
        tokens_before: u64,
        tokens_after: Option<u64>,
    },
    CompactionFailure {
        message: String,
        cancelled: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct EditorSnapshot {
    lines: Vec<Vec<char>>,
    row: usize,
    col: usize,
}

struct Editor {
    lines: Vec<Vec<char>>,
    row: usize,
    col: usize,
    history: Vec<String>,
    history_pos: Option<usize>,
    history_draft: Option<String>,
    undo_stack: Vec<EditorSnapshot>,
    redo_stack: Vec<EditorSnapshot>,
    selection_anchor: Option<(usize, usize)>,
}

impl Editor {
    fn new() -> Self {
        Self {
            lines: vec![Vec::new()],
            row: 0,
            col: 0,
            history: Vec::new(),
            history_pos: None,
            history_draft: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            selection_anchor: None,
        }
    }
    fn snapshot(&self) -> EditorSnapshot {
        EditorSnapshot {
            lines: self.lines.clone(),
            row: self.row,
            col: self.col,
        }
    }
    fn record_undo(&mut self) {
        let snap = self.snapshot();
        if self.undo_stack.last() != Some(&snap) {
            self.undo_stack.push(snap);
            if self.undo_stack.len() > 200 {
                self.undo_stack.remove(0);
            }
        }
        self.redo_stack.clear();
    }
    fn restore_snapshot(&mut self, snap: EditorSnapshot) {
        self.lines = snap.lines;
        self.row = snap.row.min(self.lines.len().saturating_sub(1));
        self.col = snap
            .col
            .min(self.lines.get(self.row).map(Vec::len).unwrap_or(0));
        self.selection_anchor = None;
        self.history_pos = None;
    }
    fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        let current = self.snapshot();
        self.redo_stack.push(current);
        self.restore_snapshot(prev);
        true
    }
    fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let current = self.snapshot();
        self.undo_stack.push(current);
        self.restore_snapshot(next);
        true
    }
    fn text(&self) -> String {
        self.lines
            .iter()
            .map(|l| l.iter().collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }
    fn is_empty(&self) -> bool {
        self.lines.len() == 1 && self.lines[0].is_empty()
    }
    fn clear(&mut self) {
        self.lines = vec![Vec::new()];
        self.row = 0;
        self.col = 0;
        self.history_pos = None;
        self.history_draft = None;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.selection_anchor = None;
    }
    fn replace_content(&mut self, text: &str) {
        self.lines = vec![Vec::new()];
        self.row = 0;
        self.col = 0;
        self.selection_anchor = None;
        self.insert_str_raw(text);
    }
    fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next = match self.history_pos {
            None => {
                self.history_draft = Some(self.text());
                self.history.len() - 1
            }
            Some(0) => self.history.len() - 1,
            Some(pos) => pos - 1,
        };
        self.history_pos = Some(next);
        let text = self.history[next].clone();
        self.replace_content(&text);
    }
    fn history_next(&mut self) {
        if self.history.is_empty() {
            return;
        }
        match self.history_pos {
            None => {}
            Some(pos) if pos + 1 < self.history.len() => {
                self.history_pos = Some(pos + 1);
                let text = self.history[pos + 1].clone();
                self.replace_content(&text);
            }
            Some(_) => {
                let draft = self.history_draft.take().unwrap_or_default();
                self.history_pos = None;
                self.replace_content(&draft);
            }
        }
    }
    fn arrow_up(&mut self) {
        if self.row > 0 {
            self.move_up();
        } else {
            self.history_prev();
        }
    }
    fn arrow_down(&mut self) {
        if self.row + 1 < self.lines.len() {
            self.move_down();
        } else {
            self.history_next();
        }
    }
    fn set_text(&mut self, text: &str) {
        self.clear();
        self.insert_str(text);
    }
    fn selection_range(&self) -> Option<((usize, usize), (usize, usize))> {
        let anchor = self.selection_anchor?;
        let focus = (self.row, self.col);
        if anchor == focus {
            None
        } else if anchor <= focus {
            Some((anchor, focus))
        } else {
            Some((focus, anchor))
        }
    }
    fn selection_text(&self) -> Option<String> {
        let ((sr, sc), (er, ec)) = self.selection_range()?;
        if sr >= self.lines.len() || er >= self.lines.len() {
            return None;
        }
        let mut out = String::new();
        if sr == er {
            let start = sc.min(self.lines[sr].len());
            let end = ec.min(self.lines[sr].len());
            if start < end {
                out.extend(&self.lines[sr][start..end]);
            }
        } else {
            let start = sc.min(self.lines[sr].len());
            out.extend(&self.lines[sr][start..]);
            for line in &self.lines[sr + 1..er] {
                out.push('\n');
                out.extend(line.iter());
            }
            out.push('\n');
            let end = ec.min(self.lines[er].len());
            out.extend(&self.lines[er][..end]);
        }
        if out.is_empty() { None } else { Some(out) }
    }
    fn clear_selection(&mut self) {
        self.selection_anchor = None;
    }
    fn clear_selection_if_collapsed(&mut self) {
        if self.selection_anchor == Some((self.row, self.col)) {
            self.selection_anchor = None;
        }
    }
    fn start_selection(&mut self) {
        if self.selection_anchor.is_none() {
            self.selection_anchor = Some((self.row, self.col));
        }
    }
    fn delete_selection_if_any(&mut self) -> bool {
        let Some(((sr, sc), (er, ec))) = self.selection_range() else {
            self.selection_anchor = None;
            return false;
        };
        self.delete_range_raw(sr, sc, er, ec);
        self.selection_anchor = None;
        true
    }
    fn insert_char_raw(&mut self, c: char) {
        if c.is_control() {
            return;
        }
        if self.row >= self.lines.len() {
            self.row = self.lines.len().saturating_sub(1);
        }
        let col = self.col.min(self.lines[self.row].len());
        self.col = col;
        self.lines[self.row].insert(self.col, c);
        self.col += 1;
    }
    fn newline_raw(&mut self) {
        let rest: Vec<char> = self.lines[self.row].split_off(self.col);
        self.lines.insert(self.row + 1, rest);
        self.row += 1;
        self.col = 0;
    }
    fn insert_str_raw(&mut self, s: &str) {
        let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
        for (i, part) in normalized.split('\n').enumerate() {
            if i > 0 {
                self.newline_raw();
            }
            for c in part.chars() {
                self.insert_char_raw(c);
            }
        }
    }
    fn insert_char(&mut self, c: char) {
        if c.is_control() {
            return;
        }
        self.record_undo();
        self.delete_selection_if_any();
        self.insert_char_raw(c);
    }
    fn insert_str(&mut self, s: &str) {
        let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
        self.record_undo();
        self.delete_selection_if_any();
        self.insert_str_raw(&normalized);
    }
    fn newline(&mut self) {
        self.record_undo();
        self.delete_selection_if_any();
        self.newline_raw();
    }
    fn backspace(&mut self) {
        if self.selection_range().is_some() {
            self.record_undo();
            self.delete_selection_if_any();
            return;
        }
        if self.col > 0 || self.row > 0 {
            self.record_undo();
            self.selection_anchor = None;
            if self.col > 0 {
                self.col -= 1;
                self.lines[self.row].remove(self.col);
            } else if self.row > 0 {
                let current = self.lines.remove(self.row);
                self.row -= 1;
                self.col = self.lines[self.row].len();
                self.lines[self.row].extend(current);
            }
        }
    }
    fn delete(&mut self) {
        if self.selection_range().is_some() {
            self.record_undo();
            self.delete_selection_if_any();
            return;
        }
        self.selection_anchor = None;
        if self.col < self.lines[self.row].len() || self.row + 1 < self.lines.len() {
            self.record_undo();
            if self.col < self.lines[self.row].len() {
                self.lines[self.row].remove(self.col);
            } else if self.row + 1 < self.lines.len() {
                let next = self.lines.remove(self.row + 1);
                self.lines[self.row].extend(next);
            }
        }
    }
    /// Delete an exclusive editor range `[start, end)` while clamping invalid
    /// positions, then place the cursor at the range start.
    fn delete_range_raw(
        &mut self,
        start_line: usize,
        start_col: usize,
        end_line: usize,
        end_col: usize,
    ) {
        if self.lines.is_empty() || start_line >= self.lines.len() {
            return;
        }
        let start_line = start_line.min(self.lines.len() - 1);
        let start_col = start_col.min(self.lines[start_line].len());
        let end_line = end_line.min(self.lines.len() - 1);
        if end_line < start_line {
            return;
        }
        let end_col = end_col.min(self.lines[end_line].len());
        if end_line == start_line {
            if start_col < end_col {
                self.lines[start_line].drain(start_col..end_col);
            }
            self.row = start_line;
            self.col = start_col;
            return;
        }
        let tail: Vec<char> = self.lines[end_line][end_col..].to_vec();
        self.lines[start_line].truncate(start_col);
        self.lines[start_line].extend(tail);
        self.lines.drain(start_line + 1..=end_line);
        self.row = start_line;
        self.col = start_col;
    }
    fn delete_range(
        &mut self,
        start_line: usize,
        start_col: usize,
        end_line: usize,
        end_col: usize,
    ) {
        self.record_undo();
        self.selection_anchor = None;
        self.delete_range_raw(start_line, start_col, end_line, end_col);
    }
    fn move_left(&mut self) {
        self.selection_anchor = None;
        self.move_left_raw();
    }
    fn move_left_raw(&mut self) {
        if self.col > 0 {
            self.col -= 1;
        } else if self.row > 0 {
            self.row -= 1;
            self.col = self.lines[self.row].len();
        }
    }
    fn move_right(&mut self) {
        self.selection_anchor = None;
        self.move_right_raw();
    }
    fn move_right_raw(&mut self) {
        if self.col < self.lines[self.row].len() {
            self.col += 1;
        } else if self.row + 1 < self.lines.len() {
            self.row += 1;
            self.col = 0;
        }
    }
    fn move_up(&mut self) {
        self.selection_anchor = None;
        self.move_up_raw();
    }
    fn move_up_raw(&mut self) {
        if self.row > 0 {
            self.row -= 1;
            self.col = self.col.min(self.lines[self.row].len());
        }
    }
    fn move_down(&mut self) {
        self.selection_anchor = None;
        self.move_down_raw();
    }
    fn move_down_raw(&mut self) {
        if self.row + 1 < self.lines.len() {
            self.row += 1;
            self.col = self.col.min(self.lines[self.row].len());
        }
    }
    fn word_left(&mut self) {
        self.selection_anchor = None;
        if self.col == 0 && self.row > 0 {
            self.row -= 1;
            self.col = self.lines[self.row].len();
            return;
        }
        let line = &self.lines[self.row];
        while self.col > 0 && line[self.col - 1].is_whitespace() {
            self.col -= 1;
        }
        while self.col > 0 && !line[self.col - 1].is_whitespace() {
            self.col -= 1;
        }
    }
    fn word_right(&mut self) {
        self.selection_anchor = None;
        let line_len = self.lines[self.row].len();
        if self.col >= line_len && self.row + 1 < self.lines.len() {
            self.row += 1;
            self.col = 0;
            return;
        }
        let line = &self.lines[self.row];
        if self.col < line_len && line[self.col].is_whitespace() {
            while self.col < line_len && line[self.col].is_whitespace() {
                self.col += 1;
            }
        } else {
            while self.col < line_len && !line[self.col].is_whitespace() {
                self.col += 1;
            }
            while self.col < line_len && line[self.col].is_whitespace() {
                self.col += 1;
            }
        }
    }
    fn home(&mut self) {
        self.selection_anchor = None;
        self.col = 0;
    }
    fn end(&mut self) {
        self.selection_anchor = None;
        self.col = self.lines[self.row].len();
    }
    fn shift_left(&mut self) {
        self.start_selection();
        self.move_left_raw();
        self.clear_selection_if_collapsed();
    }
    fn shift_right(&mut self) {
        self.start_selection();
        self.move_right_raw();
        self.clear_selection_if_collapsed();
    }
    fn shift_up(&mut self) {
        self.start_selection();
        self.move_up_raw();
        self.clear_selection_if_collapsed();
    }
    fn shift_down(&mut self) {
        self.start_selection();
        self.move_down_raw();
        self.clear_selection_if_collapsed();
    }
    fn shift_home(&mut self) {
        self.start_selection();
        self.col = 0;
        self.clear_selection_if_collapsed();
    }
    fn shift_end(&mut self) {
        self.start_selection();
        self.col = self.lines[self.row].len();
        self.clear_selection_if_collapsed();
    }
    fn take(&mut self) -> String {
        let text = self.text();
        if !text.trim().is_empty() {
            self.history.push(text.clone());
        }
        self.clear();
        text
    }
}

#[derive(Clone)]
struct SessionInputDraft {
    lines: Vec<Vec<char>>,
    row: usize,
    col: usize,
    pending_images: Vec<PendingImage>,
    pending_text_files: Vec<PendingTextFile>,
}

fn restore_editor_state(editor: &mut Editor, lines: Vec<Vec<char>>, row: usize, col: usize) {
    editor.lines = if lines.is_empty() {
        vec![Vec::new()]
    } else {
        lines
    };
    editor.row = row.min(editor.lines.len().saturating_sub(1));
    editor.col = col.min(editor.lines[editor.row].len());
    editor.history_pos = None;
    editor.history_draft = None;
    editor.selection_anchor = None;
    editor.undo_stack.clear();
    editor.redo_stack.clear();
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
struct SessionChoice {
    path: std::path::PathBuf,
    id: String,
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default, alias = "workspaceName")]
    workspace_name: Option<String>,
    #[serde(default, alias = "messageCount")]
    message_count: usize,
    #[serde(default, alias = "firstMessage")]
    first_message: String,
    #[serde(default, alias = "createdAt")]
    created: String,
    #[serde(default, alias = "isStreaming")]
    streaming: bool,
}

fn session_display_title(session: &SessionChoice) -> String {
    dipi_client::presentation::session_text::session_display_title(
        session.name.as_deref(),
        &session.first_message,
        &session.created,
    )
}

fn sidebar_session_hit_rows(title_line_idx: usize, body_h: usize) -> Vec<usize> {
    (0..SIDEBAR_SESSION_ITEM_HEIGHT)
        .map(|offset| title_line_idx + offset)
        .filter(|line_idx| *line_idx < body_h)
        .map(|line_idx| line_idx + 2)
        .collect()
}

fn unattached_center_lines(workspace_cwd: &str) -> Vec<(String, &'static str)> {
    let cwd = if workspace_cwd.is_empty() {
        String::new()
    } else {
        format!("cwd {}", display_cwd(workspace_cwd))
    };
    let new_line = if cwd.is_empty() {
        "Ctrl+N  New session".to_string()
    } else {
        format!("Ctrl+N  New session ({cwd})")
    };
    vec![
        (format!("dipi {}", env!("CARGO_PKG_VERSION")), CYAN),
        ("No session selected".to_string(), BOLD),
        (String::new(), ""),
        (new_line, CYAN),
        ("Ctrl+R  Resume latest session".to_string(), CYAN),
        ("Click a session in the sidebar to open it".to_string(), DIM),
    ]
}

fn session_choice_key(session: &SessionChoice) -> String {
    dipi_client::presentation::session_text::session_choice_key(&session.id, &session.path)
}

fn session_matches_filter(session: &SessionChoice, query: &str) -> bool {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|term| term.to_lowercase())
        .filter(|term| !term.is_empty())
        .collect();
    if terms.is_empty() {
        return true;
    }
    let haystack = format!(
        "{} {} {} {} {} {}",
        session_display_title(session),
        session.name.as_deref().unwrap_or(""),
        session.workspace_name.as_deref().unwrap_or(""),
        session.cwd,
        session.path.display(),
        session.id,
    )
    .to_lowercase();
    terms.iter().all(|term| haystack.contains(term))
}

fn streaming_spinner(frame: usize) -> &'static str {
    STREAMING_SPINNER_FRAMES[frame % STREAMING_SPINNER_FRAMES.len()]
}

/// Sidebar heading with the `Sessions` label on the left and a right-aligned
/// clickable `+` new-session button. Returns the styled row and the button's
/// inclusive 1-based column range within the sidebar.
fn render_sidebar_heading(width: usize, hovered: bool) -> (String, Option<(usize, usize)>) {
    if width == 0 {
        return (String::new(), None);
    }
    let right_pad = if width >= 5 {
        2
    } else if width > 2 {
        1
    } else {
        0
    };
    let button = if width >= 12 { " + " } else { "+" };
    let button_w = display_width(button);
    let left_w = width.saturating_sub(right_pad + button_w);
    let left = pad_display(" Sessions", left_w);
    let button_start = left_w + 1;
    let button_end = (left_w + button_w).min(width);
    let button_style = if hovered {
        format!("{SIDEBAR_HOVER_STYLE}{CYAN}")
    } else {
        CYAN.to_string()
    };
    let line = format!(
        "{BOLD}{left}{RESET}{button_style}{button}{RESET}{}",
        " ".repeat(right_pad)
    );
    (line, Some((button_start, button_end)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RightPanelRow {
    text: String,
    group: Option<RightPanelGroup>,
    dim: bool,
}

fn build_right_panel_rows(
    skills: &[ActiveSkillInfo],
    mcp: &[ActiveMcpInfo],
    skills_collapsed: bool,
    mcp_collapsed: bool,
) -> Vec<RightPanelRow> {
    let mut rows = Vec::new();
    rows.push(RightPanelRow {
        text: format!(
            "{} Skills ({})",
            if skills_collapsed { "▸" } else { "▾" },
            skills.len()
        ),
        group: Some(RightPanelGroup::Skills),
        dim: false,
    });
    if !skills_collapsed {
        if skills.is_empty() {
            rows.push(RightPanelRow {
                text: "  (none)".into(),
                group: None,
                dim: true,
            });
        } else {
            for skill in skills {
                rows.push(RightPanelRow {
                    text: format!("  • {}", skill.name),
                    group: None,
                    dim: false,
                });
            }
        }
    }
    rows.push(RightPanelRow {
        text: String::new(),
        group: None,
        dim: false,
    });
    rows.push(RightPanelRow {
        text: format!(
            "{} MCP ({})",
            if mcp_collapsed { "▸" } else { "▾" },
            mcp.len()
        ),
        group: Some(RightPanelGroup::Mcp),
        dim: false,
    });
    if !mcp_collapsed {
        if mcp.is_empty() {
            rows.push(RightPanelRow {
                text: "  (none)".into(),
                group: None,
                dim: true,
            });
        } else {
            for server in mcp {
                let tool_word = if server.tool_count == 1 {
                    "tool"
                } else {
                    "tools"
                };
                rows.push(RightPanelRow {
                    text: format!("  • {} ({} {})", server.name, server.tool_count, tool_word),
                    group: None,
                    dim: false,
                });
            }
        }
    }
    rows
}

#[allow(clippy::too_many_arguments)]
type RightPanelHitMap = HashMap<usize, (RightPanelGroup, usize, usize)>;

#[allow(clippy::too_many_arguments)]
fn render_right_panel_lines(
    skills: &[ActiveSkillInfo],
    mcp: &[ActiveMcpInfo],
    skills_collapsed: bool,
    mcp_collapsed: bool,
    scroll: &mut usize,
    hover_row: Option<usize>,
    panel_w: usize,
    body_h: usize,
    panel_start_col: usize,
    top_row: usize,
) -> (Vec<String>, RightPanelHitMap) {
    let mut lines = vec![" ".repeat(panel_w); body_h];
    let mut hits: RightPanelHitMap = HashMap::new();
    if panel_w == 0 || body_h == 0 {
        return (lines, hits);
    }
    let rows_data = build_right_panel_rows(skills, mcp, skills_collapsed, mcp_collapsed);
    let max_scroll = rows_data.len().saturating_sub(body_h);
    if *scroll > max_scroll {
        *scroll = max_scroll;
    }
    let left_pad = if panel_w >= 3 { 2 } else { 0 };
    let right_pad = if panel_w >= left_pad + 3 { 1 } else { 0 };
    let inner_w = panel_w.saturating_sub(left_pad + right_pad);
    if inner_w == 0 {
        return (lines, hits);
    }
    for (bi, line) in lines.iter_mut().enumerate().take(body_h) {
        let y = top_row + bi;
        let logical_idx = *scroll + bi;
        let Some(row) = rows_data.get(logical_idx) else {
            continue;
        };
        let trimmed = truncate_chars(&row.text, inner_w);
        let padded = pad_display(&trimmed, inner_w);
        if let Some(group) = row.group {
            let start_col = panel_start_col + left_pad;
            let end_col = panel_start_col + panel_w - right_pad - 1;
            hits.insert(y, (group, start_col, end_col));
        }
        let style = if row.group.is_some() {
            if hover_row == Some(y) {
                format!("{SIDEBAR_HOVER_STYLE}{BOLD}{CYAN}")
            } else {
                format!("{BOLD}{CYAN}")
            }
        } else if row.dim {
            DIM.to_string()
        } else {
            String::new()
        };
        let styled = if style.is_empty() {
            padded
        } else {
            format!("{style}{padded}{RESET}")
        };
        *line = format!(
            "{}{}{}",
            " ".repeat(left_pad),
            styled,
            " ".repeat(right_pad)
        );
    }
    (lines, hits)
}

fn sidebar_session_style(is_current: bool, unread: bool, hovered: bool) -> &'static str {
    if hovered {
        if is_current {
            SIDEBAR_CURRENT_HOVER_STYLE
        } else if unread {
            SIDEBAR_UNREAD_HOVER_STYLE
        } else {
            SIDEBAR_HOVER_STYLE
        }
    } else if is_current {
        REVERSE
    } else if unread {
        BOLD
    } else {
        ""
    }
}

fn sidebar_session_text(
    session: &SessionChoice,
    width: usize,
    is_current: bool,
    unread: bool,
    spinner: &str,
    hovered: bool,
) -> (String, &'static str) {
    let base_title = session_display_title(session);
    let title = if let Some(workspace) = session
        .workspace_name
        .as_deref()
        .map(str::trim)
        .filter(|workspace| !workspace.is_empty())
    {
        format!("{base_title} [{workspace}]")
    } else {
        base_title
    };
    let marker = if is_current { "●" } else { "○" };
    let mut flags = String::new();
    if session.streaming {
        flags.push_str(spinner);
    }
    if unread {
        if !flags.is_empty() {
            flags.push(' ');
        }
        flags.push('•');
    }
    let prefix = format!(" {marker} ");
    let prefix_width = display_width(&prefix);
    let flag_width = display_width(&flags);
    let flag_gap = if flags.is_empty() {
        0
    } else {
        SIDEBAR_FLAG_GAP
    };
    let min_right = prefix_width + flag_gap + flag_width;
    // Keep the status icons right-aligned with breathing room before the sidebar
    // divider; shrink the margin only on very narrow sidebars.
    let right_padding = if width >= min_right + 1 + SIDEBAR_RIGHT_PADDING {
        SIDEBAR_RIGHT_PADDING
    } else if width > min_right + 1 {
        1
    } else {
        0
    };
    let flags_end = width.saturating_sub(right_padding);
    let max_title = flags_end.saturating_sub(prefix_width + flag_gap + flag_width);
    let title = truncate_chars(&title, max_title);
    let left_width = prefix_width + display_width(&title);
    let gap = flags_end.saturating_sub(left_width + flag_width);
    let mut text = String::new();
    text.push_str(&prefix);
    text.push_str(&title);
    text.push_str(&" ".repeat(gap));
    text.push_str(&flags);
    text.push_str(&" ".repeat(right_padding));
    let text = pad_display(&text, width);
    (text, sidebar_session_style(is_current, unread, hovered))
}

/// Spinner color for a sidebar row. Normally use the footer scanner's active
/// foreground amber (`38;5;226`). When the row itself uses reverse video (the
/// current session), reverse swaps foreground/background, so set the background
/// to a warmer trail amber (`48;5;172`) to keep the dots amber instead of
/// producing a yellow block with dark dots.
fn sidebar_spinner_style(base_style: &str) -> &'static str {
    if base_style == REVERSE || base_style == SIDEBAR_CURRENT_HOVER_STYLE {
        "\x1b[48;5;172m"
    } else {
        ACTIVITY_TRAIL_STYLES[0]
    }
}

/// Apply the row style while overriding only the streaming spinner's color with
/// the footer scanner palette. Glyphs and rotation are unchanged.
fn styled_sidebar_session_text(text: &str, base_style: &str, spinner: &str) -> String {
    let Some(idx) = text.rfind(spinner) else {
        return format!("{base_style}{text}{RESET}");
    };
    let spinner_style = sidebar_spinner_style(base_style);
    let before = &text[..idx];
    let after = &text[idx + spinner.len()..];
    format!("{base_style}{before}{spinner_style}{spinner}{RESET}{base_style}{after}{RESET}")
}

fn observe_session_unread(
    sessions: &[SessionChoice],
    current_id: &str,
    current_file: &str,
    unread: &mut HashSet<String>,
    seen_counts: &mut HashMap<String, usize>,
    seen_streaming: &mut HashMap<String, bool>,
) -> bool {
    let mut changed = false;
    let mut present = HashSet::new();
    for session in sessions {
        let key = session_choice_key(session);
        present.insert(key.clone());
        let is_current = (!current_id.is_empty() && session.id == current_id)
            || (!current_file.is_empty() && session.path.to_string_lossy() == current_file);
        let previous = seen_counts.get(&key).copied();
        let was_streaming = seen_streaming.get(&key).copied().unwrap_or(false);
        // Only mark unread when the non-current session is no longer streaming
        // and either just finished a streaming turn or gained messages while idle.
        // Message-count growth during streaming is internal turn progress and
        // must not show the unread dot prematurely.
        if let Some(previous) = previous
            && !is_current
            && !session.streaming
            && (was_streaming || session.message_count > previous)
            && unread.insert(key.clone())
        {
            changed = true;
        }
        let seen_count = previous.map_or(session.message_count, |p| p.max(session.message_count));
        seen_counts.insert(key.clone(), seen_count);
        seen_streaming.insert(key.clone(), session.streaming);
        if is_current && unread.remove(&key) {
            changed = true;
        }
    }
    let before_unread = unread.len();
    unread.retain(|key| present.contains(key));
    if unread.len() != before_unread {
        changed = true;
    }
    seen_counts.retain(|key, _| present.contains(key));
    seen_streaming.retain(|key, _| present.contains(key));
    changed
}

/// Pick the most recently active other session to activate after deleting the
/// current one. `list_sessions` returns sessions newest-first by activity.
fn next_active_session_after_delete(
    sessions: &[SessionChoice],
    current_id: &str,
    current_file: &str,
) -> Option<SessionChoice> {
    sessions
        .iter()
        .find(|session| {
            let is_current = (!current_id.is_empty() && session.id == current_id)
                || (!current_file.is_empty() && session.path.to_string_lossy() == current_file);
            !is_current
        })
        .cloned()
}

fn sidebar_maps_from_state(state: &TuiState) -> (HashSet<String>, HashMap<String, usize>) {
    let unread = state
        .sessions
        .iter()
        .filter(|(_, state)| state.unread)
        .map(|(key, _)| key.clone())
        .collect();
    let seen_counts = state
        .sessions
        .iter()
        .map(|(key, state)| (key.clone(), state.seen_messages))
        .collect();
    (unread, seen_counts)
}

/// Mirror sidebar sessions into the client-local persisted read state.
/// Current sessions advance their seen cursor; non-current sessions keep their
/// last seen cursor and mirror the in-memory unread flag. Missing entries are
/// baselined as read (matching the first-open behavior).
fn sync_tui_state_with_sessions(
    state: &mut TuiState,
    sessions: &[SessionChoice],
    current_id: &str,
    current_file: &str,
    unread: &HashSet<String>,
) -> bool {
    let mut changed = false;
    let mut present = BTreeSet::new();
    for session in sessions {
        let key = session_choice_key(session);
        present.insert(key.clone());
        let is_current = (!current_id.is_empty() && session.id == current_id)
            || (!current_file.is_empty() && session.path.to_string_lossy() == current_file);
        let key_unread = unread.contains(&key);
        if is_current {
            let entry = state.sessions.entry(key).or_default();
            if entry.seen_messages != session.message_count || entry.unread {
                entry.seen_messages = session.message_count;
                entry.unread = false;
                changed = true;
            }
        } else if let Some(entry) = state.sessions.get_mut(&key) {
            // Rebaseline if a session was compacted/rewritten downward.
            if session.message_count < entry.seen_messages {
                entry.seen_messages = session.message_count;
                changed = true;
            }
            if entry.unread != key_unread {
                entry.unread = key_unread;
                changed = true;
            }
        } else {
            state.sessions.insert(
                key,
                TuiSessionState {
                    seen_messages: session.message_count,
                    unread: key_unread,
                },
            );
            changed = true;
        }
    }
    let before = state.sessions.len();
    state.sessions.retain(|key, _| present.contains(key));
    if state.sessions.len() != before {
        changed = true;
    }
    changed
}

fn toggle_visible_fold_overrides(
    visible_blocks: &HashSet<usize>,
    visible_tools: &HashSet<usize>,
    visible_thinking: &HashSet<usize>,
    default_expanded: bool,
    fold_overrides: &mut HashMap<usize, bool>,
    tool_overrides: &mut HashMap<usize, bool>,
    thinking_overrides: &mut HashMap<usize, bool>,
) -> Option<bool> {
    let mut states = Vec::new();
    for block_id in visible_blocks {
        states.push(
            fold_overrides
                .get(block_id)
                .copied()
                .unwrap_or(default_expanded),
        );
    }
    for key in visible_tools {
        states.push(tool_overrides.get(key).copied().unwrap_or(false));
    }
    for key in visible_thinking {
        states.push(thinking_overrides.get(key).copied().unwrap_or(false));
    }
    if states.is_empty() {
        return None;
    }
    let target = !states.iter().all(|expanded| *expanded);
    for block_id in visible_blocks {
        fold_overrides.insert(*block_id, target);
    }
    for key in visible_tools {
        tool_overrides.insert(*key, target);
    }
    for key in visible_thinking {
        thinking_overrides.insert(*key, target);
    }
    Some(target)
}

#[derive(Debug, Clone)]
enum SidebarAction {
    SwitchSession(PathBuf),
    NewSession,
    ResumeRecent,
}

#[derive(Debug, Clone)]
struct QuestionModal {
    question_id: String,
    question: String,
    options: Vec<String>,
    selected: usize,
    input_mode: bool,
    input: String,
}

#[derive(Debug, Clone)]
struct DeleteConfirmModal {
    path: PathBuf,
    label: String,
    selected: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PromptDelivery {
    Normal,
    Steer,
    Queue,
}

impl PromptDelivery {
    fn send_mode(self) -> &'static str {
        match self {
            PromptDelivery::Normal => "auto",
            PromptDelivery::Steer => "steer",
            PromptDelivery::Queue => "follow_up",
        }
    }
}

fn prompt_delivery_for(streaming: bool, as_queue: bool) -> PromptDelivery {
    if !streaming {
        PromptDelivery::Normal
    } else if as_queue {
        PromptDelivery::Queue
    } else {
        PromptDelivery::Steer
    }
}

fn prompt_request_payload(
    message: String,
    images: Vec<serde_json::Value>,
    mode: &str,
) -> serde_json::Value {
    json!({
        "message": message,
        "images": images,
        "mode": mode,
    })
}

#[derive(Debug, Clone)]
struct QuestionAction {
    question_id: String,
    answer: Option<String>,
    cancelled: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
struct ActiveSkillInfo {
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
struct ActiveMcpInfo {
    #[serde(default)]
    name: String,
    #[serde(default, alias = "toolCount")]
    tool_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RightPanelGroup {
    Skills,
    Mcp,
}

struct TuiApp {
    backend: SessionBackend,
    agent_dir: PathBuf,
    entries: Vec<Entry>,
    editor: Editor,
    scroll_from_bottom: usize,
    follow_bottom: bool,
    scroll_pin_top: Option<usize>,
    last_view_top: usize,
    /// (terminal row, terminal column) of the bottom-right jump-to-latest icon.
    bottom_button_hit: Option<(usize, usize, usize)>,
    current_assistant: Option<usize>,
    streaming: bool,
    details_expanded: bool,
    status_message: String,
    session_choices: Vec<SessionChoice>,
    should_quit: bool,
    dirty: bool,
    animation_frame: usize,
    pending_slash: Option<String>,
    current_model_label: String,
    current_thinking: String,
    current_session_label: String,
    current_session_id: String,
    current_session_file: String,
    session_input_drafts: HashMap<String, SessionInputDraft>,
    context_usage: ContextUsage,
    context_dirty: bool,
    sidebar_sessions: Vec<SessionChoice>,
    unread_sessions: HashSet<String>,
    tui_state: TuiState,
    sidebar_seen_counts: HashMap<String, usize>,
    sidebar_seen_streaming: HashMap<String, bool>,
    workspace_cwd: String,
    session_scroll: usize,
    sidebar_dirty: bool,
    /// (terminal row, inclusive start col, inclusive end col) of the `+` button.
    new_session_hit: Option<(usize, usize, usize)>,
    hover_new_session: bool,
    pending_action: Option<SidebarAction>,
    pending_images: Vec<PendingImage>,
    pending_text_files: Vec<PendingTextFile>,
    command_items: Vec<AutocompleteItem>,
    workspace_dirs: Vec<String>,
    workspace_files: Vec<String>,
    autocomplete_items: Vec<AutocompleteItem>,
    autocomplete_selected: usize,
    autocomplete_kind: AutocompleteKind,
    autocomplete_start: usize,
    autocomplete_hit_rows: HashMap<usize, usize>,
    session_hit_rows: HashMap<usize, PathBuf>,
    transcript_dirty: bool,
    cached_rendered: Vec<RenderedLine>,
    cached_fold_lines: HashMap<usize, usize>,
    cached_tool_fold_lines: HashMap<usize, usize>,
    cached_thinking_fold_lines: HashMap<usize, usize>,
    cached_prompt_fold_lines: HashMap<usize, usize>,
    cached_fold_blocks: Vec<FoldBlockInfo>,
    cached_child_folds: Vec<ChildFoldInfo>,
    cached_width: usize,
    cached_expanded: bool,
    cached_activity_status: Option<ActivityKind>,
    fold_overrides: HashMap<usize, bool>,
    tool_overrides: HashMap<usize, bool>,
    thinking_overrides: HashMap<usize, bool>,
    prompt_overrides: HashMap<usize, bool>,
    fold_hit_rows: HashMap<usize, usize>,
    tool_fold_hit_rows: HashMap<usize, usize>,
    thinking_fold_hit_rows: HashMap<usize, usize>,
    prompt_fold_hit_rows: HashMap<usize, usize>,
    selection: Option<TextSelection>,
    pending_clipboard_escape: Option<String>,
    notifications: Vec<Notification>,
    pending_prompts: Vec<PendingPrompt>,
    pending_cancel_hit_rows: HashMap<usize, (usize, usize, usize)>,
    prev_frame: Vec<String>,
    prev_cursor: Option<(usize, usize)>,
    last_size: (usize, usize),
    layout_prefs: TuiLayoutPrefs,
    resize_drag: Option<ResizeHandle>,
    scrollbar_drag: Option<ScrollbarDrag>,
    hover_scrollbar: bool,
    question_modal: Option<QuestionModal>,
    question_hit_rows: HashMap<usize, usize>,
    pending_question_answer: Option<QuestionAction>,
    delete_confirm_modal: Option<DeleteConfirmModal>,
    delete_confirm_hit_rows: Vec<(usize, usize, usize, usize)>,
    pending_delete_session: Option<PathBuf>,
    hover_divider: Option<HoverDivider>,
    hover_sidebar_row: Option<usize>,
    sidebar_focused: bool,
    sidebar_keyboard_index: usize,
    sidebar_filter: String,
    last_copy_prefix_ends: Vec<usize>,
    last_copy_content_ends: Vec<usize>,
    last_copy_join_previous: Vec<bool>,
    last_copy_skip: Vec<bool>,
    last_copy_skip_ranges: Vec<Option<(usize, usize)>>,
    last_copy_sources: Vec<Option<LineSource>>,
    editor_row_geometries: Vec<EditorRowGeometry>,
    compaction_status: Option<CompactionStatus>,
    compaction_status_dirty: bool,
    active_skills: Vec<ActiveSkillInfo>,
    active_mcp: Vec<ActiveMcpInfo>,
    right_panel_skills_collapsed: bool,
    right_panel_mcp_collapsed: bool,
    right_panel_scroll: usize,
    right_panel_hit_rows: HashMap<usize, (RightPanelGroup, usize, usize)>,
    hover_right_panel_row: Option<usize>,
    connection_lost: bool,
    pending_reconnect: bool,
    reconnect_attempt: u32,
    next_reconnect_at: Option<std::time::Instant>,
    reconnect_in_flight: bool,
    connection_lost_message: String,
    rename_target: Option<PathBuf>,
    search_query: String,
    search_case_sensitive: bool,
    search_matches: Vec<SearchMatch>,
    search_current: Option<usize>,
    search_dirty: bool,
    pending_scroll_to_line: Option<usize>,
    keyboard_selecting: bool,
    transcript_screen_rows: (usize, usize),
    terminal_caps: TerminalCapabilities,
    clipboard_command: Option<String>,
    view: SessionViewModel,
    view_entry_indices: HashMap<String, usize>,
    optimistic_pending: Vec<(String, String)>,
    needs_snapshot: bool,
    out_tx: Option<mpsc::UnboundedSender<TuiMsg>>,
    bg_seq: u64,
    bg_context: HashMap<String, String>,
    bg_session: HashMap<String, String>,
}

impl TuiApp {
    fn new(backend: SessionBackend, startup_cwd: PathBuf, agent_dir: PathBuf) -> Self {
        let tui_state = load_tui_state_in(&agent_dir);
        let layout_prefs = tui_state.layout.clone();
        let (unread_sessions, sidebar_seen_counts) = sidebar_maps_from_state(&tui_state);
        Self {
            backend,
            agent_dir,
            entries: Vec::new(),
            editor: Editor::new(),
            scroll_from_bottom: 0,
            follow_bottom: true,
            scroll_pin_top: None,
            last_view_top: 0,
            bottom_button_hit: None,
            current_assistant: None,
            streaming: false,
            details_expanded: false,
            status_message: String::new(),
            session_choices: Vec::new(),
            should_quit: false,
            dirty: true,
            animation_frame: 0,
            pending_slash: None,
            current_model_label: String::new(),
            current_thinking: "off".into(),
            current_session_label: String::new(),
            current_session_id: String::new(),
            current_session_file: String::new(),
            session_input_drafts: HashMap::new(),
            context_usage: ContextUsage::default(),
            context_dirty: false,
            sidebar_sessions: Vec::new(),
            unread_sessions,
            tui_state,
            sidebar_seen_counts,
            sidebar_seen_streaming: HashMap::new(),
            workspace_cwd: startup_cwd.to_string_lossy().into_owned(),
            session_scroll: 0,
            sidebar_dirty: true,
            new_session_hit: None,
            hover_new_session: false,
            pending_action: None,
            pending_images: Vec::new(),
            pending_text_files: Vec::new(),
            command_items: builtin_commands(),
            workspace_dirs: Vec::new(),
            workspace_files: Vec::new(),
            autocomplete_items: Vec::new(),
            autocomplete_selected: 0,
            autocomplete_kind: AutocompleteKind::Slash,
            autocomplete_start: 0,
            autocomplete_hit_rows: HashMap::new(),
            session_hit_rows: HashMap::new(),
            transcript_dirty: true,
            cached_rendered: Vec::new(),
            cached_fold_lines: HashMap::new(),
            cached_tool_fold_lines: HashMap::new(),
            cached_thinking_fold_lines: HashMap::new(),
            cached_prompt_fold_lines: HashMap::new(),
            cached_fold_blocks: Vec::new(),
            cached_child_folds: Vec::new(),
            cached_width: 0,
            cached_expanded: false,
            cached_activity_status: None,
            fold_overrides: HashMap::new(),
            tool_overrides: HashMap::new(),
            thinking_overrides: HashMap::new(),
            prompt_overrides: HashMap::new(),
            fold_hit_rows: HashMap::new(),
            tool_fold_hit_rows: HashMap::new(),
            thinking_fold_hit_rows: HashMap::new(),
            prompt_fold_hit_rows: HashMap::new(),
            selection: None,
            pending_clipboard_escape: None,
            notifications: Vec::new(),
            pending_prompts: Vec::new(),
            pending_cancel_hit_rows: HashMap::new(),
            prev_frame: Vec::new(),
            prev_cursor: None,
            last_size: (0, 0),
            layout_prefs,
            resize_drag: None,
            scrollbar_drag: None,
            hover_scrollbar: false,
            question_modal: None,
            question_hit_rows: HashMap::new(),
            pending_question_answer: None,
            delete_confirm_modal: None,
            delete_confirm_hit_rows: Vec::new(),
            pending_delete_session: None,
            hover_divider: None,
            hover_sidebar_row: None,
            sidebar_focused: false,
            sidebar_keyboard_index: 0,
            sidebar_filter: String::new(),
            last_copy_prefix_ends: Vec::new(),
            last_copy_content_ends: Vec::new(),
            last_copy_join_previous: Vec::new(),
            last_copy_skip: Vec::new(),
            last_copy_skip_ranges: Vec::new(),
            last_copy_sources: Vec::new(),
            editor_row_geometries: Vec::new(),
            compaction_status: None,
            compaction_status_dirty: false,
            active_skills: Vec::new(),
            active_mcp: Vec::new(),
            right_panel_skills_collapsed: false,
            right_panel_mcp_collapsed: false,
            right_panel_scroll: 0,
            right_panel_hit_rows: HashMap::new(),
            hover_right_panel_row: None,
            connection_lost: false,
            pending_reconnect: false,
            reconnect_attempt: 0,
            next_reconnect_at: None,
            reconnect_in_flight: false,
            connection_lost_message: String::new(),
            rename_target: None,
            search_query: String::new(),
            search_case_sensitive: false,
            search_matches: Vec::new(),
            search_current: None,
            search_dirty: false,
            pending_scroll_to_line: None,
            keyboard_selecting: false,
            transcript_screen_rows: (2, 2),
            terminal_caps: TerminalCapabilities::full(),
            clipboard_command: None,
            view: SessionViewModel::new(""),
            view_entry_indices: HashMap::new(),
            optimistic_pending: Vec::new(),
            needs_snapshot: false,
            out_tx: None,
            bg_seq: 0,
            bg_context: HashMap::new(),
            bg_session: HashMap::new(),
        }
    }

    fn has_session(&self) -> bool {
        !self.current_session_id.is_empty() || !self.current_session_file.is_empty()
    }

    fn any_sidebar_streaming(&self) -> bool {
        self.sidebar_sessions
            .iter()
            .any(|session| session.streaming)
    }

    fn layout_widths(&self, cols: usize) -> (usize, usize) {
        layout_widths_with(cols, &self.layout_prefs)
    }

    fn jump_to_bottom(&mut self) {
        self.follow_bottom = true;
        self.scroll_pin_top = None;
        self.scroll_from_bottom = 0;
        self.dirty = true;
    }

    fn input_footer_content(&self) -> InputFooterContent {
        let cwd = display_cwd(&self.workspace_cwd);
        let cwd = if cwd.trim().is_empty() {
            "-".to_string()
        } else {
            cwd
        };
        let model = if self.current_model_label.trim().is_empty() {
            "-".to_string()
        } else {
            self.current_model_label.clone()
        };
        let thinking = if self.current_thinking.trim().is_empty() {
            "off".to_string()
        } else {
            self.current_thinking.clone()
        };
        let context_full = self
            .context_usage
            .header_label()
            .unwrap_or_else(|| "ctx -".to_string());
        let context_compact = self
            .context_usage
            .compact_label()
            .unwrap_or_else(|| "ctx -".to_string());
        let context_known = self.context_usage.tokens != 0 || self.context_usage.window != 0;
        let context_style = context_usage_style(self.context_usage.percent, context_known);
        InputFooterContent {
            cwd,
            status: self.cached_activity_status.unwrap_or(ActivityKind::Idle),
            model,
            thinking,
            context_full,
            context_compact,
            context_style,
        }
    }

    fn input_footer_rows_now(&self, main_w: usize) -> usize {
        input_footer_block_rows(main_w, &self.input_footer_content())
    }

    fn pending_prompt_rows_now(&self, main_w: usize) -> usize {
        pending_prompt_block_height(&self.pending_prompts, main_w)
            + self.attachment_preview_block(main_w).len()
    }

    fn editor_rows_now(&self, main_w: usize, rows: usize) -> usize {
        let footer_rows = self.input_footer_rows_now(main_w);
        let pending_rows = self.pending_prompt_rows_now(main_w);
        let visuals = wrap_editor_lines(&self.editor.lines, editor_content_width(main_w));
        editor_visible_rows(
            visuals.len(),
            self.layout_prefs.input_rows,
            rows.saturating_sub(footer_rows.saturating_add(pending_rows)),
        )
    }

    fn transcript_view_height_now(&self, main_w: usize, rows: usize) -> usize {
        let editor_rows = self.editor_rows_now(main_w, rows);
        let footer_rows = self.input_footer_rows_now(main_w);
        let pending_rows = self.pending_prompt_rows_now(main_w);
        transcript_height_for(rows, editor_rows, footer_rows, pending_rows)
    }

    fn divider_hit_at(&self, x: usize, y: usize, cols: usize, rows: usize) -> Option<ResizeHandle> {
        let (_, main_w) = self.layout_widths(cols);
        let editor_rows = self.editor_rows_now(main_w, rows);
        let footer_rows = self.input_footer_rows_now(main_w);
        let pending_rows = self.pending_prompt_rows_now(main_w);
        divider_hit_at(
            x,
            y,
            cols,
            rows,
            editor_rows,
            footer_rows,
            pending_rows,
            &self.layout_prefs,
        )
    }

    fn update_hover(&mut self, x: usize, y: usize) {
        let (cols, rows) = terminal_size();
        let cols = cols.max(20);
        let rows = rows.max(1);
        let x = x.clamp(1, cols);
        let y = y.clamp(1, rows);
        let new_hover = if self.question_modal.is_some()
            || self.delete_confirm_modal.is_some()
            || self.resize_drag.is_some()
        {
            self.hover_divider
        } else {
            self.divider_hit_at(x, y, cols, rows)
                .map(|handle| HoverDivider { handle, x, y })
        };
        let new_sidebar_row = if self.question_modal.is_some()
            || self.delete_confirm_modal.is_some()
            || self.resize_drag.is_some()
            || new_hover.is_some()
        {
            None
        } else {
            let (sidebar_w, _) = self.layout_widths(cols);
            (sidebar_w > 0 && x <= sidebar_w + 1 && self.session_hit_rows.contains_key(&y))
                .then_some(y)
        };
        let new_hover_new_session = if self.question_modal.is_some()
            || self.delete_confirm_modal.is_some()
            || self.resize_drag.is_some()
            || new_hover.is_some()
            || new_sidebar_row.is_some()
        {
            false
        } else {
            self.new_session_hit
                .is_some_and(|(row, start, end)| y == row && x >= start && x <= end)
        };
        let new_scrollbar_hover = if self.scrollbar_drag.is_some() {
            true
        } else if self.question_modal.is_some()
            || self.delete_confirm_modal.is_some()
            || self.resize_drag.is_some()
            || new_hover.is_some()
            || new_sidebar_row.is_some()
        {
            false
        } else {
            self.scrollbar_hit_at(x, y, cols, rows).is_some()
        };
        let new_right_panel_hover = if self.question_modal.is_some()
            || self.delete_confirm_modal.is_some()
            || self.resize_drag.is_some()
            || new_hover.is_some()
        {
            None
        } else {
            self.right_panel_hit_at(x, y).map(|_| y)
        };
        if new_hover != self.hover_divider
            || new_sidebar_row != self.hover_sidebar_row
            || new_hover_new_session != self.hover_new_session
            || new_scrollbar_hover != self.hover_scrollbar
            || new_right_panel_hover != self.hover_right_panel_row
        {
            self.hover_divider = new_hover;
            self.hover_sidebar_row = new_sidebar_row;
            self.hover_new_session = new_hover_new_session;
            self.hover_scrollbar = new_scrollbar_hover;
            self.hover_right_panel_row = new_right_panel_hover;
            self.dirty = true;
        }
    }

    fn scrollbar_hit_at(
        &self,
        x: usize,
        y: usize,
        cols: usize,
        rows: usize,
    ) -> Option<(ScrollbarGeometry, usize)> {
        if !self.has_session()
            || self.question_modal.is_some()
            || self.delete_confirm_modal.is_some()
        {
            return None;
        }
        let (sidebar_w, main_w) = self.layout_widths(cols);
        let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
        if x != main_x + main_w {
            return None;
        }
        let transcript_h = self.transcript_view_height_now(main_w, rows);
        if transcript_h == 0 || y < 2 || y >= transcript_h + 2 {
            return None;
        }
        let local = y - 2;
        let (autocomplete_visible, autocomplete_offset) =
            autocomplete_overlay_geometry(transcript_h, self.autocomplete_items.len());
        if autocomplete_visible > 0
            && local >= autocomplete_offset
            && local < autocomplete_offset + autocomplete_visible
        {
            return None;
        }
        let len = self.cached_rendered.len();
        let max_top = len.saturating_sub(transcript_h);
        let top = if self.follow_bottom {
            max_top
        } else {
            self.scroll_pin_top
                .unwrap_or(self.last_view_top)
                .min(max_top)
        };
        let geometry = scrollbar_geometry(len, transcript_h, top)?;
        Some((geometry, local))
    }

    fn set_scroll_top_from_scrollbar(&mut self, top: usize, cols: usize, rows: usize) {
        let (_, main_w) = self.layout_widths(cols);
        let transcript_h = self.transcript_view_height_now(main_w, rows);
        let len = self.cached_rendered.len();
        let max_top = len.saturating_sub(transcript_h);
        if top >= max_top {
            self.jump_to_bottom();
            self.last_view_top = max_top;
            return;
        }
        self.follow_bottom = false;
        self.scroll_pin_top = Some(top);
        self.scroll_from_bottom = scroll_offset_for_pinned_top(len, transcript_h, top);
        self.last_view_top = top;
        self.dirty = true;
    }

    fn update_scrollbar_drag(&mut self, y: usize, cols: usize, rows: usize) -> bool {
        let Some(drag) = self.scrollbar_drag else {
            return false;
        };
        let (_, main_w) = self.layout_widths(cols);
        let transcript_h = self.transcript_view_height_now(main_w, rows);
        if transcript_h == 0 {
            return false;
        }
        let len = self.cached_rendered.len();
        let max_top = len.saturating_sub(transcript_h);
        let top = if self.follow_bottom {
            max_top
        } else {
            self.scroll_pin_top
                .unwrap_or(self.last_view_top)
                .min(max_top)
        };
        let Some(geometry) = scrollbar_geometry(len, transcript_h, top) else {
            return false;
        };
        let local = y.saturating_sub(2).min(transcript_h.saturating_sub(1));
        let new_top = scrollbar_top_for_pointer(&geometry, local, drag.grab_offset);
        self.set_scroll_top_from_scrollbar(new_top, cols, rows);
        true
    }

    fn start_scrollbar_drag(&mut self, x: usize, y: usize, cols: usize, rows: usize) -> bool {
        let Some((geometry, local)) = self.scrollbar_hit_at(x, y, cols, rows) else {
            return false;
        };
        let on_thumb = local >= geometry.thumb_top
            && local < geometry.thumb_top.saturating_add(geometry.thumb_height);
        let grab_offset = if on_thumb {
            local - geometry.thumb_top
        } else {
            geometry.thumb_height / 2
        };
        self.selection = None;
        self.resize_drag = None;
        self.hover_divider = None;
        self.hover_sidebar_row = None;
        self.scrollbar_drag = Some(ScrollbarDrag { grab_offset });
        self.hover_scrollbar = true;
        if !on_thumb {
            self.update_scrollbar_drag(y, cols, rows);
        }
        self.dirty = true;
        true
    }

    fn scroll_transcript(&mut self, delta: isize) {
        let (cols, rows) = terminal_size();
        let cols = cols.max(20);
        let rows = rows.max(1);
        let (_, main_w) = self.layout_widths(cols);
        let transcript_h = self.transcript_view_height_now(main_w, rows);
        let len = self.cached_rendered.len();
        let max_top = len.saturating_sub(transcript_h);
        let current_top = if self.follow_bottom {
            self.last_view_top.min(max_top)
        } else {
            self.scroll_pin_top
                .unwrap_or(self.last_view_top)
                .min(max_top)
        };
        let new_top = if delta < 0 {
            current_top.saturating_sub((-delta) as usize)
        } else {
            current_top.saturating_add(delta as usize)
        };
        if delta > 0 && new_top >= max_top {
            self.jump_to_bottom();
            return;
        }
        self.follow_bottom = false;
        let pinned = new_top.min(max_top);
        self.scroll_pin_top = Some(pinned);
        self.scroll_from_bottom = scroll_offset_for_pinned_top(len, transcript_h, pinned);
        self.dirty = true;
    }

    fn apply_resize_drag(
        &mut self,
        handle: ResizeHandle,
        x: usize,
        y: usize,
        cols: usize,
        rows: usize,
    ) {
        match handle {
            ResizeHandle::Sidebar => {
                let max = SIDEBAR_MAX_WIDTH.min(cols.saturating_sub(3).max(1));
                let min = SIDEBAR_MIN_WIDTH.min(max);
                let desired = x.saturating_sub(1).clamp(min, max);
                self.layout_prefs.sidebar_width = Some(desired);
            }
            ResizeHandle::Right => {
                let desired = cols.saturating_sub(x.saturating_sub(1)).max(1);
                self.layout_prefs.right_width = Some(desired);
            }
            ResizeHandle::Input => {
                let (_, main_w) = self.layout_widths(cols);
                let footer_rows = self.input_footer_rows_now(main_w);
                let pending_rows = self.pending_prompt_rows_now(main_w);
                self.layout_prefs.input_rows =
                    Some(input_rows_from_drag_y(y, rows, footer_rows, pending_rows));
            }
        }
        let metrics = layout_metrics(cols, &self.layout_prefs);
        let (_, main_w) = (metrics.sidebar_w, metrics.main_w);
        let editor_rows = self.editor_rows_now(main_w, rows);
        self.status_message = match handle {
            ResizeHandle::Input => format!("Layout: input box {editor_rows} rows"),
            _ => format!(
                "Layout: sidebar {} cols · right panel {} cols",
                metrics.sidebar_w, metrics.right_w
            ),
        };
        self.transcript_dirty = true;
        self.dirty = true;
    }

    #[cfg(test)]
    async fn request(&self, command: &str, args: Value) -> Result<Value, String> {
        self.backend.request(command, args).await
    }

    fn apply_model_value(&mut self, model: &Value) {
        let provider = model.get("provider").and_then(Value::as_str).unwrap_or("");
        let model_id = model.get("id").and_then(Value::as_str).unwrap_or("");
        let model_name = model.get("name").and_then(Value::as_str);
        if let Some(label) = model_display_label(provider, model_id, model_name)
            && self.current_model_label != label
        {
            self.current_model_label = label;
            self.dirty = true;
        }
    }

    fn apply_view_model_meta(&mut self) {
        if let Some(model) = self.view.meta.model.clone() {
            self.apply_model_value(&model);
        }
        if let Some(level) = self.view.meta.thinking_level.clone() {
            let level = level.trim();
            if !level.is_empty() && self.current_thinking != level {
                self.current_thinking = level.to_string();
                self.dirty = true;
            }
        }
    }

    fn apply_state_value(&mut self, state: &Value) {
        let provider = state
            .get("model")
            .and_then(|m| m.get("provider"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let model_id = state
            .get("model")
            .and_then(|m| m.get("id"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let model_name = state
            .get("model")
            .and_then(|m| m.get("name"))
            .and_then(|v| v.as_str());
        let thinking = state
            .get("thinkingLevel")
            .and_then(|v| v.as_str())
            .unwrap_or("off");
        let name = state
            .get("sessionName")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let id = state
            .get("sessionId")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        self.current_session_id = id.to_string();
        self.current_session_file = state
            .get("sessionFile")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if let Some(label) = model_display_label(provider, model_id, model_name) {
            self.current_model_label = label;
        }
        self.current_thinking = thinking.to_string();
        if let Some(cwd) = state.get("cwd").and_then(|v| v.as_str())
            && !cwd.trim().is_empty()
            && self.workspace_cwd != cwd
        {
            self.workspace_cwd = cwd.to_string();
            self.dirty = true;
        }
        let created = state
            .get("sessionCreated")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        self.current_session_label = match name {
            Some(n) => n,
            None => dipi_core::session::default_session_title(created),
        };
        let active_skills: Vec<ActiveSkillInfo> = state
            .get("activeSkills")
            .cloned()
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default();
        let active_mcp: Vec<ActiveMcpInfo> = state
            .get("activeMcp")
            .cloned()
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default();
        if active_skills != self.active_skills || active_mcp != self.active_mcp {
            self.active_skills = active_skills;
            self.active_mcp = active_mcp;
            self.right_panel_scroll = 0;
            self.dirty = true;
        }
        if let Some(compaction) = state.get("compaction").cloned()
            && let Ok(Some(status)) = serde_json::from_value::<Option<CompactionStatus>>(compaction)
        {
            self.apply_compaction_status(&status);
        }
    }

    fn apply_context_stats(&mut self, stats: &Value) {
        let Some(usage) = ContextUsage::from_stats(stats) else {
            return;
        };
        if usage.tokens != self.context_usage.tokens
            || usage.window != self.context_usage.window
            || (usage.percent - self.context_usage.percent).abs() >= 0.5
        {
            self.context_usage = usage;
            self.dirty = true;
        }
    }

    fn accepts_session_event(&self, session_id: Option<&str>) -> bool {
        session_event_matches(&self.current_session_id, session_id)
    }

    fn handle_connection_closed(&mut self, message: String) {
        if self.connection_lost {
            return;
        }
        self.connection_lost = true;
        self.streaming = false;
        self.reconnect_attempt = 0;
        self.next_reconnect_at = Some(std::time::Instant::now());
        self.reconnect_in_flight = false;
        self.connection_lost_message = message.clone();
        crate::debug_log::log_event("tui", "connection_lost", json!({"message": message}));
        self.push_notification(
            NotificationKey::Connection,
            format!("Connection lost: {message} — reconnecting …"),
            NotificationLevel::Error,
            None,
        );
        self.dirty = true;
        self.sidebar_dirty = true;
    }

    fn hit_bottom_button(&self, x: usize, y: usize) -> bool {
        self.question_modal.is_none()
            && self.delete_confirm_modal.is_none()
            && !self.follow_bottom
            && self
                .bottom_button_hit
                .is_some_and(|(row, start, end)| y == row && x >= start && x <= end)
    }

    fn right_panel_hit_at(&self, x: usize, y: usize) -> Option<RightPanelGroup> {
        self.right_panel_hit_rows
            .get(&y)
            .and_then(|(group, start, end)| (x >= *start && x <= *end).then_some(*group))
    }

    fn toggle_right_panel_group(&mut self, group: RightPanelGroup) {
        match group {
            RightPanelGroup::Skills => {
                self.right_panel_skills_collapsed = !self.right_panel_skills_collapsed;
            }
            RightPanelGroup::Mcp => {
                self.right_panel_mcp_collapsed = !self.right_panel_mcp_collapsed;
            }
        }
        self.dirty = true;
    }

    fn scroll_right_panel(&mut self, delta: isize) {
        let body_h = terminal_size().1.saturating_sub(2);
        let total = build_right_panel_rows(
            &self.active_skills,
            &self.active_mcp,
            self.right_panel_skills_collapsed,
            self.right_panel_mcp_collapsed,
        )
        .len();
        let max_scroll = total.saturating_sub(body_h);
        let current = self.right_panel_scroll as isize;
        let next = (current + delta).clamp(0, max_scroll as isize) as usize;
        if next != self.right_panel_scroll {
            self.right_panel_scroll = next;
            self.dirty = true;
        }
    }

    fn compaction_statuses_match(
        a: Option<&CompactionStatus>,
        b: Option<&CompactionStatus>,
    ) -> bool {
        match (a, b) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.reason == b.reason
                    && a.status == b.status
                    && a.tokens_before == b.tokens_before
                    && a.tokens_after == b.tokens_after
                    && a.error_message == b.error_message
            }
            _ => false,
        }
    }

    fn set_compaction_status(&mut self, status: Option<CompactionStatus>) {
        if Self::compaction_statuses_match(self.compaction_status.as_ref(), status.as_ref()) {
            return;
        }
        let was_running = self
            .compaction_status
            .as_ref()
            .is_some_and(|status| status.status == "running");
        let was_compacting = self.is_compacting();
        if was_running
            && let Some(new_status) = &status
            && let Some((message, cancelled)) = compaction_failure_text(new_status)
        {
            self.entries
                .push(Entry::CompactionFailure { message, cancelled });
        }
        self.compaction_status = status;
        if was_compacting != self.is_compacting() {
            self.sidebar_dirty = true;
        }
        self.transcript_dirty = true;
        self.dirty = true;
    }

    fn apply_compaction_status(&mut self, status: &CompactionStatus) {
        self.set_compaction_status(Some(status.clone()));
    }

    fn is_compacting(&self) -> bool {
        self.view.meta.is_compacting
            || self
                .compaction_status
                .as_ref()
                .is_some_and(|status| status.status == "running")
    }

    fn current_session_key(&self) -> String {
        if !self.current_session_id.is_empty() {
            format!("id:{}", self.current_session_id)
        } else if !self.current_session_file.is_empty() {
            format!("file:{}", self.current_session_file)
        } else {
            String::new()
        }
    }

    fn save_current_session_draft(&mut self) {
        let key = self.current_session_key();
        if key.is_empty() {
            return;
        }
        let empty_text = self.editor.is_empty();
        if empty_text && self.pending_images.is_empty() && self.pending_text_files.is_empty() {
            self.session_input_drafts.remove(&key);
        } else {
            self.session_input_drafts.insert(
                key,
                SessionInputDraft {
                    lines: self.editor.lines.clone(),
                    row: self.editor.row,
                    col: self.editor.col,
                    pending_images: self.pending_images.clone(),
                    pending_text_files: self.pending_text_files.clone(),
                },
            );
        }
    }

    fn restore_current_session_draft(&mut self) {
        let key = self.current_session_key();
        let draft = if key.is_empty() {
            None
        } else {
            self.session_input_drafts.get(&key).cloned()
        };
        if let Some(draft) = draft {
            restore_editor_state(&mut self.editor, draft.lines, draft.row, draft.col);
            self.pending_images = draft.pending_images;
            self.pending_text_files = draft.pending_text_files;
        } else {
            self.editor.clear();
            self.pending_images.clear();
            self.pending_text_files.clear();
        }
        self.dirty = true;
    }

    fn is_current_session(&self, session: &SessionChoice) -> bool {
        (!self.current_session_id.is_empty() && session.id == self.current_session_id)
            || (!self.current_session_file.is_empty()
                && session.path.to_string_lossy() == self.current_session_file)
    }

    fn observe_sidebar_unread(&mut self, sessions: &[SessionChoice]) -> bool {
        let current_id = self.current_session_id.clone();
        let current_file = self.current_session_file.clone();
        let mut changed = observe_session_unread(
            sessions,
            &current_id,
            &current_file,
            &mut self.unread_sessions,
            &mut self.sidebar_seen_counts,
            &mut self.sidebar_seen_streaming,
        );
        let state_changed = sync_tui_state_with_sessions(
            &mut self.tui_state,
            sessions,
            &current_id,
            &current_file,
            &self.unread_sessions,
        );
        if state_changed {
            let _ = save_tui_state_in(&self.agent_dir, &self.tui_state);
            changed = true;
        }
        changed
    }

    fn sidebar_filtered(&self) -> Vec<&SessionChoice> {
        let query = self.sidebar_filter.trim();
        self.sidebar_sessions
            .iter()
            .filter(|session| session_matches_filter(session, query))
            .collect()
    }

    fn apply_sidebar_sessions(&mut self, parsed: Vec<SessionChoice>) {
        let mut changed = parsed != self.sidebar_sessions;
        self.sidebar_sessions = parsed;
        if self.sidebar_sessions.is_empty() {
            self.sidebar_keyboard_index = 0;
            self.sidebar_focused = false;
            self.sidebar_filter.clear();
        } else {
            let filtered_len = self.sidebar_filtered().len();
            if filtered_len == 0 {
                self.sidebar_keyboard_index = 0;
            } else if self.sidebar_keyboard_index >= filtered_len {
                self.sidebar_keyboard_index = filtered_len - 1;
            }
        }
        let snapshot = self.sidebar_sessions.clone();
        if self.observe_sidebar_unread(&snapshot) {
            changed = true;
        }
        if changed {
            self.dirty = true;
        }
    }

    fn apply_live_sessions_data(&mut self, data: &Value) {
        let Some(list) = data.get("sessions").and_then(|v| v.as_array()) else {
            return;
        };
        struct LiveSessionUpdate {
            id: String,
            file: String,
            message_count: Option<usize>,
            streaming: bool,
        }
        let updates: Vec<LiveSessionUpdate> = list
            .iter()
            .map(|live| LiveSessionUpdate {
                id: live
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                file: live
                    .get("sessionFile")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                message_count: live
                    .get("messageCount")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize),
                streaming: live
                    .get("isStreaming")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
            .collect();
        let mut changed = false;
        let mut needs_full_refresh = false;
        for update in updates {
            let mut matched = false;
            for session in &mut self.sidebar_sessions {
                if (!update.id.is_empty() && session.id == update.id)
                    || (!update.file.is_empty() && session.path.to_string_lossy() == update.file)
                {
                    matched = true;
                    if session.streaming != update.streaming {
                        session.streaming = update.streaming;
                        changed = true;
                    }
                    if let Some(count) = update.message_count
                        && session.message_count != count
                    {
                        session.message_count = count;
                        changed = true;
                    }
                    break;
                }
            }
            if !matched && !update.id.is_empty() {
                needs_full_refresh = true;
            }
        }
        let snapshot = self.sidebar_sessions.clone();
        if self.observe_sidebar_unread(&snapshot) {
            changed = true;
        }
        if changed {
            self.dirty = true;
        }
        if needs_full_refresh {
            self.sidebar_dirty = true;
        }
    }

    fn apply_commands_data(&mut self, data: &Value) {
        let mut command_items = builtin_commands();
        if let Some(list) = data.get("commands").and_then(|v| v.as_array()) {
            for command in list {
                let Some(name) = command.get("name").and_then(|v| v.as_str()) else {
                    continue;
                };
                if command_items.iter().any(|item| item.value == name) {
                    continue;
                }
                let description = command
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let source = command.get("source").and_then(|v| v.as_str());
                let label = if source == Some("skill") {
                    format!("{name} [skill]")
                } else {
                    name.to_string()
                };
                command_items.push(AutocompleteItem {
                    value: name.to_string(),
                    label,
                    description,
                    is_dir: false,
                });
            }
        }
        self.command_items = command_items;
    }

    fn apply_workspace_data(&mut self, data: &Value) {
        if let Some(cwd) = data.get("cwd").and_then(|v| v.as_str()) {
            self.workspace_cwd = cwd.to_string();
        }
        self.workspace_dirs = data
            .get("dirs")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        self.workspace_files = data
            .get("files")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
    }

    fn next_attention_session_path(&self) -> Option<PathBuf> {
        let len = self.sidebar_sessions.len();
        if len == 0 {
            return None;
        }
        let current_pos = self
            .sidebar_sessions
            .iter()
            .position(|session| self.is_current_session(session));
        let start = current_pos.map(|idx| (idx + 1) % len).unwrap_or(0);
        for offset in 0..len {
            let session = &self.sidebar_sessions[(start + offset) % len];
            if self.is_current_session(session) {
                continue;
            }
            let unread = self.unread_sessions.contains(&session_choice_key(session));
            if unread || session.streaming {
                return Some(session.path.clone());
            }
        }
        None
    }

    fn info(&mut self, text: impl Into<String>, level: &'static str) {
        self.entries.push(Entry::Info {
            text: dipi_ai::redact::redact_sensitive(&text.into()),
            level,
        });
        self.transcript_dirty = true;
        self.dirty = true;
    }

    fn notify_keyed(&mut self, key: NotificationKey, text: impl Into<String>, level: &'static str) {
        let (level, ttl) = notification_level_for_info(level);
        self.push_notification(key, text, level, Some(ttl));
    }

    fn notify_action(&mut self, text: impl Into<String>, level: &'static str) {
        self.notify_keyed(NotificationKey::Action, text, level);
    }

    #[cfg(test)]
    async fn load_history(&mut self) {
        self.entries.clear();
        self.compaction_status = None;
        self.pending_prompts.clear();
        self.pending_cancel_hit_rows.clear();
        self.fold_overrides.clear();
        self.tool_overrides.clear();
        self.thinking_overrides.clear();
        self.prompt_overrides.clear();
        self.selection = None;
        self.current_assistant = None;
        self.streaming = false;
        self.clear_search();
        self.jump_to_bottom();
        let (messages, live) = match self
            .request(
                "session_messages",
                json!({"sessionId": self.current_session_id, "limit": 200}),
            )
            .await
        {
            Ok(data) => {
                let messages = crate::backend::parse_messages(data.get("messages"));
                let live = data
                    .get("liveState")
                    .cloned()
                    .and_then(|value| {
                        serde_json::from_value::<dipi_core::agent::LiveState>(value).ok()
                    })
                    .unwrap_or_default();
                (messages, live)
            }
            Err(e) => {
                self.notify_action(format!("Failed to load messages: {e}"), "error");
                (Vec::new(), dipi_core::agent::LiveState::default())
            }
        };
        if let Some(status) = live.compaction.clone() {
            self.apply_compaction_status(&status);
        }
        self.pending_prompts =
            merge_pending_prompts(&[], &live.steering_items, &live.follow_up_items);
        let completed_tools: BTreeSet<String> = messages
            .iter()
            .filter_map(|message| match message {
                AgentMessage::ToolResult(result) => Some(result.tool_call_id.clone()),
                _ => None,
            })
            .collect();
        for msg in messages {
            self.handle_message_history(msg);
        }
        // Restore an in-progress turn (streaming assistant message and active
        // tools) that has not been persisted to the session history yet.
        if let Some(q) = live.question.clone() {
            self.question_modal = Some(QuestionModal {
                question_id: q.question_id,
                question: q.question,
                options: q.options,
                selected: 0,
                input_mode: false,
                input: String::new(),
            });
        } else {
            self.question_modal = None;
        }
        let live_streaming = live.streaming || live.assistant.is_some() || !live.tools.is_empty();
        if let Some(assistant) = live.assistant {
            let blocks = assistant.content.clone();
            let stop_reason = assistant.stop_reason;
            let error_message = assistant.error_message.clone();
            let tokens = assistant.usage.total();
            self.entries.push(Entry::Assistant {
                blocks,
                stop_reason,
                error_message,
                streaming: true,
                tokens,
            });
            self.current_assistant = Some(self.entries.len() - 1);
        }
        let had_live_tools = !live.tools.is_empty();
        for tool in live.tools {
            if completed_tools.contains(&tool.tool_call_id) {
                continue;
            }
            let output = result_content_text(&tool.output);
            self.entries.push(Entry::Tool {
                id: tool.tool_call_id,
                name: tool.tool_name,
                args: tool.args,
                status: tool.status,
                output,
                duration_ms: tool.duration_ms,
            });
        }
        if live_streaming
            && self.current_assistant.is_none()
            && !had_live_tools
            && let Some(Entry::Assistant {
                blocks,
                stop_reason,
                streaming,
                ..
            }) = self.entries.iter_mut().rev().find(|entry| {
                !matches!(
                    entry,
                    Entry::Info { .. } | Entry::Tool { .. } | Entry::ToolResult { .. }
                )
            })
            && *stop_reason == StopReason::ToolUse
            && has_unfinished_tool_call(blocks, &completed_tools)
        {
            // History persisted the assistant tool-call message but its
            // execution event has not arrived yet: keep the live phase status.
            // If every tool call already has a persisted ToolResult, the turn is
            // actually waiting for the next model response, not calling a tool.
            *streaming = true;
        }
        self.streaming = live_streaming;
        self.transcript_dirty = true;
        self.dirty = true;
    }

    fn handle_message_history(&mut self, msg: AgentMessage) {
        match msg {
            AgentMessage::User(u) => {
                let images = match &u.content {
                    dipi_ai::types::MessageContent::Blocks(b) => {
                        b.iter().filter(|x| x.is_image()).count()
                    }
                    _ => 0,
                };
                self.entries.push(Entry::User {
                    text: u.content.text(),
                    image_count: images,
                });
            }
            AgentMessage::Assistant(a) => {
                self.entries.push(Entry::Assistant {
                    blocks: a.content.clone(),
                    stop_reason: a.stop_reason,
                    error_message: a.error_message.clone(),
                    streaming: false,
                    tokens: a.usage.total(),
                });
            }
            AgentMessage::ToolResult(r) => {
                self.entries.push(Entry::ToolResult {
                    tool_call_id: r.tool_call_id.clone(),
                    name: r.tool_name.clone(),
                    content: r.content_text(),
                    is_error: r.is_error,
                });
            }
            AgentMessage::System(_) => {}
            AgentMessage::CompactionSummary(c) => {
                self.entries.push(Entry::CompactionSummary {
                    summary: c.summary,
                    tokens_before: c.tokens_before,
                    tokens_after: None,
                });
            }
            AgentMessage::BranchSummary(b) => {
                self.info(
                    format!("Branch summary: {}", b.summary.lines().next().unwrap_or("")),
                    "info",
                );
            }
            AgentMessage::Custom(c) => {
                self.info(c.content.text(), "info");
            }
            AgentMessage::BashExecution(b) => {
                self.info(format!("$ {}\n{}", b.command, b.output), "info");
            }
        }
    }

    fn handle_event(&mut self, event: SessionEvent) {
        self.dirty = true;
        self.transcript_dirty = true;
        if matches!(
            &event,
            SessionEvent::MessageStart { .. }
                | SessionEvent::MessageEnd { .. }
                | SessionEvent::ToolExecutionEnd { .. }
                | SessionEvent::AgentSettled { .. }
                | SessionEvent::CompactionEnd { .. }
                | SessionEvent::CwdChanged { .. }
        ) {
            self.context_dirty = true;
        }
        match event {
            SessionEvent::AgentStart => {
                self.streaming = true;
                self.sidebar_dirty = true;
            }
            SessionEvent::AgentSettled { aborted } => {
                self.streaming = false;
                self.sidebar_dirty = true;
                if aborted {
                    self.notify_action("Generation aborted", "info");
                }
            }
            SessionEvent::TurnStart => {
                self.streaming = true;
                self.sidebar_dirty = true;
            }
            SessionEvent::MessageStart { message } => match message {
                AgentMessage::User(u) => {
                    let images = match &u.content {
                        dipi_ai::types::MessageContent::Blocks(b) => {
                            b.iter().filter(|x| x.is_image()).count()
                        }
                        _ => 0,
                    };
                    self.entries.push(Entry::User {
                        text: u.content.text(),
                        image_count: images,
                    });
                }
                AgentMessage::Assistant(a) => {
                    let tokens = a.usage.total();
                    self.entries.push(Entry::Assistant {
                        blocks: a.content,
                        stop_reason: a.stop_reason,
                        error_message: a.error_message,
                        streaming: true,
                        tokens,
                    });
                    self.current_assistant = Some(self.entries.len() - 1);
                }
                AgentMessage::ToolResult(r) => {
                    self.update_tool_result(&r);
                }
                _ => {}
            },
            SessionEvent::MessageUpdate { message, .. } => {
                if let Some(idx) = self.current_assistant
                    && let Some(Entry::Assistant {
                        blocks,
                        streaming,
                        tokens,
                        ..
                    }) = self.entries.get_mut(idx)
                {
                    *tokens = message.usage.total();
                    *blocks = message.content;
                    *streaming = true;
                }
            }
            SessionEvent::MessageEnd { message } => match message {
                AgentMessage::Assistant(a) => {
                    if let Some(idx) = self.current_assistant.take() {
                        if let Some(Entry::Assistant {
                            blocks,
                            stop_reason,
                            error_message,
                            streaming,
                            tokens,
                        }) = self.entries.get_mut(idx)
                        {
                            *blocks = a.content;
                            *stop_reason = a.stop_reason;
                            *error_message = a.error_message;
                            *streaming = false;
                            *tokens = a.usage.total();
                        } else {
                            self.entries.push(Entry::Assistant {
                                blocks: a.content,
                                stop_reason: a.stop_reason,
                                error_message: a.error_message,
                                streaming: false,
                                tokens: a.usage.total(),
                            });
                        }
                    } else {
                        self.entries.push(Entry::Assistant {
                            blocks: a.content,
                            stop_reason: a.stop_reason,
                            error_message: a.error_message,
                            streaming: false,
                            tokens: a.usage.total(),
                        });
                    }
                }
                AgentMessage::ToolResult(r) => {
                    self.update_tool_result(&r);
                }
                AgentMessage::User(u) => {
                    if let Some(Entry::User { text, .. }) = self
                        .entries
                        .iter_mut()
                        .rev()
                        .find(|e| matches!(e, Entry::User { .. }))
                    {
                        *text = u.content.text();
                    }
                }
                _ => {}
            },
            SessionEvent::ToolExecutionStart {
                tool_call_id,
                tool_name,
                args,
            } => {
                self.entries.push(Entry::Tool {
                    id: tool_call_id,
                    name: tool_name,
                    args,
                    status: "running".into(),
                    output: String::new(),
                    duration_ms: None,
                });
            }
            SessionEvent::ToolExecutionUpdate {
                tool_call_id,
                partial_result,
                ..
            } => {
                if let Some(Entry::Tool { output, .. }) =
                    self.entries.iter_mut().rev().find(|e| match e {
                        Entry::Tool { id, .. } => id == &tool_call_id,
                        _ => false,
                    })
                {
                    *output = result_content_text(&partial_result);
                }
            }
            SessionEvent::ToolExecutionEnd {
                tool_call_id,
                result,
                is_error,
                duration_ms,
                ..
            } => {
                let output_text = result_content_text(&result);
                if let Some(Entry::Tool {
                    status,
                    output,
                    duration_ms: d,
                    ..
                }) = self.entries.iter_mut().rev().find(|e| match e {
                    Entry::Tool { id, .. } => id == &tool_call_id,
                    _ => false,
                }) {
                    *status = tool_result_status(is_error, &output_text).into();
                    *output = output_text;
                    *d = duration_ms;
                }
                self.sidebar_dirty = true;
            }
            SessionEvent::CompactionStart { reason } => {
                if !self.is_compacting() {
                    self.apply_compaction_status(&CompactionStatus {
                        id: CompactionStatus::new_id(),
                        reason: reason.clone(),
                        status: "running".into(),
                        tokens_before: None,
                        tokens_after: None,
                        error_message: None,
                    });
                }
                self.compaction_status_dirty = true;
            }
            SessionEvent::CompactionEnd {
                reason,
                result,
                aborted,
                error_message,
                ..
            } => {
                let id = self
                    .compaction_status
                    .as_ref()
                    .map(|status| status.id.clone())
                    .unwrap_or_else(CompactionStatus::new_id);
                let status = if result.is_some() {
                    "done"
                } else if aborted {
                    "cancelled"
                } else {
                    "error"
                };
                self.apply_compaction_status(&CompactionStatus {
                    id,
                    reason: reason.clone(),
                    status: status.into(),
                    tokens_before: result.as_ref().map(|result| result.tokens_before),
                    tokens_after: result
                        .as_ref()
                        .and_then(|result| result.estimated_tokens_after),
                    error_message: error_message.clone(),
                });
                if let Some(result) = result {
                    if !result.context_messages.is_empty() {
                        self.entries.clear();
                        self.view_entry_indices.clear();
                        self.current_assistant = None;
                        self.fold_overrides.clear();
                        self.tool_overrides.clear();
                        self.thinking_overrides.clear();
                        self.prompt_overrides.clear();
                        for message in result.context_messages.clone() {
                            self.handle_message_history(message);
                        }
                        for entry in &mut self.entries {
                            if let Entry::CompactionSummary {
                                tokens_before,
                                tokens_after,
                                ..
                            } = entry
                            {
                                *tokens_before = result.tokens_before;
                                *tokens_after = result.estimated_tokens_after;
                                break;
                            }
                        }
                    } else {
                        self.entries.push(Entry::CompactionSummary {
                            summary: result.summary,
                            tokens_before: result.tokens_before,
                            tokens_after: result.estimated_tokens_after,
                        });
                    }
                    self.transcript_dirty = true;
                }
                self.compaction_status_dirty = true;
            }
            SessionEvent::AutoRetryStart {
                attempt,
                max_attempts,
                delay_ms,
                error_message,
            } => {
                self.notify_keyed(
                    NotificationKey::Retry,
                    format!("Retrying {attempt}/{max_attempts} in {delay_ms}ms: {error_message}"),
                    "info",
                );
            }
            SessionEvent::AutoRetryEnd {
                success,
                attempt,
                final_error,
            } => {
                if success {
                    self.notify_keyed(
                        NotificationKey::Retry,
                        format!("Retry succeeded on attempt {attempt}"),
                        "success",
                    );
                } else {
                    self.notify_keyed(
                        NotificationKey::Retry,
                        format!(
                            "Retry failed after attempt {attempt}: {}",
                            final_error.unwrap_or_default()
                        ),
                        "error",
                    );
                }
            }
            SessionEvent::CwdChanged { cwd } => {
                self.workspace_cwd = cwd.clone();
                self.sidebar_dirty = true;
                self.dirty = true;
                self.status_message = format!("Working directory: {}", display_cwd(&cwd));
            }
            SessionEvent::SessionInfoChanged { name } => {
                self.sidebar_dirty = true;
                if let Some(name) = name {
                    self.status_message = format!("Session renamed to {name}");
                } else {
                    self.status_message = "Session name cleared".into();
                }
            }
            SessionEvent::BashExecutionUpdate { delta, .. } => {
                if let Some(Entry::Info { text, .. }) = self.entries.last_mut() {
                    text.push_str(&delta);
                } else {
                    self.info(delta, "info");
                }
            }
            SessionEvent::QueueUpdate {
                steering_items,
                follow_up_items,
            } => {
                self.pending_prompts =
                    merge_pending_prompts(&self.pending_prompts, &steering_items, &follow_up_items);
                if self.status_message.starts_with("Pending:") {
                    self.status_message.clear();
                }
                self.dirty = true;
            }
            SessionEvent::QuestionAsked {
                question_id,
                question,
                options,
            } => {
                self.autocomplete_items.clear();
                self.hover_divider = None;
                self.hover_scrollbar = false;
                self.question_modal = Some(QuestionModal {
                    question_id,
                    question,
                    options,
                    selected: 0,
                    input_mode: false,
                    input: String::new(),
                });
                self.status_message = "Waiting for your answer".into();
                self.dirty = true;
            }
            SessionEvent::QuestionAnswered {
                question_id,
                answer,
                cancelled,
            } => {
                if self
                    .question_modal
                    .as_ref()
                    .is_some_and(|m| m.question_id == question_id)
                {
                    self.question_modal = None;
                    self.question_hit_rows.clear();
                }
                self.pending_question_answer = None;
                if cancelled {
                    self.status_message = "Question cancelled".into();
                } else if let Some(answer) = answer {
                    self.status_message = format!("Answered: {answer}");
                }
                self.dirty = true;
            }
            _ => {}
        }
    }

    fn entry_from_view_kind(kind: &ViewItemKind) -> Entry {
        match kind {
            ViewItemKind::User { text, image_count } => Entry::User {
                text: text.clone(),
                image_count: *image_count,
            },
            ViewItemKind::Assistant {
                blocks,
                stop_reason,
                error_message,
                streaming,
                tokens,
            } => Entry::Assistant {
                blocks: blocks.clone(),
                stop_reason: *stop_reason,
                error_message: error_message.clone(),
                streaming: *streaming,
                tokens: *tokens,
            },
            ViewItemKind::Tool {
                tool_call_id,
                name,
                args,
                status,
                output,
                duration_ms,
            } => Entry::Tool {
                id: tool_call_id.clone(),
                name: name.clone(),
                args: args.clone(),
                status: status.clone(),
                output: output.clone(),
                duration_ms: *duration_ms,
            },
            ViewItemKind::ToolResult {
                tool_call_id,
                name,
                content,
                is_error,
            } => Entry::ToolResult {
                tool_call_id: tool_call_id.clone(),
                name: name.clone(),
                content: content.clone(),
                is_error: *is_error,
            },
            ViewItemKind::Info { text } => Entry::Info {
                text: text.clone(),
                level: "info",
            },
            ViewItemKind::CompactionSummary {
                summary,
                tokens_before,
                tokens_after,
            } => Entry::CompactionSummary {
                summary: summary.clone(),
                tokens_before: *tokens_before,
                tokens_after: *tokens_after,
            },
        }
    }

    fn apply_question_meta(&mut self, meta_question: Option<ViewQuestion>) {
        match meta_question {
            Some(q) => {
                let same = self
                    .question_modal
                    .as_ref()
                    .is_some_and(|m| m.question_id == q.question_id);
                if !same {
                    self.autocomplete_items.clear();
                    self.hover_divider = None;
                    self.hover_scrollbar = false;
                    self.question_modal = Some(QuestionModal {
                        question_id: q.question_id,
                        question: q.question,
                        options: q.options,
                        selected: 0,
                        input_mode: false,
                        input: String::new(),
                    });
                    self.status_message = "Waiting for your answer".into();
                    self.dirty = true;
                }
            }
            None => {
                if self.question_modal.take().is_some() {
                    self.question_hit_rows.clear();
                    self.pending_question_answer = None;
                    self.dirty = true;
                }
            }
        }
    }

    fn apply_view_meta(
        &mut self,
        previous_streaming: bool,
        previous_question: Option<ViewQuestion>,
    ) {
        let meta = self.view.meta.clone();
        self.apply_view_model_meta();
        let stream_changed = self.streaming != meta.streaming;
        self.streaming = meta.streaming;
        if !meta.cwd.trim().is_empty() && self.workspace_cwd != meta.cwd {
            self.workspace_cwd = meta.cwd.clone();
        }
        if !meta.session_file.is_empty() {
            self.current_session_file = meta.session_file.clone();
        }
        if !meta.session_id.is_empty() && self.current_session_id != meta.session_id {
            self.current_session_id = meta.session_id.clone();
        }
        if let Some(name) = &meta.session_name {
            self.current_session_label = name.clone();
        }
        self.pending_prompts = merge_pending_prompts(
            &self.pending_prompts,
            &meta.steering_items,
            &meta.follow_up_items,
        );
        self.set_compaction_status(meta.compaction.clone());
        if previous_question != meta.question {
            self.apply_question_meta(meta.question);
        }
        if stream_changed || previous_streaming != self.streaming {
            self.sidebar_dirty = true;
        }
        self.dirty = true;
    }

    fn apply_view_effect(&mut self, effect: ViewEffect) {
        match effect {
            ViewEffect::AgentSettled { aborted } => {
                self.streaming = false;
                self.sidebar_dirty = true;
                self.context_dirty = true;
                if aborted {
                    self.notify_action("Generation aborted", "info");
                }
            }
            ViewEffect::CompactionChanged => {
                self.compaction_status_dirty = true;
                self.context_dirty = true;
                self.sidebar_dirty = true;
            }
            ViewEffect::AutoRetryStart {
                attempt,
                max_attempts,
                delay_ms,
                error_message,
            } => self.notify_keyed(
                NotificationKey::Retry,
                format!("Retrying {attempt}/{max_attempts} in {delay_ms}ms: {error_message}"),
                "info",
            ),
            ViewEffect::AutoRetryEnd {
                success,
                attempt,
                final_error,
            } => {
                if success {
                    self.notify_keyed(
                        NotificationKey::Retry,
                        format!("Retry succeeded on attempt {attempt}"),
                        "success",
                    );
                } else {
                    self.notify_keyed(
                        NotificationKey::Retry,
                        format!(
                            "Retry failed after attempt {attempt}: {}",
                            final_error.unwrap_or_default()
                        ),
                        "error",
                    );
                }
            }
            ViewEffect::CwdChanged { cwd } => {
                self.workspace_cwd = cwd.clone();
                self.sidebar_dirty = true;
                self.dirty = true;
                self.status_message = format!("Working directory: {}", display_cwd(&cwd));
            }
            ViewEffect::SessionInfoChanged { name } => {
                self.sidebar_dirty = true;
                if let Some(name) = name {
                    self.status_message = format!("Session renamed to {name}");
                } else {
                    self.status_message = "Session name cleared".into();
                }
            }
            ViewEffect::ThinkingLevelChanged { level } => {
                self.current_thinking = level;
            }
            ViewEffect::BashExecutionUpdate { delta } => {
                if let Some(Entry::Info { text, .. }) = self.entries.last_mut() {
                    text.push_str(&delta);
                } else {
                    self.info(delta, "info");
                }
            }
            ViewEffect::QuestionAnswered { answer, cancelled } => {
                self.question_modal = None;
                self.question_hit_rows.clear();
                self.pending_question_answer = None;
                if cancelled {
                    self.status_message = "Question cancelled".into();
                } else if let Some(answer) = answer {
                    self.status_message = format!("Answered: {answer}");
                }
                self.dirty = true;
            }
        }
    }

    fn remove_entry_and_reindex(&mut self, idx: usize) {
        if idx >= self.entries.len() {
            return;
        }
        self.entries.remove(idx);
        if let Some(current) = self.current_assistant {
            if current == idx {
                self.current_assistant = None;
            } else if current > idx {
                self.current_assistant = Some(current - 1);
            }
        }
        let removed_key = self
            .view_entry_indices
            .iter()
            .find_map(|(k, v)| (*v == idx).then(|| k.clone()));
        if let Some(key) = removed_key {
            self.view_entry_indices.remove(&key);
        }
        for value in self.view_entry_indices.values_mut() {
            if *value > idx {
                *value -= 1;
            }
        }
    }

    fn reconcile_optimistic_user(&mut self, text: &str) -> bool {
        let Some(pos) = self
            .optimistic_pending
            .iter()
            .position(|(_, pending_text)| pending_text == text)
        else {
            return false;
        };
        let op_id = self.optimistic_pending.remove(pos).0;
        if let Some(idx) = self
            .entries
            .iter()
            .rposition(|entry| matches!(entry, Entry::User { text: t, .. } if t == text))
        {
            self.remove_entry_and_reindex(idx);
        }
        let _ = op_id;
        true
    }

    fn push_view_entry(&mut self, item: &dipi_client::view_model::ViewItem) {
        let entry = Self::entry_from_view_kind(&item.kind);
        let is_streaming_assistant = matches!(
            &item.kind,
            ViewItemKind::Assistant {
                streaming: true,
                ..
            }
        );
        let idx = self.entries.len();
        self.entries.push(entry);
        self.view_entry_indices.insert(item.id.clone(), idx);
        if is_streaming_assistant {
            self.current_assistant = Some(idx);
        }
    }

    fn sync_view_item(&mut self, id: &str) {
        let Some(item) = self.view.item(id).cloned() else {
            if let Some(&idx) = self.view_entry_indices.get(id) {
                self.remove_entry_and_reindex(idx);
            }
            return;
        };
        let entry = Self::entry_from_view_kind(&item.kind);
        let is_streaming_assistant = matches!(
            &item.kind,
            ViewItemKind::Assistant {
                streaming: true,
                ..
            }
        );
        if let Some(&idx) = self.view_entry_indices.get(id)
            && idx < self.entries.len()
        {
            self.entries[idx] = entry;
            if is_streaming_assistant {
                self.current_assistant = Some(idx);
            } else if self.current_assistant == Some(idx)
                && matches!(
                    item.kind,
                    ViewItemKind::Assistant {
                        streaming: false,
                        ..
                    }
                )
            {
                self.current_assistant = None;
            }
            return;
        }
        self.push_view_entry(&item);
    }

    fn apply_view_snapshot(&mut self, snapshot: SessionSnapshot) {
        let old_key = self.current_session_key();
        let new_id = snapshot.session_id.clone();
        let new_file = snapshot.meta.session_file.clone();
        let new_key = if !new_id.is_empty() {
            format!("id:{new_id}")
        } else if !new_file.is_empty() {
            format!("file:{new_file}")
        } else {
            String::new()
        };
        let identity_changed = old_key != new_key;
        let session_changed = !old_key.is_empty() && !new_key.is_empty() && old_key != new_key;
        if session_changed {
            self.save_current_session_draft();
        }
        let Ok(view) = SessionViewModel::from_snapshot(snapshot) else {
            return;
        };
        self.view = view;
        self.entries.clear();
        self.view_entry_indices.clear();
        self.compaction_status = None;
        self.current_assistant = None;
        self.fold_overrides.clear();
        self.tool_overrides.clear();
        self.thinking_overrides.clear();
        self.prompt_overrides.clear();
        self.selection = None;
        self.clear_search();
        if identity_changed {
            self.context_usage = ContextUsage::default();
            self.active_skills.clear();
            self.active_mcp.clear();
            self.current_session_label.clear();
        }
        self.current_session_id = self.view.session_id.clone();
        self.current_session_file = self.view.meta.session_file.clone();
        self.apply_view_model_meta();
        if let Some(name) = &self.view.meta.session_name {
            self.current_session_label = name.clone();
        }
        self.workspace_cwd = if self.view.meta.cwd.trim().is_empty() {
            self.workspace_cwd.clone()
        } else {
            self.view.meta.cwd.clone()
        };
        self.streaming = self.view.meta.streaming;
        self.pending_prompts = merge_pending_prompts(
            &[],
            &self.view.meta.steering_items,
            &self.view.meta.follow_up_items,
        );
        self.question_modal = None;
        self.question_hit_rows.clear();
        self.apply_question_meta(self.view.meta.question.clone());
        let items = self.view.items.clone();
        for item in &items {
            self.push_view_entry(item);
        }
        self.set_compaction_status(self.view.meta.compaction.clone());
        self.transcript_dirty = true;
        self.dirty = true;
        self.sidebar_dirty = true;
        self.context_dirty = true;
        self.needs_snapshot = false;
        if session_changed {
            self.restore_current_session_draft();
        }
        // View meta carries model/thinking/cwd/queues, while session-scoped
        // aggregates (active skills/MCP, created timestamp/label) come from
        // get_state; refresh them after every snapshot without blocking here.
        self.spawn_session_bg("state", "session_inspect", Value::Null, None);
    }

    fn apply_view_patch(&mut self, patch: SessionPatch) {
        if self.view.session_id.is_empty() {
            self.needs_snapshot = true;
            return;
        }
        if patch.session_id != self.view.session_id {
            return;
        }
        let previous_streaming = self.streaming;
        let previous_question = self.view.meta.question.clone();
        let effects = patch.effects.clone();
        let structural = patch.ops.iter().any(|op| {
            matches!(
                op,
                ViewOp::Upsert { .. }
                    | ViewOp::Remove { .. }
                    | ViewOp::SetToolEnd { .. }
                    | ViewOp::SetMeta { .. }
            )
        });
        let dirty_ids = match self.view.apply_patch(&patch) {
            Ok(dirty) => dirty,
            Err(_) => {
                self.needs_snapshot = true;
                return;
            }
        };
        let transcript_changed = !dirty_ids.is_empty();
        for id in dirty_ids {
            let existed = self.view_entry_indices.contains_key(&id);
            let item = self.view.item(&id).cloned();
            if let Some(item) = item {
                if !existed && let ViewItemKind::User { text, .. } = &item.kind {
                    self.reconcile_optimistic_user(text);
                }
                self.sync_view_item(&id);
            } else if let Some(&idx) = self.view_entry_indices.get(&id) {
                self.remove_entry_and_reindex(idx);
            }
        }
        self.apply_view_meta(previous_streaming, previous_question);
        let stream_changed = previous_streaming != self.streaming;
        for effect in effects {
            self.apply_view_effect(effect);
        }
        if structural {
            self.context_dirty = true;
        }
        // Meta-only patches that do not change visible items or the streaming
        // phase must not rebuild the entire transcript (large histories would
        // otherwise freeze input during the Waiting-for-model transition).
        if transcript_changed || stream_changed {
            self.transcript_dirty = true;
        }
        self.dirty = true;
    }

    fn handle_view_frame(&mut self, frame: crate::backend::ViewFrame) {
        match frame {
            crate::backend::ViewFrame::Snapshot(snapshot) => self.apply_view_snapshot(snapshot),
            crate::backend::ViewFrame::Patch(patch) => self.apply_view_patch(patch),
            crate::backend::ViewFrame::ResyncRequired { .. } => {
                self.needs_snapshot = true;
                self.dirty = true;
            }
        }
    }

    fn handle_tui_message(&mut self, msg: TuiMsg) {
        match msg {
            TuiMsg::Key(key) => self.handle_key(key),
            TuiMsg::Event { session_id, event } => {
                if self.accepts_session_event(session_id.as_deref()) {
                    self.handle_event(event);
                }
            }
            TuiMsg::View(frame) => self.handle_view_frame(frame),
            TuiMsg::Rpc { tag, result } => self.handle_rpc_result(&tag, result),
            TuiMsg::AttachLoaded { path, result } => {
                let _ = path;
                self.apply_attachment_result(result);
            }
            TuiMsg::Reconnected(result) => match result {
                Ok(new_backend) => {
                    self.backend = new_backend;
                    self.connection_lost = false;
                    self.reconnect_attempt = 0;
                    self.next_reconnect_at = None;
                    self.reconnect_in_flight = false;
                    self.connection_lost_message.clear();
                    self.notifications
                        .retain(|n| n.key != NotificationKey::Connection);
                    self.question_modal = None;
                    self.pending_question_answer = None;
                    self.streaming = false;
                    crate::debug_log::log_event("tui", "reconnected", json!({}));
                    self.notify_action("Reconnected", "success");
                    self.sidebar_dirty = true;
                    self.dirty = true;
                    self.spawn_session_bg("state", "session_inspect", Value::Null, None);
                    self.spawn_session_bg("stats", "session_stats", Value::Null, None);
                }
                Err(e) => {
                    self.reconnect_in_flight = false;
                    crate::debug_log::log_event(
                        "tui",
                        "reconnect_failed",
                        json!({"attempt": self.reconnect_attempt, "error": e}),
                    );
                    if self.connection_lost {
                        let exponent = self.reconnect_attempt.saturating_sub(1).min(10);
                        let delay_ms = (1_000u64 << exponent).min(10_000);
                        self.next_reconnect_at = Some(
                            std::time::Instant::now() + std::time::Duration::from_millis(delay_ms),
                        );
                        let message = if self.connection_lost_message.is_empty() {
                            "Connection lost".to_string()
                        } else {
                            format!("Connection lost: {}", self.connection_lost_message)
                        };
                        self.push_notification(
                            NotificationKey::Connection,
                            format!(
                                "{message} — reconnecting (attempt {}, retry in {}s) …",
                                self.reconnect_attempt.saturating_add(1),
                                delay_ms / 1000
                            ),
                            NotificationLevel::Warning,
                            None,
                        );
                        self.dirty = true;
                    } else {
                        self.notify_action(format!("Reconnect failed: {e}"), "error");
                    }
                }
            },
            TuiMsg::ConnectionClosed(message) => self.handle_connection_closed(message),
        }
    }

    fn update_tool_result(&mut self, r: &dipi_ai::types::ToolResultMessage) {
        let output_text = r.content_text();
        if let Some(Entry::Tool { status, output, .. }) =
            self.entries.iter_mut().rev().find(|e| match e {
                Entry::Tool { id, .. } => id == &r.tool_call_id,
                _ => false,
            })
        {
            *status = tool_result_status(r.is_error, &output_text).into();
            *output = output_text;
            return;
        }
        self.entries.push(Entry::ToolResult {
            tool_call_id: r.tool_call_id.clone(),
            name: r.tool_name.clone(),
            content: r.content_text(),
            is_error: r.is_error,
        });
    }

    fn new_bg_tag(&mut self, kind: &str, context: Option<String>) -> String {
        self.bg_seq += 1;
        let tag = format!("{kind}#{}", self.bg_seq);
        if let Some(context) = context {
            self.bg_context.insert(tag.clone(), context);
        }
        tag
    }

    fn spawn_bg(
        &mut self,
        kind: &str,
        command: &str,
        args: Value,
        context: Option<String>,
    ) -> bool {
        let tag = self.new_bg_tag(kind, context);
        self.spawn_bg_for_tag(tag, command, args)
    }

    fn spawn_bg_for_tag(&mut self, tag: String, command: &str, args: Value) -> bool {
        let Some(tx) = self.out_tx.clone() else {
            self.bg_context.remove(&tag);
            self.bg_session.remove(&tag);
            return false;
        };
        spawn_backend_rpc(&tx, &self.backend, tag, command, args);
        true
    }

    /// Target-addressed helper: injects the currently viewed sessionId into an
    /// explicit v2 command argument object (call sites name only v2 commands).
    fn spawn_session_bg(
        &mut self,
        kind: &str,
        command: &str,
        args: Value,
        context: Option<String>,
    ) -> bool {
        let mut obj = match args {
            Value::Null => serde_json::Map::new(),
            Value::Object(map) => map,
            _ => return false,
        };
        let session_id = if let Some(existing) = obj
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            existing
        } else {
            if self.current_session_id.is_empty() {
                return false;
            }
            let sid = self.current_session_id.clone();
            obj.insert("sessionId".into(), json!(sid));
            sid
        };
        let tag = self.new_bg_tag(kind, context);
        self.bg_session.insert(tag.clone(), session_id);
        self.spawn_bg_for_tag(tag, command, Value::Object(obj))
    }

    fn start_new_session(&mut self, cwd: Option<String>) {
        let tag = self.new_bg_tag("slash_new", None);
        let Some(tx) = self.out_tx.clone() else {
            self.bg_context.remove(&tag);
            return;
        };
        let backend = self.backend.clone();
        let cwd = cwd.or_else(|| {
            if self.workspace_cwd.trim().is_empty() {
                None
            } else {
                Some(self.workspace_cwd.clone())
            }
        });
        let mut init_options = serde_json::Map::new();
        if let Some(model) = self.view.meta.model.as_ref() {
            if let Some(provider) = model.get("provider").and_then(Value::as_str)
                && !provider.is_empty()
            {
                init_options.insert("provider".into(), json!(provider));
            }
            if let Some(id) = model.get("id").and_then(Value::as_str)
                && !id.is_empty()
            {
                init_options.insert("model".into(), json!(id));
            }
        }
        if !self.current_thinking.trim().is_empty() {
            init_options.insert("thinking".into(), json!(self.current_thinking));
        }
        tokio::spawn(async move {
            let mut args = json!({});
            if let Some(cwd) = cwd.filter(|c| !c.trim().is_empty()) {
                args["cwd"] = json!(cwd);
            }
            if !init_options.is_empty() {
                args["options"] = Value::Object(init_options);
            }
            let result = async {
                let data = backend.request("session_create", args).await?;
                let sid = data
                    .get("sessionId")
                    .or_else(|| data.get("state").and_then(|s| s.get("sessionId")))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "session_create did not return a sessionId".to_string())?
                    .to_string();
                if let Err(err) = backend
                    .request("session_view_subscribe", json!({"sessionId": sid}))
                    .await
                {
                    let _ = backend
                        .request("session_delete", json!({"sessionId": sid}))
                        .await;
                    return Err(err);
                }
                Ok(data)
            }
            .await;
            let _ = tx.send(TuiMsg::Rpc { tag, result });
        });
    }

    fn start_switch_session(&mut self, query: Value) {
        let tag = self.new_bg_tag("slash_switch", None);
        let Some(tx) = self.out_tx.clone() else {
            self.bg_context.remove(&tag);
            return;
        };
        let backend = self.backend.clone();
        tokio::spawn(async move {
            let result = async {
                let data = backend.request("session_open", query).await?;
                let sid = data
                    .get("sessionId")
                    .or_else(|| data.get("state").and_then(|s| s.get("sessionId")))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "session_open did not return a sessionId".to_string())?
                    .to_string();
                backend
                    .request("session_view_subscribe", json!({"sessionId": sid}))
                    .await?;
                Ok(data)
            }
            .await;
            let _ = tx.send(TuiMsg::Rpc { tag, result });
        });
    }

    fn attach_file_async(&mut self, raw: &str) {
        let Some(target) = parse_attach_path(raw) else {
            self.notify_action("Attach failed: empty path", "error");
            self.dirty = true;
            return;
        };
        let cwd = if !self.workspace_cwd.is_empty() {
            PathBuf::from(&self.workspace_cwd)
        } else {
            std::env::current_dir().unwrap_or_default()
        };
        let path = dipi_core::config::normalize_path(Path::new(&target), &cwd);
        let Some(tx) = self.out_tx.clone() else {
            let loaded = load_attachment(&path);
            self.apply_attachment_result(loaded);
            return;
        };
        let display_path = target.clone();
        tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(move || load_attachment(&path))
                .await
                .unwrap_or_else(|e| Err(format!("attachment task failed: {e}")));
            let _ = tx.send(TuiMsg::AttachLoaded {
                path: display_path,
                result,
            });
        });
    }

    fn handle_rpc_result(&mut self, tag: &str, result: Result<Value, String>) {
        let kind = tag.split('#').next().unwrap_or(tag);
        let context = self.bg_context.remove(tag);
        let session_id = self.bg_session.remove(tag);
        let session_matches = session_id
            .as_deref()
            .is_none_or(|sid| sid == self.current_session_id);
        let session_scoped = matches!(
            kind,
            "state"
                | "stats"
                | "compaction"
                | "context"
                | "slash_set_model"
                | "slash_model_cycle"
                | "slash_model_find"
                | "slash_set_thinking"
                | "slash_thinking_cycle"
                | "slash_context"
                | "slash_name_show"
                | "slash_set_name"
                | "slash_rename"
                | "slash_workspace_show"
                | "slash_set_workspace"
                | "slash_session"
                | "slash_skills"
                | "slash_mcp"
                | "slash_mcp_prompt"
                | "slash_reload"
                | "slash_models"
                | "slash_set_cwd"
        );
        if session_scoped && !session_matches {
            return;
        }
        match kind {
            "state" => {
                if let Ok(state) = result {
                    let state_id = state.get("sessionId").and_then(Value::as_str).unwrap_or("");
                    if self.current_session_id.is_empty()
                        || state_id.is_empty()
                        || state_id == self.current_session_id
                    {
                        self.apply_state_value(&state);
                        self.dirty = true;
                    }
                }
            }
            "stats" => {
                let matches = context
                    .as_deref()
                    .is_none_or(|sid| sid.is_empty() || sid == self.current_session_id);
                if matches && let Ok(stats) = result {
                    self.apply_context_stats(&stats);
                }
            }
            "commands" => {
                let matches = context
                    .as_deref()
                    .is_none_or(|sid| sid.is_empty() || sid == self.current_session_id);
                if matches && let Ok(data) = result {
                    self.apply_commands_data(&data);
                    self.update_autocomplete();
                }
            }
            "files" => {
                let matches = context
                    .as_deref()
                    .is_none_or(|sid| sid.is_empty() || sid == self.current_session_id);
                if matches && let Ok(data) = result {
                    self.apply_workspace_data(&data);
                    self.update_autocomplete();
                }
            }
            "sessions" => {
                if let Ok(data) = result
                    && let Some(list) = data.get("sessions").cloned()
                    && let Ok(parsed) = serde_json::from_value::<Vec<SessionChoice>>(list)
                {
                    self.apply_sidebar_sessions(parsed);
                }
            }
            "live" => {
                if let Ok(data) = result {
                    self.apply_live_sessions_data(&data);
                }
            }
            "compaction" => {
                if let Ok(state) = result {
                    let state_id = state.get("sessionId").and_then(Value::as_str).unwrap_or("");
                    if (state_id.is_empty() || state_id == self.current_session_id)
                        && let Some(compaction) = state.get("compaction").cloned()
                        && let Ok(Some(status)) =
                            serde_json::from_value::<Option<CompactionStatus>>(compaction)
                    {
                        self.apply_compaction_status(&status);
                    }
                }
            }
            "context" => {
                if let Ok(stats) = result {
                    let _ = ContextUsage::from_stats(&stats).map(|u| {
                        self.context_usage = u;
                        self.dirty = true;
                    });
                }
            }
            "request_snapshot" => {}
            "answer_question" => match result {
                Ok(_) => {
                    let cancelled = context.as_deref() == Some("cancelled");
                    if cancelled {
                        self.status_message = "Cancelling question …".into();
                    } else {
                        self.status_message = "Answer sent".into();
                    }
                }
                Err(e) => {
                    self.notify_action(format!("Answer failed: {e}"), "error");
                }
            },
            "resume_recent" => match result {
                Ok(data) => {
                    let sessions: Vec<SessionChoice> = data
                        .get("sessions")
                        .cloned()
                        .and_then(|v| serde_json::from_value(v).ok())
                        .unwrap_or_default();
                    self.sidebar_sessions = sessions.clone();
                    if let Some(target) = sessions.first().cloned() {
                        self.save_current_session_draft();
                        self.start_switch_session(
                            json!({"sessionPath": target.path.to_string_lossy()}),
                        );
                    } else {
                        self.status_message = "No saved sessions to resume".into();
                        self.dirty = true;
                    }
                }
                Err(e) => self.notify_action(format!("List sessions failed: {e}"), "error"),
            },
            "delete_flow" => match result {
                Ok(_) => {
                    let ctx: Value = context
                        .as_deref()
                        .and_then(|c| serde_json::from_str(c).ok())
                        .unwrap_or(Value::Null);
                    if let Some(old_key) = ctx.get("old_key").and_then(Value::as_str) {
                        self.session_input_drafts.remove(old_key);
                    }
                    let path = ctx.get("path").and_then(Value::as_str).unwrap_or("");
                    self.notify_action(format!("Deleted session {path}"), "success");
                    self.sidebar_dirty = true;
                }
                Err(e) => self.notify_action(format!("Delete session failed: {e}"), "error"),
            },
            "prompt" => {
                let context = context.unwrap_or_default();
                let parsed: Value = serde_json::from_str(&context).unwrap_or(Value::Null);
                let op_id = parsed
                    .get("op_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let text = parsed
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Err(e) = result {
                    if !op_id.is_empty() {
                        self.optimistic_pending.retain(|(id, _)| id != &op_id);
                        if let Some(idx) = self.entries.iter().rposition(
                            |entry| matches!(entry, Entry::User { text: t, .. } if *t == text),
                        ) {
                            self.remove_entry_and_reindex(idx);
                        }
                    }
                    self.notify_action(format!("Prompt failed: {e}"), "error");
                    self.dirty = true;
                }
            }
            "slash_new" => match result {
                Ok(_) => {
                    self.sidebar_dirty = true;
                    self.status_message = "Started a new session".into();
                    self.dirty = true;
                }
                Err(e) => {
                    let message = format!("New session failed: {e}");
                    if self.has_session() {
                        self.notify_action(message, "error");
                    } else {
                        self.status_message = message;
                    }
                    self.dirty = true;
                }
            },
            "slash_set_cwd" => match result {
                Ok(data) => {
                    if let Some(cwd) = data.get("cwd").and_then(|v| v.as_str()) {
                        self.workspace_cwd = cwd.to_string();
                    }
                    self.sidebar_dirty = true;
                    self.spawn_session_bg("state", "session_inspect", Value::Null, None);
                    self.notify_action(
                        format!("Working directory: {}", display_cwd(&self.workspace_cwd)),
                        "success",
                    );
                }
                Err(e) => self.notify_action(format!("Change directory failed: {e}"), "error"),
            },
            "slash_sessions" => match result {
                Ok(data) => {
                    let arg = context.unwrap_or_default();
                    let list: Vec<SessionChoice> = data
                        .get("sessions")
                        .cloned()
                        .and_then(|v| serde_json::from_value(v).ok())
                        .unwrap_or_default();
                    let list: Vec<SessionChoice> = if arg.is_empty() {
                        list
                    } else {
                        list.into_iter()
                            .filter(|session| session_matches_filter(session, &arg))
                            .collect()
                    };
                    self.session_choices = list.clone();
                    if list.is_empty() {
                        if arg.is_empty() {
                            self.info("No sessions found", "info");
                        } else {
                            self.info(format!("No sessions matching: {arg}"), "info");
                        }
                    } else {
                        let mut msg = if arg.is_empty() {
                            String::from("Sessions:\n")
                        } else {
                            format!("Sessions matching \"{arg}\":\n")
                        };
                        for (i, info) in list.iter().enumerate() {
                            let key = session_choice_key(info);
                            let mut tags = Vec::new();
                            if info.streaming {
                                tags.push("streaming");
                            }
                            if self.unread_sessions.contains(&key) {
                                tags.push("unread");
                            }
                            let tag_text = if tags.is_empty() {
                                String::new()
                            } else {
                                format!(" [{}]", tags.join(", "))
                            };
                            msg.push_str(&format!(
                                "  {}. {} [{}]{} {} ({} msgs) {}\n",
                                i + 1,
                                session_display_title(info),
                                info.id,
                                tag_text,
                                info.cwd,
                                info.message_count,
                                info.path.display()
                            ));
                        }
                        msg.push_str("Use /resume <number|id|path>");
                        self.info(msg, "info");
                    }
                }
                Err(e) => self.notify_action(format!("List sessions failed: {e}"), "error"),
            },
            "slash_resolve_resume" => match result {
                Ok(data) => {
                    if let Some(path) = data.get("path").and_then(|v| v.as_str()) {
                        self.save_current_session_draft();
                        let path = PathBuf::from(path);
                        self.start_switch_session(json!({"sessionPath": path.to_string_lossy()}));
                    } else {
                        self.notify_action(
                            "No matching session. Run /sessions to list sessions.",
                            "error",
                        );
                    }
                }
                Err(e) => self.notify_action(format!("Resolve session failed: {e}"), "error"),
            },
            "slash_switch" => match result {
                Ok(_) => {
                    self.rename_target = None;
                    self.sidebar_dirty = true;
                }
                Err(e) => self.notify_action(format!("Resume failed: {e}"), "error"),
            },
            "slash_resolve_delete" => match result {
                Ok(data) => {
                    if let Some(path) = data.get("path").and_then(|v| v.as_str()) {
                        let path = path.to_string();
                        self.spawn_bg(
                            "slash_delete",
                            "session_delete",
                            json!({"sessionPath": path}),
                            Some(path),
                        );
                    } else {
                        let arg = context.unwrap_or_default();
                        self.notify_action(format!("No session matching: {arg}"), "error");
                    }
                }
                Err(e) => self.notify_action(format!("Resolve session failed: {e}"), "error"),
            },
            "slash_delete" => match result {
                Ok(_) => {
                    let path = context.unwrap_or_default();
                    self.notify_action(format!("Deleted session {path}"), "success");
                    self.sidebar_dirty = true;
                }
                Err(e) => self.notify_action(format!("Delete session failed: {e}"), "error"),
            },
            "slash_models" => match result {
                Ok(data) => {
                    let models = data
                        .get("models")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let mut msg = String::from("Available models:\n");
                    for m in models.iter().take(40) {
                        let provider = m.get("provider").and_then(|v| v.as_str()).unwrap_or("?");
                        let id = m.get("id").and_then(|v| v.as_str()).unwrap_or("?");
                        let name = m.get("name").and_then(|v| v.as_str()).unwrap_or(id);
                        msg.push_str(&format!("  {provider}/{id}  ({name})\n"));
                    }
                    if models.len() > 40 {
                        msg.push_str(&format!("  … {} more\n", models.len() - 40));
                    }
                    self.info(msg, "info");
                }
                Err(e) => self.notify_action(format!("List models failed: {e}"), "error"),
            },
            "slash_model_cycle" => match result {
                Ok(data) if !data.is_null() => {
                    if let Some(model) = data.get("model") {
                        self.apply_model_value(model);
                    }
                    let model = data
                        .get("model")
                        .and_then(|m| m.get("id"))
                        .and_then(|v| v.as_str())
                        .or_else(|| data.get("model").and_then(|v| v.as_str()))
                        .unwrap_or("?");
                    self.notify_action(format!("Switched model: {model}"), "success");
                    self.context_dirty = true;
                }
                Ok(_) => self.notify_action("Only one model is available", "info"),
                Err(e) => self.notify_action(format!("Cycle model failed: {e}"), "error"),
            },
            "slash_model_find" => match result {
                Ok(data) => {
                    let arg = context.unwrap_or_default();
                    let models = data
                        .get("models")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let query = arg.to_lowercase();
                    let found = models.iter().find(|m| {
                        let provider = m.get("provider").and_then(|v| v.as_str()).unwrap_or("");
                        let id = m.get("id").and_then(|v| v.as_str()).unwrap_or("");
                        let name = m.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        format!("{provider}/{id}").to_lowercase() == query
                            || id.to_lowercase() == query
                            || id.to_lowercase().contains(&query)
                            || name.to_lowercase().contains(&query)
                    });
                    match found {
                        Some(model) => {
                            let provider =
                                model.get("provider").and_then(|v| v.as_str()).unwrap_or("");
                            let model_id = model.get("id").and_then(|v| v.as_str()).unwrap_or("");
                            self.spawn_session_bg(
                                "slash_set_model",
                                "session_set_model",
                                json!({"provider": provider, "modelId": model_id}),
                                None,
                            );
                        }
                        None => self.notify_action(format!("Model not found: {arg}"), "error"),
                    }
                }
                Err(e) => self.notify_action(format!("List models failed: {e}"), "error"),
            },
            "slash_set_model" => match result {
                Ok(data) => {
                    self.apply_model_value(&data);
                    let p = data.get("provider").and_then(|v| v.as_str()).unwrap_or("");
                    let id = data.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    self.notify_action(format!("Model set to {p}/{id}"), "success");
                    self.context_dirty = true;
                }
                Err(e) => self.notify_action(format!("Set model failed: {e}"), "error"),
            },
            "slash_thinking_cycle" => match result {
                Ok(data) if !data.is_null() => {
                    let level = data.get("level").and_then(|v| v.as_str()).unwrap_or("off");
                    self.current_thinking = level.to_string();
                    self.dirty = true;
                    self.notify_action(format!("Thinking level: {level}"), "success");
                }
                Ok(_) => self.notify_action("This model does not support thinking levels", "info"),
                Err(e) => self.notify_action(format!("Cycle thinking failed: {e}"), "error"),
            },
            "slash_set_thinking" => match result {
                Ok(data) => {
                    let arg = context.unwrap_or_default();
                    let clamped = data.get("level").and_then(|v| v.as_str()).unwrap_or(&arg);
                    self.current_thinking = clamped.to_string();
                    self.dirty = true;
                    self.notify_action(format!("Thinking level: {clamped}"), "success");
                }
                Err(e) => self.notify_action(format!("Set thinking failed: {e}"), "error"),
            },
            "slash_context" => match result {
                Ok(stats) => {
                    if let Some(usage) = ContextUsage::from_stats(&stats) {
                        self.context_usage = usage;
                        self.info(usage.detail_text(), "info");
                    } else {
                        self.info("Context usage unavailable", "info");
                    }
                }
                Err(e) => self.notify_action(format!("Context stats failed: {e}"), "error"),
            },
            "slash_name_show" => match result {
                Ok(state) => {
                    let name = state
                        .get("sessionName")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    self.notify_action(
                        format!("Session name: {}", name.unwrap_or_else(|| "(none)".into())),
                        "info",
                    );
                }
                Err(e) => self.notify_action(format!("Session name failed: {e}"), "error"),
            },
            "slash_set_name" | "slash_rename" => match result {
                Ok(_) => {
                    let name = context.unwrap_or_default();
                    self.sidebar_dirty = true;
                    self.spawn_session_bg("state", "session_inspect", Value::Null, None);
                    self.notify_action(format!("Session named: {name}"), "success");
                }
                Err(e) => self.notify_action(e, "error"),
            },
            "slash_workspace_show" => match result {
                Ok(state) => {
                    let name = state
                        .get("workspaceName")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    self.notify_action(
                        format!(
                            "Workspace name: {}",
                            name.unwrap_or_else(|| "(none)".into())
                        ),
                        "info",
                    );
                }
                Err(e) => self.notify_action(format!("Workspace name failed: {e}"), "error"),
            },
            "slash_set_workspace" => match result {
                Ok(data) => {
                    let arg = context.unwrap_or_default();
                    self.sidebar_dirty = true;
                    self.spawn_session_bg("state", "session_inspect", Value::Null, None);
                    if arg == "-" {
                        self.notify_action("Workspace name cleared", "success");
                    } else {
                        let name = data
                            .get("workspaceName")
                            .and_then(|v| v.as_str())
                            .unwrap_or(&arg);
                        self.notify_action(format!("Workspace name set: {name}"), "success");
                    }
                }
                Err(e) => self.notify_action(format!("Workspace name failed: {e}"), "error"),
            },
            "slash_session" => match result {
                Ok(state) => {
                    let id = state
                        .get("sessionId")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let file = state
                        .get("sessionFile")
                        .and_then(|v| v.as_str())
                        .unwrap_or("(in-memory)");
                    let model = state
                        .get("model")
                        .and_then(|m| m.get("id"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("?");
                    let provider = state
                        .get("model")
                        .and_then(|m| m.get("provider"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("?");
                    let level = state
                        .get("thinkingLevel")
                        .and_then(|v| v.as_str())
                        .unwrap_or("off");
                    let count = state
                        .get("messageCount")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let cwd = state
                        .get("cwd")
                        .and_then(|v| v.as_str())
                        .map(display_cwd)
                        .unwrap_or_else(|| display_cwd(&self.workspace_cwd));
                    let workspace_name = state
                        .get("workspaceName")
                        .and_then(|v| v.as_str())
                        .filter(|v| !v.trim().is_empty())
                        .unwrap_or("(none)");
                    self.info(
                        format!("Session {id}\nCwd: {cwd}\nWorkspace name: {workspace_name}\nFile: {file}\nModel: {provider}/{model} (thinking {level})\nMessages: {count}\n{}", self.context_usage.detail_text()),
                        "info",
                    );
                }
                Err(e) => self.notify_action(format!("Session info failed: {e}"), "error"),
            },
            "slash_skills" => match result {
                Ok(data) => {
                    let skills = data
                        .get("skills")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    if skills.is_empty() {
                        self.info("No skills loaded", "info");
                    } else {
                        let mut msg = String::from("Skills:\n");
                        for skill in &skills {
                            let name = skill.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                            let desc = skill
                                .get("description")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            let path = skill.get("filePath").and_then(|v| v.as_str()).unwrap_or("");
                            msg.push_str(&format!("  - {name}: {desc}\n    {path}\n"));
                        }
                        self.info(msg, "info");
                    }
                }
                Err(e) => self.notify_action(format!("List skills failed: {e}"), "error"),
            },
            "slash_mcp" => match result {
                Ok(data) => {
                    let servers = data
                        .get("servers")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    if servers.is_empty() {
                        self.info("No MCP servers configured or connected", "info");
                    } else {
                        let mut msg = String::from("MCP servers:\n");
                        for server in &servers {
                            let name = server.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                            let transport = server
                                .get("transport")
                                .and_then(|v| v.as_str())
                                .unwrap_or("?");
                            let tool_count = server
                                .get("toolCount")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0);
                            let state = if server
                                .get("connected")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false)
                            {
                                "connected".to_string()
                            } else {
                                format!(
                                    "error: {}",
                                    server.get("error").and_then(|v| v.as_str()).unwrap_or("")
                                )
                            };
                            msg.push_str(&format!(
                                "  - {name} [{transport}] {tool_count} tools ({state})\n"
                            ));
                        }
                        self.info(msg, "info");
                    }
                    let prompts = data
                        .get("prompts")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    if !prompts.is_empty() {
                        let mut msg = String::from("MCP prompts:\n");
                        for prompt in &prompts {
                            let server =
                                prompt.get("server").and_then(|v| v.as_str()).unwrap_or("?");
                            let name = prompt.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                            let title = prompt
                                .get("title")
                                .or_else(|| prompt.get("description"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            msg.push_str(&format!("  - /mcp:{server}:{name}"));
                            if !title.is_empty() {
                                msg.push_str(&format!(" — {title}"));
                            }
                            let args = prompt
                                .get("arguments")
                                .and_then(|v| v.as_array())
                                .cloned()
                                .unwrap_or_default();
                            if !args.is_empty() {
                                msg.push_str(" [");
                                for (i, a) in args.iter().enumerate() {
                                    if i > 0 {
                                        msg.push_str(", ");
                                    }
                                    let arg_name =
                                        a.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                                    msg.push_str(arg_name);
                                    if a.get("required").and_then(|v| v.as_bool()).unwrap_or(false)
                                    {
                                        msg.push_str(" (required)");
                                    }
                                }
                                msg.push(']');
                            }
                            msg.push('\n');
                        }
                        self.info(msg, "info");
                    }
                }
                Err(e) => self.notify_action(format!("List MCP failed: {e}"), "error"),
            },
            "slash_reload" => match result {
                Ok(_) => {
                    self.notify_action("Reloaded configuration and resources", "success");
                    self.sidebar_dirty = true;
                    self.spawn_session_bg("state", "session_inspect", Value::Null, None);
                }
                Err(e) => self.notify_action(format!("Reload failed: {e}"), "error"),
            },
            "slash_mcp_prompt" => match result {
                Ok(data) => {
                    let context = context.unwrap_or_default();
                    let parsed: Value = serde_json::from_str(&context).unwrap_or(Value::Null);
                    let server = parsed.get("server").and_then(Value::as_str).unwrap_or("");
                    let prompt_name = parsed.get("name").and_then(Value::as_str).unwrap_or("");
                    let text = data
                        .get("text")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let images = data
                        .get("images")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let mut added_images = 0usize;
                    for (idx, image) in images.iter().enumerate() {
                        let Some(data) = image.get("data").and_then(|v| v.as_str()) else {
                            continue;
                        };
                        let mime_type = image
                            .get("mimeType")
                            .and_then(|v| v.as_str())
                            .unwrap_or("image/png")
                            .to_string();
                        let size = (data.len() as u64).saturating_mul(3) / 4;
                        if size > 10 * 1024 * 1024 {
                            continue;
                        }
                        self.pending_images.push(PendingImage {
                            name: format!("mcp-{server}-{prompt_name}-{}.png", idx + 1),
                            mime_type,
                            data: data.to_string(),
                            size,
                        });
                        added_images += 1;
                    }
                    if !text.is_empty() {
                        self.editor.set_text(&text);
                        let image_note = if added_images > 0 {
                            format!(" (+{added_images} image(s))")
                        } else {
                            String::new()
                        };
                        self.notify_action(
                            format!(
                                "Loaded MCP prompt {server}/{prompt_name}{image_note} into input"
                            ),
                            "success",
                        );
                    } else if added_images > 0 {
                        self.notify_action(
                            format!("Loaded {added_images} image attachment(s) from MCP prompt"),
                            "success",
                        );
                    } else {
                        self.notify_action("MCP prompt returned no content", "error");
                    }
                }
                Err(e) => self.notify_action(format!("MCP prompt failed: {e}"), "error"),
            },
            "slash_models_for_cycle" => {}
            _ => {}
        }
        self.dirty = true;
    }

    fn handle_slash_command(&mut self, text: &str) {
        let trimmed = text.trim();
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let command = parts.next().unwrap_or("");
        let arg = parts.next().unwrap_or("").trim();
        let rename_target = if matches!(command, "/name" | "/rename") {
            self.rename_target.take()
        } else {
            self.rename_target = None;
            None
        };
        if let Some(rest) = command.strip_prefix("/mcp:") {
            let Some((server, prompt_name)) = rest.split_once(':') else {
                self.notify_action(
                    "Usage: /mcp:<server>:<prompt> [key=value ... | JSON object]",
                    "error",
                );
                self.dirty = true;
                return;
            };
            if server.trim().is_empty() || prompt_name.trim().is_empty() {
                self.notify_action(
                    "Usage: /mcp:<server>:<prompt> [key=value ... | JSON object]",
                    "error",
                );
                self.dirty = true;
                return;
            }
            let context = json!({"server": server, "name": prompt_name}).to_string();
            self.spawn_session_bg(
                "slash_mcp_prompt",
                "session_mcp_prompt",
                json!({"server": server, "name": prompt_name, "arguments": arg}),
                Some(context),
            );
            self.dirty = true;
            return;
        }
        match command {
            "/help" => {
                self.info(dipi_client::presentation::command_list::help_text(), "info");
            }
            "/clear" => {
                self.entries.clear();
                self.view_entry_indices.clear();
                self.current_assistant = None;
                self.jump_to_bottom();
                self.fold_overrides.clear();
                self.tool_overrides.clear();
                self.thinking_overrides.clear();
                self.prompt_overrides.clear();
                self.selection = None;
                self.pending_images.clear();
                self.pending_text_files.clear();
                self.clear_search();
            }
            "/new" => {
                self.save_current_session_draft();
                let cwd = if arg.is_empty() {
                    None
                } else {
                    Some(arg.to_string())
                };
                self.start_new_session(cwd);
            }
            "/cd" | "/cwd" => {
                if arg.is_empty() {
                    let cwd = self.workspace_cwd.clone();
                    self.notify_action(format!("cwd {}", display_cwd(&cwd)), "info");
                } else {
                    self.spawn_session_bg(
                        "slash_set_cwd",
                        "session_set_cwd",
                        json!({"cwd": arg}),
                        None,
                    );
                }
            }
            "/copy" => {
                let mut words = arg.split_whitespace();
                let kind = words.next().unwrap_or("");
                let kind = if kind.is_empty() {
                    if self.selection.is_some() {
                        "selection"
                    } else {
                        "message"
                    }
                } else {
                    kind
                };
                let selection_raw = kind == "selection" && words.next() == Some("raw");
                let nth = if kind == "selection" {
                    1usize
                } else {
                    match words.next() {
                        None => 1usize,
                        Some(raw) => match raw.parse::<usize>() {
                            Ok(n) if n >= 1 => n,
                            _ => {
                                self.notify_action(
                                    "Copy index must be a positive number",
                                    "warning",
                                );
                                return;
                            }
                        },
                    }
                };
                match kind {
                    "selection" if selection_raw => match self.selection_as_raw_text() {
                        Some(text) => {
                            self.copy_text_with_notice(text, "Copied raw selection".into())
                        }
                        None => self.notify_action("No selected content to copy", "warning"),
                    },
                    "selection" => match self.selection_as_text() {
                        Some(text) => self.copy_text_with_notice(text, COPIED_NOTICE.into()),
                        None => self.notify_action("No selected content to copy", "warning"),
                    },
                    "message" | "msg" | "assistant" => {
                        let target = self.assistant_messages_latest_first().get(nth - 1).cloned();
                        match target {
                            Some(text) => self.copy_text_with_notice(
                                text,
                                "Copied assistant message".into(),
                            ),
                            None => self.notify_action("No assistant message to copy", "warning"),
                        }
                    }
                    "prompt" | "user" => {
                        let target = self.user_prompts_latest_first().get(nth - 1).cloned();
                        match target {
                            Some(text) => {
                                self.copy_text_with_notice(text, "Copied user prompt".into())
                            }
                            None => self.notify_action("No user prompt to copy", "warning"),
                        }
                    }
                    "code" => {
                        let target = self.code_blocks_latest_first().get(nth - 1).cloned();
                        match target {
                            Some(text) => {
                                self.copy_text_with_notice(text, "Copied code block".into())
                            }
                            None => self.notify_action("No code block to copy", "warning"),
                        }
                    }
                    "tool" => {
                        let target = self.tool_outputs_latest_first().get(nth - 1).cloned();
                        match target {
                            Some(text) => {
                                self.copy_text_with_notice(text, "Copied tool output".into())
                            }
                            None => self.notify_action("No tool output to copy", "warning"),
                        }
                    }
                    _ => self.notify_action(
                        format!(
                            "Unknown copy target: {kind}. Use selection, message, prompt, code, or tool"
                        ),
                        "warning",
                    ),
                }
            }
            "/find" => {
                if arg.is_empty() {
                    self.clear_search();
                    self.transcript_dirty = true;
                    self.notify_action("Search cleared", "info");
                } else {
                    let (case_sensitive, query) = if let Some(rest) = arg
                        .strip_prefix("--case")
                        .or_else(|| arg.strip_prefix("-c"))
                    {
                        (true, rest.trim())
                    } else if let Some(rest) = arg
                        .strip_prefix("--ignore-case")
                        .or_else(|| arg.strip_prefix("-i"))
                    {
                        (false, rest.trim())
                    } else {
                        (false, arg)
                    };
                    if query.is_empty() {
                        self.notify_action("Usage: /find [--case] <query>", "warning");
                    } else {
                        self.set_search(query.to_string(), case_sensitive);
                        self.show_search_status();
                    }
                }
            }
            "/find-next" | "/find-prev" => {
                if self.search_query.is_empty() {
                    self.notify_action("No active search; use /find <query>", "warning");
                } else {
                    self.update_search_matches();
                    let len = self.search_matches.len();
                    if len == 0 {
                        self.notify_action(format!("No matches for {}", self.search_query), "info");
                    } else {
                        let current = self.search_current.unwrap_or(0);
                        let next = if command == "/find-next" {
                            (current + 1) % len
                        } else {
                            (current + len - 1) % len
                        };
                        self.search_current = Some(next);
                        self.pending_scroll_to_line = Some(self.search_matches[next].line);
                        self.dirty = true;
                        self.show_search_status();
                    }
                }
            }
            "/quit" | "/exit" => {
                self.should_quit = true;
            }
            "/sessions" => {
                self.spawn_bg(
                    "slash_sessions",
                    "session_list",
                    json!({"limit": 200}),
                    Some(arg.to_string()),
                );
            }
            "/resume" => {
                let target: Option<PathBuf> = if arg.is_empty() {
                    self.session_choices.first().map(|s| s.path.clone())
                } else if let Ok(num) = arg.parse::<usize>() {
                    self.session_choices
                        .get(num.saturating_sub(1))
                        .map(|s| s.path.clone())
                } else if Path::new(arg).is_file() {
                    Some(PathBuf::from(arg))
                } else {
                    self.session_choices
                        .iter()
                        .find(|session| session_matches_filter(session, arg))
                        .map(|session| session.path.clone())
                };
                match target {
                    Some(path) => {
                        self.save_current_session_draft();
                        self.start_switch_session(json!({"sessionPath": path.to_string_lossy()}));
                    }
                    None => {
                        if self.spawn_bg(
                            "slash_resolve_resume",
                            "session_resolve",
                            json!({"query": arg}),
                            Some(arg.to_string()),
                        ) {}
                    }
                }
            }
            "/attach" | "/file" => {
                if arg.is_empty() {
                    if self.attachment_count() == 0 {
                        self.info("No attachments. Use /attach <path>", "info");
                    } else {
                        let total = self.attachment_count();
                        let mut msg = format!("Attachments ({total}):\n");
                        let mut idx = 1usize;
                        for image in &self.pending_images {
                            msg.push_str(&format!(
                                "  {idx}. {}\n",
                                Self::attachment_kind_label_image(image)
                            ));
                            idx += 1;
                        }
                        for file in &self.pending_text_files {
                            msg.push_str(&format!(
                                "  {idx}. {}\n",
                                Self::attachment_kind_label_text(file)
                            ));
                            idx += 1;
                        }
                        msg.push_str(
                            "Use /detach <n> to remove one, /detach to clear, /attach <path> to add/replace",
                        );
                        self.info(msg, "info");
                    }
                } else if self.out_tx.is_some() {
                    self.attach_file_async(arg);
                } else {
                    self.attach_file(arg);
                }
            }
            "/detach" => {
                let total = self.attachment_count();
                if total == 0 {
                    self.notify_action("No attachments", "info");
                } else if arg.is_empty() {
                    self.pending_images.clear();
                    self.pending_text_files.clear();
                    self.notify_action("Cleared attachments", "success");
                } else if let Ok(n) = arg.parse::<usize>() {
                    match self.remove_attachment_by_index(n) {
                        Some(name) => {
                            let remaining = self.attachment_count();
                            self.notify_action(
                                format!("Removed attachment {name} ({remaining} remaining)"),
                                "success",
                            );
                        }
                        None => {
                            self.notify_action(format!("Invalid attachment number: {n}"), "error")
                        }
                    }
                } else {
                    self.notify_action("Usage: /detach [n]", "error");
                }
            }
            "/delete" => {
                if arg.is_empty() {
                    self.open_delete_current_confirmation();
                } else {
                    let target: Option<PathBuf> = if let Ok(num) = arg.parse::<usize>() {
                        self.session_choices
                            .get(num.saturating_sub(1))
                            .map(|s| s.path.clone())
                    } else if Path::new(arg).is_file() {
                        Some(PathBuf::from(arg))
                    } else {
                        self.sidebar_sessions
                            .iter()
                            .chain(self.session_choices.iter())
                            .find(|s| {
                                s.id == arg
                                    || (!arg.is_empty() && s.id.starts_with(arg))
                                    || s.path.to_string_lossy() == arg
                            })
                            .map(|s| s.path.clone())
                    };
                    match target {
                        Some(path) => {
                            let path = path.to_string_lossy().into_owned();
                            self.spawn_bg(
                                "slash_delete",
                                "session_delete",
                                json!({"sessionPath": path}),
                                Some(path),
                            );
                        }
                        None => {
                            self.spawn_bg(
                                "slash_resolve_delete",
                                "session_resolve",
                                json!({"query": arg}),
                                Some(arg.to_string()),
                            );
                        }
                    }
                }
            }
            "/models" => {
                self.spawn_session_bg("slash_models", "session_models", Value::Null, None);
            }
            "/model" => {
                if arg.is_empty() {
                    self.spawn_session_bg(
                        "slash_model_cycle",
                        "session_cycle_model",
                        Value::Null,
                        None,
                    );
                } else {
                    self.spawn_session_bg(
                        "slash_model_find",
                        "session_models",
                        Value::Null,
                        Some(arg.to_string()),
                    );
                }
            }
            "/thinking" => {
                if arg.is_empty() {
                    self.spawn_session_bg(
                        "slash_thinking_cycle",
                        "session_cycle_thinking",
                        Value::Null,
                        None,
                    );
                } else if dipi_ai::ThinkingLevel::parse(arg).is_some() {
                    self.spawn_session_bg(
                        "slash_set_thinking",
                        "session_set_thinking",
                        json!({"level": arg}),
                        Some(arg.to_string()),
                    );
                } else {
                    self.notify_action(format!("Invalid thinking level: {arg}"), "error");
                }
            }
            "/context" => {
                self.spawn_session_bg("slash_context", "session_stats", Value::Null, None);
            }
            "/compact" => {
                let instructions = if arg.is_empty() {
                    None
                } else {
                    Some(arg.to_string())
                };
                self.dirty = true;
                let session_id = self.current_session_id.clone();
                let backend = self.backend.clone();
                let args = json!({"sessionId": session_id, "customInstructions": instructions});
                tokio::spawn(async move {
                    if !args["sessionId"].as_str().unwrap_or("").is_empty() {
                        let _ = backend.request("session_compact", args).await;
                    }
                });
            }
            "/name" | "/rename" => {
                if arg.is_empty() {
                    if rename_target.is_some() {
                        self.notify_action("Enter a session name", "warning");
                    } else {
                        self.spawn_session_bg(
                            "slash_name_show",
                            "session_inspect",
                            Value::Null,
                            None,
                        );
                    }
                } else if let Some(path) = rename_target {
                    self.spawn_bg(
                        "slash_rename",
                        "session_rename",
                        json!({"sessionPath": path.to_string_lossy(), "name": arg}),
                        Some(arg.to_string()),
                    );
                } else {
                    self.spawn_session_bg(
                        "slash_set_name",
                        "session_rename",
                        json!({"name": arg}),
                        Some(arg.to_string()),
                    );
                }
            }
            "/workspace-name" => {
                if arg.is_empty() {
                    self.spawn_session_bg(
                        "slash_workspace_show",
                        "session_inspect",
                        Value::Null,
                        None,
                    );
                } else {
                    let clear = arg == "-";
                    let payload = if clear {
                        json!({"name": null})
                    } else {
                        json!({"name": arg})
                    };
                    self.spawn_session_bg(
                        "slash_set_workspace",
                        "session_set_workspace_name",
                        payload,
                        Some(arg.to_string()),
                    );
                }
            }
            "/session" => {
                self.spawn_session_bg("slash_session", "session_inspect", Value::Null, None);
            }
            "/skills" => {
                self.spawn_session_bg("slash_skills", "session_skills", Value::Null, None);
            }
            "/mcp" => {
                self.spawn_session_bg("slash_mcp", "session_mcp", Value::Null, None);
            }
            "/reload" => {
                self.spawn_session_bg(
                    "slash_reload",
                    "session_reload_resources",
                    Value::Null,
                    None,
                );
            }
            "/reconnect" => {
                self.pending_reconnect = true;
                self.notify_action("Reconnecting …", "info");
            }
            _ => {
                if self.is_compacting() {
                    self.dirty = true;
                    return;
                }
                let delivery = prompt_delivery_for(self.streaming, false);
                self.spawn_prompt(text.to_string(), delivery);
            }
        }
        self.dirty = true;
    }

    fn clear_autocomplete(&mut self) {
        self.autocomplete_items.clear();
        self.autocomplete_selected = 0;
        self.autocomplete_start = 0;
    }

    fn set_autocomplete(
        &mut self,
        kind: AutocompleteKind,
        start: usize,
        query: &str,
        items: Vec<AutocompleteItem>,
    ) {
        if items.is_empty() {
            self.clear_autocomplete();
            return;
        }
        let query = if kind == AutocompleteKind::Slash {
            query.trim_start_matches('/')
        } else {
            query.trim_start_matches('@')
        };
        let selected = items
            .iter()
            .position(|item| item.value == query)
            .or_else(|| {
                items.iter().position(|item| {
                    item.value.trim_end_matches('/') == query.trim_end_matches('/')
                        && item.value.starts_with(query)
                })
            })
            .unwrap_or(0);
        self.autocomplete_kind = kind;
        self.autocomplete_start = start;
        self.autocomplete_selected = selected;
        self.autocomplete_items = items;
    }

    fn update_autocomplete(&mut self) {
        let row = self.editor.row;
        let col = self.editor.col;
        let line = self.editor.lines.get(row).cloned().unwrap_or_default();
        let col = col.min(line.len());
        let before: String = line[..col].iter().collect();
        let trimmed = before.trim_start();
        if trimmed.starts_with('/') && !trimmed.chars().any(char::is_whitespace) {
            let leading = before
                .chars()
                .count()
                .saturating_sub(trimmed.chars().count());
            let prefix = trimmed[1..].to_string();
            let items = filter_command_items(&self.command_items, &prefix);
            self.set_autocomplete(AutocompleteKind::Slash, leading, &prefix, items);
            return;
        }
        let chars: Vec<char> = before.chars().collect();
        let mut start = chars.len();
        while start > 0 && !chars[start - 1].is_whitespace() {
            start -= 1;
        }
        let token: String = chars[start..].iter().collect();
        if let Some(query) = token.strip_prefix('@') {
            let items = filter_file_items(&self.workspace_dirs, &self.workspace_files, query, true);
            self.set_autocomplete(AutocompleteKind::File, start, query, items);
            return;
        }
        if !token.is_empty() && (token.contains('/') || token.starts_with('.')) {
            let items =
                filter_file_items(&self.workspace_dirs, &self.workspace_files, &token, false);
            self.set_autocomplete(AutocompleteKind::File, start, &token, items);
            return;
        }
        self.clear_autocomplete();
    }

    fn accept_autocomplete(&mut self) {
        let Some(item) = self
            .autocomplete_items
            .get(self.autocomplete_selected)
            .cloned()
        else {
            self.clear_autocomplete();
            return;
        };
        let kind = self.autocomplete_kind;
        let start = self.autocomplete_start;
        let row = self.editor.row;
        let line = &mut self.editor.lines[row];
        let col = self.editor.col.min(line.len());
        if start <= col {
            let replacement = if kind == AutocompleteKind::Slash {
                format!("/{} ", item.value)
            } else if item.is_dir {
                item.value.clone()
            } else {
                format!("{} ", item.value)
            };
            let replacement_chars: Vec<char> = replacement.chars().collect();
            let new_col = start + replacement_chars.len();
            line.splice(start..col, replacement_chars);
            self.editor.col = new_col;
        }
        self.clear_autocomplete();
        self.dirty = true;
        if kind == AutocompleteKind::File && item.is_dir {
            self.update_autocomplete();
        }
    }

    fn attach_file(&mut self, raw: &str) {
        let Some(target) = parse_attach_path(raw) else {
            self.notify_action("Attach failed: empty path", "error");
            self.dirty = true;
            return;
        };
        let cwd = if !self.workspace_cwd.is_empty() {
            PathBuf::from(&self.workspace_cwd)
        } else {
            std::env::current_dir().unwrap_or_default()
        };
        let path = dipi_core::config::normalize_path(Path::new(&target), &cwd);
        let loaded = load_attachment(&path);
        self.apply_attachment_result(loaded);
    }

    fn apply_attachment_result(&mut self, loaded: Result<LoadedAttachment, String>) {
        match loaded {
            Ok(LoadedAttachment::Image(image)) => {
                let name = image.name.clone();
                let replaced = self
                    .pending_images
                    .iter()
                    .position(|existing| existing.name == name)
                    .map(|idx| {
                        self.pending_images.remove(idx);
                        true
                    })
                    .or_else(|| {
                        self.pending_text_files
                            .iter()
                            .position(|existing| existing.name == name)
                            .map(|idx| {
                                self.pending_text_files.remove(idx);
                                true
                            })
                    })
                    .unwrap_or(false);
                let detail = Self::attachment_kind_label_image(&image);
                self.pending_images.push(image);
                if replaced {
                    self.notify_action(format!("Replaced attachment {detail}"), "success");
                } else {
                    self.notify_action(format!("Attached {detail}"), "success");
                }
            }
            Ok(LoadedAttachment::Text(file)) => {
                let name = file.name.clone();
                let replaced = self
                    .pending_text_files
                    .iter()
                    .position(|existing| existing.name == name)
                    .map(|idx| {
                        self.pending_text_files.remove(idx);
                        true
                    })
                    .or_else(|| {
                        self.pending_images
                            .iter()
                            .position(|existing| existing.name == name)
                            .map(|idx| {
                                self.pending_images.remove(idx);
                                true
                            })
                    })
                    .unwrap_or(false);
                let detail = Self::attachment_kind_label_text(&file);
                self.pending_text_files.push(file);
                if replaced {
                    self.notify_action(format!("Replaced attachment {detail}"), "success");
                } else {
                    self.notify_action(format!("Attached {detail}"), "success");
                }
            }
            Err(e) => {
                self.notify_action(format!("Attach failed: {e}"), "error");
            }
        }
        self.dirty = true;
    }

    fn attachment_count(&self) -> usize {
        self.pending_images.len() + self.pending_text_files.len()
    }

    fn attachment_kind_label_image(image: &PendingImage) -> String {
        format!(
            "[image] {} ({}, {})",
            image.name,
            image.mime_type,
            format_file_size(image.size)
        )
    }

    fn attachment_kind_label_text(file: &PendingTextFile) -> String {
        format!(
            "[file] {}{} ({})",
            file.name,
            if file.truncated { " (truncated)" } else { "" },
            format_file_size(file.size)
        )
    }

    fn attachment_detail_list(&self) -> String {
        let mut parts = Vec::new();
        for image in &self.pending_images {
            parts.push(Self::attachment_kind_label_image(image));
        }
        for file in &self.pending_text_files {
            parts.push(Self::attachment_kind_label_text(file));
        }
        parts.join(" · ")
    }

    fn attachment_preview_block(&self, main_w: usize) -> Vec<String> {
        if self.attachment_count() == 0 || main_w == 0 {
            return Vec::new();
        }
        let raw = sanitize_control_chars(&dipi_ai::redact::redact_sensitive(&format!(
            " Attachments: {}",
            self.attachment_detail_list()
        )));
        let mut lines = wrap_text(&raw, main_w);
        if lines.is_empty() {
            lines.push(String::new());
        }
        if lines.len() > 3 {
            lines.truncate(3);
            let last = lines.pop().unwrap_or_default();
            let truncated = format!("{} …", truncate_chars(&last, main_w.saturating_sub(2)));
            lines.push(truncated);
        }
        lines
            .into_iter()
            .map(|line| {
                format!(
                    "{ATTACHMENT_PREVIEW_STYLE}{}{RESET}",
                    pad_display(&line, main_w)
                )
            })
            .collect()
    }

    fn remove_attachment_by_index(&mut self, index: usize) -> Option<String> {
        if index == 0 || index > self.attachment_count() {
            return None;
        }
        if index <= self.pending_images.len() {
            Some(self.pending_images.remove(index - 1).name)
        } else {
            Some(
                self.pending_text_files
                    .remove(index - 1 - self.pending_images.len())
                    .name,
            )
        }
    }

    fn prompt_payload_estimated_bytes(&self, message: &str) -> usize {
        use dipi_client::presentation::attachments::{MAX_IMAGE_BYTES, base64_encoded_len};
        let mut total = message.len().saturating_add(2048);
        for file in &self.pending_text_files {
            total = total
                .saturating_add(file.name.len())
                .saturating_add(file.content.len())
                .saturating_add(64);
        }
        for image in &self.pending_images {
            let encoded_len = image
                .data
                .len()
                .max(base64_encoded_len(image.size.min(MAX_IMAGE_BYTES)));
            total = total
                .saturating_add(image.name.len())
                .saturating_add(image.mime_type.len())
                .saturating_add(encoded_len)
                .saturating_add(128);
        }
        total
    }

    fn validate_prompt_payload_size(&self, text: &str) -> Result<(), String> {
        use dipi_client::presentation::attachments::{
            MAX_IMAGE_BYTES, MAX_PROMPT_FRAME_BYTES, base64_encoded_len,
        };
        let max_b64 = base64_encoded_len(MAX_IMAGE_BYTES);
        for image in &self.pending_images {
            if image.size > MAX_IMAGE_BYTES || image.data.len() > max_b64 {
                return Err(format!(
                    "Image {} is too large ({} raw / {} base64; max 10 MB raw, {} base64); compress or remove it before sending",
                    image.name,
                    format_file_size(image.size),
                    format_file_size(image.data.len() as u64),
                    format_file_size(max_b64 as u64)
                ));
            }
        }
        let estimated = self.prompt_payload_estimated_bytes(text);
        if estimated > MAX_PROMPT_FRAME_BYTES {
            return Err(format!(
                "Prompt too large after base64 encoding (~{} > {}); compress or remove attachments",
                format_file_size(estimated as u64),
                format_file_size(MAX_PROMPT_FRAME_BYTES as u64)
            ));
        }
        Ok(())
    }

    fn spawn_prompt(&mut self, text: String, delivery: PromptDelivery) {
        let has_text = !text.trim().is_empty();
        let has_attachments = self.attachment_count() > 0;
        if !has_text && !has_attachments {
            return;
        }
        if let Err(message) = self.validate_prompt_payload_size(&text) {
            self.notify_action(message, "error");
            self.dirty = true;
            return;
        }
        let mut message = String::new();
        for file in self.pending_text_files.drain(..) {
            message.push_str(&format!(
                "<file name=\"{}\">\n{}\n</file>\n",
                file.name, file.content
            ));
        }
        message.push_str(&text);
        let image_count = self.pending_images.len();
        let images: Vec<Value> = self
            .pending_images
            .drain(..)
            .map(|image| {
                json!({
                    "data": image.data,
                    "mimeType": image.mime_type,
                })
            })
            .collect();
        let mut payload = prompt_request_payload(message, images, delivery.send_mode());
        // Show the initial "Waiting for model" placeholder immediately, before the
        // backend emits its first event.
        self.streaming = true;
        self.dirty = true;
        self.transcript_dirty = true;
        if self.out_tx.is_some() {
            let op_id = uuid::Uuid::new_v4().simple().to_string();
            if delivery == PromptDelivery::Normal && has_text {
                self.entries.push(Entry::User {
                    text: text.clone(),
                    image_count,
                });
                self.optimistic_pending.push((op_id.clone(), text.clone()));
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("clientOpId".into(), json!(op_id));
                }
            }
            let context = json!({"op_id": op_id, "text": text}).to_string();
            self.spawn_session_bg("prompt", "session_send", payload, Some(context));
            return;
        }
        let backend = self.backend.clone();
        let session_id = self.current_session_id.clone();
        let mut v2_payload = payload.clone();
        if let Some(obj) = v2_payload.as_object_mut() {
            obj.insert("sessionId".into(), json!(session_id));
        }
        tokio::spawn(async move {
            let _ = backend.request("session_send", v2_payload).await;
        });
    }

    fn submit_editor(&mut self, as_queue: bool) {
        let current = self.editor.text();
        let has_content = !current.trim().is_empty() || self.attachment_count() > 0;
        let is_slash = current.trim_start().starts_with('/');
        if !is_slash && self.is_compacting() {
            // Keep the draft intact while compaction is running; the user may
            // keep typing, but messages cannot be sent until it completes.
            self.dirty = true;
            return;
        }
        if self.streaming
            && has_content
            && !is_slash
            && self.pending_prompts.len() >= MAX_PENDING_PROMPTS
        {
            self.status_message = "Cannot queue: pending limit reached (max 5)".into();
            self.dirty = true;
            return;
        }
        if has_content
            && !is_slash
            && let Err(message) = self.validate_prompt_payload_size(&current)
        {
            self.notify_action(message, "error");
            self.dirty = true;
            return;
        }
        let text = self.editor.take();
        if text.trim().is_empty() && self.attachment_count() == 0 {
            return;
        }
        if text.trim_start().starts_with('/') {
            self.pending_slash = Some(text);
        } else {
            self.jump_to_bottom();
            let delivery = prompt_delivery_for(self.streaming, as_queue);
            self.spawn_prompt(text, delivery);
        }
    }

    fn delete_selected_editor_text(&mut self) -> bool {
        let Some(selection) = self
            .selection
            .as_ref()
            .filter(|selection| selection.finished)
        else {
            return false;
        };
        let Some((start, end)) =
            editor_selection_char_range(selection, &self.editor_row_geometries, &self.editor.lines)
        else {
            return false;
        };
        self.editor.delete_range(start.0, start.1, end.0, end.1);
        self.selection = None;
        true
    }

    fn selection_bounds_for_point(&self, x: usize, y: usize, cols: usize) -> (usize, usize) {
        let (min_col, mut max_col) = selection_pane_bounds_with(x, cols, &self.layout_prefs);
        let (sidebar_w, main_w) = self.layout_widths(cols);
        // The main transcript selection reserves the scrollbar gutter column,
        // but editor rows have no scrollbar and use the full bordered width.
        if x > sidebar_w
            && self
                .editor_row_geometries
                .iter()
                .any(|geometry| geometry.screen_row == y)
        {
            let editor_end = if sidebar_w > 0 {
                sidebar_w.saturating_add(1).saturating_add(main_w)
            } else {
                main_w
            };
            max_col = max_col.max(editor_end.min(cols));
        }
        (min_col.max(1), max_col)
    }

    fn place_editor_cursor_from_click(&mut self, x: usize, y: usize) -> bool {
        if !self.has_session() {
            return false;
        }
        let cols = terminal_size().0.max(20);
        let (sidebar_w, main_w) = self.layout_widths(cols);
        let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
        let Some((row, col)) = editor_cursor_at_screen_pos(
            x,
            y,
            &self.editor_row_geometries,
            &self.editor.lines,
            main_x + 1,
            main_x + main_w,
        ) else {
            return false;
        };
        self.editor.row = row.min(self.editor.lines.len().saturating_sub(1));
        self.editor.col = col.min(self.editor.lines[self.editor.row].len());
        self.dirty = true;
        true
    }

    fn handle_key(&mut self, key: Key) {
        if let Key::MouseMove { x, y } = key {
            let raw = clamp_screen_pos(x, y);
            self.update_hover(raw.col, raw.row);
            return;
        }
        self.dirty = true;
        if self.delete_confirm_modal.is_some()
            && !matches!(
                key,
                Key::MouseDown { .. } | Key::MouseDrag { .. } | Key::MouseUp { .. }
            )
        {
            self.handle_delete_confirm_key(key);
            return;
        }
        if self.question_modal.is_some()
            && !matches!(
                key,
                Key::MouseDown { .. } | Key::MouseDrag { .. } | Key::MouseUp { .. }
            )
        {
            self.handle_question_key(key);
            return;
        }
        if self.keyboard_selecting {
            self.handle_keyboard_selection_key(key);
            return;
        }
        if matches!(key, Key::CtrlT) {
            self.begin_keyboard_transcript_selection();
            return;
        }
        if matches!(key, Key::CtrlB) {
            let (cols, _) = terminal_size();
            let (sidebar_w, _) = self.layout_widths(cols.max(20));
            if sidebar_w == 0 {
                self.notify_action("Sidebar is hidden at this width", "warning");
            } else {
                self.sidebar_focused = !self.sidebar_focused;
                if self.sidebar_focused {
                    self.clear_autocomplete();
                    self.selection = None;
                    if let Some(idx) = self
                        .sidebar_sessions
                        .iter()
                        .position(|session| self.is_current_session(session))
                    {
                        self.sidebar_keyboard_index = idx;
                    } else {
                        self.sidebar_keyboard_index = self
                            .sidebar_keyboard_index
                            .min(self.sidebar_sessions.len().saturating_sub(1));
                    }
                    self.status_message =
                        "Sidebar focused: Up/Down select, Enter open, Esc back".into();
                }
            }
            self.dirty = true;
            return;
        }
        if self.sidebar_focused {
            match key {
                Key::Up => {
                    self.sidebar_keyboard_index = self.sidebar_keyboard_index.saturating_sub(1);
                    self.dirty = true;
                    return;
                }
                Key::Down => {
                    let filtered_len = self.sidebar_filtered().len();
                    if self.sidebar_keyboard_index + 1 < filtered_len {
                        self.sidebar_keyboard_index += 1;
                    }
                    self.dirty = true;
                    return;
                }
                Key::Enter => {
                    let target = self
                        .sidebar_filtered()
                        .get(self.sidebar_keyboard_index)
                        .map(|session| session.path.clone());
                    if let Some(path) = target {
                        self.pending_action = Some(SidebarAction::SwitchSession(path));
                        self.sidebar_focused = false;
                        self.sidebar_filter.clear();
                    }
                    self.dirty = true;
                    return;
                }
                Key::Esc => {
                    if self.sidebar_filter.is_empty() {
                        self.sidebar_focused = false;
                    } else {
                        self.sidebar_filter.clear();
                        self.sidebar_keyboard_index = 0;
                        self.session_scroll = 0;
                    }
                    self.dirty = true;
                    return;
                }
                Key::Char(c) if !c.is_control() => {
                    self.sidebar_filter.push(c);
                    self.sidebar_keyboard_index = 0;
                    self.session_scroll = 0;
                    self.dirty = true;
                    return;
                }
                Key::Backspace => {
                    self.sidebar_filter.pop();
                    self.sidebar_keyboard_index = 0;
                    self.session_scroll = 0;
                    self.dirty = true;
                    return;
                }
                Key::Paste(text) => {
                    for c in text.chars() {
                        if !c.is_control() && c != '\n' && c != '\r' {
                            self.sidebar_filter.push(c);
                        }
                    }
                    self.sidebar_keyboard_index = 0;
                    self.session_scroll = 0;
                    self.dirty = true;
                    return;
                }
                Key::CtrlR => {
                    let target = self
                        .sidebar_filtered()
                        .get(self.sidebar_keyboard_index)
                        .map(|session| (*session).clone());
                    if let Some(session) = target {
                        self.sidebar_focused = false;
                        self.sidebar_filter.clear();
                        self.clear_autocomplete();
                        self.rename_target = Some(session.path.clone());
                        self.editor.set_text("/name ");
                        self.status_message = format!(
                            "Rename {}: enter a name and press Enter",
                            session_display_title(&session)
                        );
                    }
                    self.dirty = true;
                    return;
                }
                Key::Delete => {
                    let target = self
                        .sidebar_filtered()
                        .get(self.sidebar_keyboard_index)
                        .map(|session| (*session).clone());
                    if let Some(session) = target {
                        if !self.is_current_session(&session) && session.streaming {
                            self.notify_action("Cannot delete a streaming session", "error");
                        } else {
                            let label = session_display_title(&session);
                            self.sidebar_focused = false;
                            self.sidebar_filter.clear();
                            self.open_delete_confirmation_for(session.path.clone(), label);
                        }
                    }
                    self.dirty = true;
                    return;
                }
                Key::MouseDown { .. }
                | Key::MouseDrag { .. }
                | Key::MouseUp { .. }
                | Key::MouseMove { .. }
                | Key::WheelUp { .. }
                | Key::WheelDown { .. }
                | Key::CtrlQ
                | Key::CtrlC
                | Key::CtrlN => {}
                _ => return,
            }
        }
        if !self.has_session() {
            match &key {
                Key::MouseDown { .. }
                | Key::MouseDrag { .. }
                | Key::MouseUp { .. }
                | Key::WheelUp { .. }
                | Key::WheelDown { .. } => {}
                Key::CtrlN => {
                    self.pending_action = Some(SidebarAction::NewSession);
                    return;
                }
                Key::CtrlR => {
                    self.pending_action = Some(SidebarAction::ResumeRecent);
                    return;
                }
                Key::CtrlQ | Key::CtrlC => {
                    self.should_quit = true;
                    return;
                }
                _ => return,
            }
        }
        if !matches!(
            key,
            Key::MouseDown { .. } | Key::MouseDrag { .. } | Key::MouseUp { .. }
        ) {
            self.resize_drag = None;
            if matches!(key, Key::Backspace | Key::Delete) && self.delete_selected_editor_text() {
                self.update_autocomplete();
                return;
            }
            self.selection = None;
        }
        if !self.autocomplete_items.is_empty() {
            match &key {
                Key::Up => {
                    self.autocomplete_selected = self.autocomplete_selected.saturating_sub(1);
                    return;
                }
                Key::Down => {
                    if self.autocomplete_selected + 1 < self.autocomplete_items.len() {
                        self.autocomplete_selected += 1;
                    }
                    return;
                }
                Key::Tab => {
                    self.accept_autocomplete();
                    return;
                }
                Key::Enter => {
                    let submit_slash = self.autocomplete_kind == AutocompleteKind::Slash;
                    self.accept_autocomplete();
                    if submit_slash {
                        let text = self.editor.take();
                        if !text.trim().is_empty() {
                            self.pending_slash = Some(text);
                        }
                    }
                    return;
                }
                Key::Esc => {
                    self.clear_autocomplete();
                    return;
                }
                _ => {}
            }
        }
        match key {
            Key::CtrlQ => {
                self.should_quit = true;
            }
            Key::CtrlC => {
                if self.streaming {
                    let backend = self.backend.clone();
                    let session_id = self.current_session_id.clone();
                    tokio::spawn(async move {
                        let _ = backend
                            .request(
                                "session_abort",
                                json!({"sessionId": session_id, "scope": "all"}),
                            )
                            .await;
                    });
                    self.status_message = "Cancelling generation …".into();
                } else if !self.editor.is_empty() {
                    self.editor.clear();
                    self.status_message = "Input cleared".into();
                } else {
                    self.should_quit = true;
                }
            }
            Key::Esc => {
                if self.streaming {
                    let backend = self.backend.clone();
                    let session_id = self.current_session_id.clone();
                    tokio::spawn(async move {
                        let _ = backend
                            .request(
                                "session_abort",
                                json!({"sessionId": session_id, "scope": "all"}),
                            )
                            .await;
                    });
                    self.status_message = "Cancelling generation …".into();
                }
            }
            Key::CtrlB | Key::CtrlT => {}
            Key::CtrlF => {
                self.clear_autocomplete();
                self.rename_target = None;
                self.editor.set_text("/find ");
                self.status_message = "Enter a search query and press Enter".into();
            }
            Key::CtrlN => {
                self.sidebar_focused = false;
                self.sidebar_filter.clear();
                self.pending_action = Some(SidebarAction::NewSession);
            }
            Key::CtrlU => {
                if let Some(path) = self.next_attention_session_path() {
                    self.pending_action = Some(SidebarAction::SwitchSession(path));
                } else {
                    self.notify_action("No unread or streaming sessions", "info");
                }
            }
            Key::CtrlP => {
                self.pending_slash = Some("/model".into());
                self.status_message = "Cycling model …".into();
            }
            Key::CtrlR => {
                self.clear_autocomplete();
                self.rename_target = None;
                self.editor.set_text("/name ");
                self.status_message = "Enter a session name and press Enter".into();
            }
            Key::CtrlG | Key::JumpBottom => {
                self.jump_to_bottom();
                self.status_message = "Jumped to latest output".into();
            }
            Key::ShiftTab => {
                self.pending_slash = Some("/thinking".into());
                self.status_message = "Cycling thinking level …".into();
            }
            Key::CtrlO => {
                self.toggle_visible_folds();
            }
            Key::MouseDown { x, y } => {
                self.editor.clear_selection();
                let raw = clamp_screen_pos(x, y);
                let (cols, rows) = terminal_size();
                let cols = cols.max(20);
                let rows = rows.max(1);
                if self.hit_bottom_button(raw.col, raw.row) {
                    self.jump_to_bottom();
                    self.status_message = "Jumped to latest output".into();
                    self.selection = None;
                    self.dirty = true;
                    return;
                }
                if let Some(handle) = self.divider_hit_at(raw.col, raw.row, cols, rows) {
                    self.selection = None;
                    self.resize_drag = Some(handle);
                    self.hover_divider = Some(HoverDivider {
                        handle,
                        x: raw.col,
                        y: raw.row,
                    });
                    self.dirty = true;
                    return;
                }
                if self.start_scrollbar_drag(raw.col, raw.row, cols, rows) {
                    return;
                }
                let (sidebar_w, main_w) = self.layout_widths(cols);
                let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
                let right_border_col = main_x + main_w + 1;
                if raw.col > right_border_col {
                    if let Some(group) = self.right_panel_hit_at(raw.col, raw.row) {
                        self.toggle_right_panel_group(group);
                    }
                    self.selection = None;
                    self.dirty = true;
                    return;
                }
                let (min_col, max_col) = self.selection_bounds_for_point(raw.col, raw.row, cols);
                let anchor = ScreenPos {
                    row: raw.row,
                    col: raw.col.clamp(min_col, max_col),
                };
                self.selection = Some(TextSelection {
                    anchor,
                    focus: anchor,
                    finished: false,
                    min_col,
                    max_col,
                });
            }
            Key::MouseDrag { x, y } => {
                let raw = clamp_screen_pos(x, y);
                let (cols, rows) = terminal_size();
                let cols = cols.max(20);
                let rows = rows.max(1);
                if let Some(handle) = self.resize_drag {
                    self.apply_resize_drag(handle, raw.col, raw.row, cols, rows);
                    self.hover_divider = Some(HoverDivider {
                        handle,
                        x: raw.col,
                        y: raw.row,
                    });
                    return;
                }
                if self.scrollbar_drag.is_some() {
                    self.update_scrollbar_drag(raw.row, cols, rows);
                    self.hover_scrollbar = true;
                    self.dirty = true;
                    return;
                }
                if let Some(selection) = &mut self.selection
                    && !selection.finished
                {
                    selection.focus = ScreenPos {
                        row: raw.row,
                        col: raw.col.clamp(selection.min_col, selection.max_col),
                    };
                }
            }
            Key::MouseUp { x, y } => {
                let raw = clamp_screen_pos(x, y);
                if let Some(handle) = self.resize_drag.take() {
                    let (cols, rows) = terminal_size();
                    let cols = cols.max(20);
                    let rows = rows.max(1);
                    self.apply_resize_drag(handle, raw.col, raw.row, cols, rows);
                    self.hover_divider = None;
                    self.tui_state.layout = self.layout_prefs.clone();
                    if let Err(e) = save_tui_state_in(&self.agent_dir, &self.tui_state) {
                        self.status_message = format!("Layout save failed: {e}");
                    } else {
                        let metrics = layout_metrics(cols, &self.layout_prefs);
                        let (_, main_w) = (metrics.sidebar_w, metrics.main_w);
                        let editor_rows = self.editor_rows_now(main_w, rows);
                        self.status_message = match handle {
                            ResizeHandle::Input => {
                                format!("Layout saved: input box {editor_rows} rows")
                            }
                            _ => format!(
                                "Layout saved: sidebar {} · right panel {}",
                                metrics.sidebar_w, metrics.right_w
                            ),
                        };
                    }
                    self.update_hover(raw.col, raw.row);
                    return;
                }
                if self.scrollbar_drag.take().is_some() {
                    self.update_hover(raw.col, raw.row);
                    self.dirty = true;
                    return;
                }
                let Some(mut selection) = self.selection.take() else {
                    return;
                };
                if selection.finished {
                    self.selection = Some(selection);
                    return;
                }
                selection.focus = ScreenPos {
                    row: raw.row,
                    col: raw.col.clamp(selection.min_col, selection.max_col),
                };
                if selection.anchor == selection.focus {
                    self.selection = None;
                    self.handle_click(raw.col, raw.row);
                } else {
                    let text = extract_selected_text_with_metadata(
                        &self.prev_frame,
                        &selection,
                        &self.last_copy_prefix_ends,
                        &self.last_copy_content_ends,
                        &self.last_copy_join_previous,
                        &self.last_copy_skip,
                        &self.last_copy_skip_ranges,
                    );
                    if text.is_empty() {
                        self.selection = None;
                    } else {
                        selection.finished = true;
                        self.selection = Some(selection);
                        match self.deliver_clipboard(&text) {
                            Ok(()) => {
                                self.push_notification(
                                    NotificationKey::Copied,
                                    COPIED_NOTICE,
                                    NotificationLevel::Success,
                                    Some(COPIED_NOTIFICATION_TTL),
                                );
                            }
                            Err(error) => {
                                self.notify_action(
                                    format!(
                                        "Copy failed: {}",
                                        dipi_ai::redact::redact_sensitive(&error)
                                    ),
                                    "error",
                                );
                            }
                        }
                    }
                }
            }
            Key::CtrlZ => {
                self.clear_autocomplete();
                self.editor.undo();
            }
            Key::CtrlY => {
                self.clear_autocomplete();
                self.editor.redo();
            }
            Key::CtrlLeft => {
                self.clear_autocomplete();
                self.editor.word_left();
            }
            Key::CtrlRight => {
                self.clear_autocomplete();
                self.editor.word_right();
            }
            Key::ShiftLeft => {
                self.clear_autocomplete();
                self.editor.shift_left();
            }
            Key::ShiftRight => {
                self.clear_autocomplete();
                self.editor.shift_right();
            }
            Key::ShiftUp => {
                self.clear_autocomplete();
                self.editor.shift_up();
            }
            Key::ShiftDown => {
                self.clear_autocomplete();
                self.editor.shift_down();
            }
            Key::ShiftHome => {
                self.clear_autocomplete();
                self.editor.shift_home();
            }
            Key::ShiftEnd => {
                self.clear_autocomplete();
                self.editor.shift_end();
            }
            Key::Enter => self.submit_editor(false),
            Key::CtrlEnter | Key::CtrlE => self.submit_editor(true),
            Key::Newline => self.editor.newline(),
            Key::Char(c) => self.editor.insert_char(c),
            Key::Paste(text) => {
                if text.is_empty() {
                    self.editor.clear();
                } else {
                    self.editor.insert_str(&text);
                }
            }
            Key::Backspace => self.editor.backspace(),
            Key::Delete => self.editor.delete(),
            Key::Left => self.editor.move_left(),
            Key::Right => self.editor.move_right(),
            Key::Up => {
                self.editor.arrow_up();
                self.clear_autocomplete();
                return;
            }
            Key::Down => {
                self.editor.arrow_down();
                self.clear_autocomplete();
                return;
            }
            Key::PageUp => {
                self.scroll_transcript(-10);
            }
            Key::PageDown => {
                self.scroll_transcript(10);
            }
            Key::WheelUp { x, y } => {
                let cols = terminal_size().0.max(20);
                let (sidebar_w, main_w) = self.layout_widths(cols);
                let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
                let right_border_col = main_x + main_w + 1;
                if x > right_border_col {
                    let _ = y;
                    self.scroll_right_panel(-3);
                } else if sidebar_w > 0 && x <= sidebar_w + 1 {
                    let _ = y;
                    self.session_scroll = self.session_scroll.saturating_sub(3);
                } else {
                    self.scroll_transcript(-3);
                }
            }
            Key::WheelDown { x, y } => {
                let cols = terminal_size().0.max(20);
                let (sidebar_w, main_w) = self.layout_widths(cols);
                let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
                let right_border_col = main_x + main_w + 1;
                if x > right_border_col {
                    let _ = y;
                    self.scroll_right_panel(3);
                } else if sidebar_w > 0 && x <= sidebar_w + 1 {
                    let _ = y;
                    self.session_scroll = self.session_scroll.saturating_add(3);
                } else {
                    self.scroll_transcript(3);
                }
            }
            Key::Home => self.editor.home(),
            Key::End => self.editor.end(),
            Key::MouseMove { .. } => {}
            Key::Tab => {
                self.editor.insert_char(' ');
                self.editor.insert_char(' ');
            }
        }
        self.update_autocomplete();
    }

    fn queue_question_answer(&mut self, answer: Option<String>, cancelled: bool) {
        let Some(modal) = &self.question_modal else {
            return;
        };
        if answer.is_none() && !cancelled {
            return;
        }
        self.pending_question_answer = Some(QuestionAction {
            question_id: modal.question_id.clone(),
            answer,
            cancelled,
        });
        self.status_message = "Submitting answer …".into();
        self.dirty = true;
    }

    fn open_delete_current_confirmation(&mut self) {
        if self.current_session_file.is_empty() {
            self.notify_action("Current session has no session file to delete", "error");
            return;
        }
        let path = PathBuf::from(&self.current_session_file);
        let label = if self.current_session_label.trim().is_empty() {
            path.file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "Current session".into())
        } else {
            self.current_session_label.clone()
        };
        self.open_delete_confirmation_for(path, label);
    }

    fn open_delete_confirmation_for(&mut self, path: PathBuf, label: String) {
        if self.question_modal.is_some() {
            self.notify_action("Answer or cancel the pending question first", "error");
            return;
        }
        self.autocomplete_items.clear();
        self.selection = None;
        self.hover_divider = None;
        self.hover_sidebar_row = None;
        self.hover_scrollbar = false;
        self.delete_confirm_hit_rows.clear();
        self.delete_confirm_modal = Some(DeleteConfirmModal {
            path,
            label,
            selected: 0,
        });
        self.status_message = "Confirm session deletion".into();
        self.dirty = true;
    }

    fn cancel_delete_confirmation(&mut self) {
        self.delete_confirm_modal = None;
        self.delete_confirm_hit_rows.clear();
        self.status_message = "Delete cancelled".into();
        self.dirty = true;
    }

    fn confirm_delete_confirmation(&mut self) {
        let Some(modal) = self.delete_confirm_modal.take() else {
            return;
        };
        self.delete_confirm_hit_rows.clear();
        self.pending_delete_session = Some(modal.path);
        self.status_message = "Deleting session …".into();
        self.dirty = true;
    }

    fn handle_delete_confirm_key(&mut self, key: Key) {
        let mut cancel = false;
        let mut confirm = false;
        if let Some(modal) = self.delete_confirm_modal.as_mut() {
            match key {
                Key::Left | Key::Right | Key::Up | Key::Down | Key::Tab | Key::ShiftTab => {
                    modal.selected = usize::from(modal.selected == 0);
                }
                Key::Enter => {
                    if modal.selected == 1 {
                        confirm = true;
                    } else {
                        cancel = true;
                    }
                }
                Key::Esc | Key::CtrlC => cancel = true,
                Key::Char('y' | 'Y') => confirm = true,
                Key::Char('n' | 'N') => cancel = true,
                _ => {}
            }
        }
        if confirm {
            self.confirm_delete_confirmation();
        } else if cancel {
            self.cancel_delete_confirmation();
        }
    }

    fn handle_question_key(&mut self, key: Key) {
        if self.pending_question_answer.is_some() {
            return;
        }
        let mut submit: Option<(Option<String>, bool)> = None;
        if let Some(modal) = self.question_modal.as_mut() {
            let custom_index = modal.options.len();
            match key {
                Key::Up => {
                    modal.selected = modal.selected.saturating_sub(1);
                    if modal.selected < custom_index {
                        modal.input_mode = false;
                    }
                }
                Key::Down => {
                    modal.selected = (modal.selected + 1).min(custom_index);
                    if modal.selected < custom_index {
                        modal.input_mode = false;
                    }
                }
                Key::Enter => {
                    if modal.input_mode {
                        let answer = modal.input.trim();
                        if !answer.is_empty() {
                            submit = Some((Some(answer.to_string()), false));
                        }
                    } else if modal.selected < modal.options.len() {
                        submit = Some((Some(modal.options[modal.selected].clone()), false));
                    } else {
                        modal.input_mode = true;
                    }
                }
                Key::Esc => {
                    if modal.input_mode {
                        modal.input_mode = false;
                        modal.input.clear();
                    } else {
                        submit = Some((None, true));
                    }
                }
                Key::CtrlC => {
                    submit = Some((None, true));
                }
                Key::Backspace => {
                    if modal.input_mode {
                        modal.input.pop();
                    }
                }
                Key::Char(c) => {
                    modal.selected = custom_index;
                    modal.input_mode = true;
                    modal.input.push(c);
                }
                Key::Paste(text) if !text.is_empty() => {
                    modal.selected = custom_index;
                    modal.input_mode = true;
                    modal.input.push_str(&text);
                }
                _ => {}
            }
        }
        if let Some((answer, cancelled)) = submit {
            self.queue_question_answer(answer, cancelled);
        }
    }

    fn toggle_visible_folds(&mut self) {
        let visible_blocks: HashSet<usize> = self.fold_hit_rows.values().copied().collect();
        let visible_tools: HashSet<usize> = self.tool_fold_hit_rows.values().copied().collect();
        let visible_thinking: HashSet<usize> =
            self.thinking_fold_hit_rows.values().copied().collect();
        let _ = toggle_visible_fold_overrides(
            &visible_blocks,
            &visible_tools,
            &visible_thinking,
            self.details_expanded,
            &mut self.fold_overrides,
            &mut self.tool_overrides,
            &mut self.thinking_overrides,
        );
        self.transcript_dirty = true;
        self.dirty = true;
    }

    fn cancel_pending_prompt(&mut self, index: usize) {
        let Some(prompt) = self.pending_prompts.get(index).cloned() else {
            return;
        };
        let backend = self.backend.clone();
        let session_id = self.current_session_id.clone();
        let args = json!({
            "sessionId": session_id,
            "action": "cancel",
            "kind": if prompt.kind.rpc_kind() == "steer" { "steer" } else { "follow_up" },
            "queueId": prompt.id,
        });
        tokio::spawn(async move {
            let _ = backend.request("session_queue", args).await;
        });
    }

    fn handle_click(&mut self, x: usize, y: usize) {
        if self.delete_confirm_modal.is_some() {
            if let Some((_, _, _, idx)) = self
                .delete_confirm_hit_rows
                .iter()
                .copied()
                .find(|(row, start, end, _)| *row == y && x >= *start && x <= *end)
            {
                if idx == 1 {
                    self.confirm_delete_confirmation();
                } else {
                    self.cancel_delete_confirmation();
                }
            }
            return;
        }
        if self.question_modal.is_some() {
            if let Some(idx) = self.question_hit_rows.get(&y).copied()
                && let Some(modal) = self.question_modal.as_mut()
            {
                if idx < modal.options.len() {
                    let answer = modal.options[idx].clone();
                    self.queue_question_answer(Some(answer), false);
                } else {
                    modal.selected = modal.options.len();
                    modal.input_mode = true;
                }
            }
            return;
        }
        if let Some(group) = self.right_panel_hit_at(x, y) {
            self.toggle_right_panel_group(group);
            return;
        }
        if let Some((start, end, index)) = self.pending_cancel_hit_rows.get(&y).copied()
            && x >= start
            && x <= end
        {
            self.cancel_pending_prompt(index);
            return;
        }
        if self.hit_bottom_button(x, y) {
            self.jump_to_bottom();
            self.status_message = "Jumped to latest output".into();
            return;
        }
        if let Some(idx) = self.autocomplete_hit_rows.get(&y).copied() {
            if idx < self.autocomplete_items.len() {
                self.autocomplete_selected = idx;
                self.accept_autocomplete();
            }
            return;
        }
        if self.place_editor_cursor_from_click(x, y) {
            return;
        }
        let cols = terminal_size().0.max(20);
        let (sidebar_w, _) = self.layout_widths(cols);
        if sidebar_w > 0 && x <= sidebar_w + 1 {
            if let Some((row, start, end)) = self.new_session_hit
                && y == row
                && x >= start
                && x <= end
            {
                self.pending_action = Some(SidebarAction::NewSession);
                return;
            }
            if let Some(path) = self.session_hit_rows.get(&y).cloned() {
                self.pending_action = Some(SidebarAction::SwitchSession(path));
                return;
            }
        }
        if let Some(block_id) = self.fold_hit_rows.get(&y).copied() {
            let current = self
                .fold_overrides
                .get(&block_id)
                .copied()
                .unwrap_or(self.details_expanded);
            self.fold_overrides.insert(block_id, !current);
            self.transcript_dirty = true;
        } else if let Some(key) = self.tool_fold_hit_rows.get(&y).copied() {
            let current = self.tool_overrides.get(&key).copied().unwrap_or(false);
            self.tool_overrides.insert(key, !current);
            self.transcript_dirty = true;
        } else if let Some(key) = self.thinking_fold_hit_rows.get(&y).copied() {
            let current = self.thinking_overrides.get(&key).copied().unwrap_or(false);
            self.thinking_overrides.insert(key, !current);
            self.transcript_dirty = true;
        } else if let Some(entry_index) = self.prompt_fold_hit_rows.get(&y).copied() {
            let current = self
                .prompt_overrides
                .get(&entry_index)
                .copied()
                .unwrap_or(false);
            self.prompt_overrides.insert(entry_index, !current);
            self.transcript_dirty = true;
        }
    }

    fn push_notification(
        &mut self,
        key: NotificationKey,
        text: impl Into<String>,
        level: NotificationLevel,
        ttl: Option<std::time::Duration>,
    ) {
        let expires_at = ttl.map(|ttl| std::time::Instant::now() + ttl);
        upsert_notification_item(
            &mut self.notifications,
            Notification {
                key,
                text: sanitize_control_chars(&dipi_ai::redact::redact_sensitive(&text.into()))
                    .replace('\n', " "),
                level,
                expires_at,
            },
        );
        self.dirty = true;
    }

    fn prune_expired_notifications(&mut self) {
        let removed = prune_notification_items(&mut self.notifications, std::time::Instant::now());
        if removed.contains(&NotificationKey::Status) {
            self.status_message.clear();
        }
        if !removed.is_empty() {
            self.dirty = true;
        }
    }

    fn next_notification_expiry(&self) -> Option<std::time::Instant> {
        self.notifications
            .iter()
            .filter_map(|notification| notification.expires_at)
            .min()
    }

    fn sync_notifications(&mut self) {
        self.prune_expired_notifications();
        // Hover/drag events still update hover_divider/hover_scrollbar and drive
        // divider glyphs and scrollbar highlighting, but no Hover notification
        // hint is emitted for these affordances.
        if self.status_message.is_empty() {
            if let Some(pos) = self
                .notifications
                .iter()
                .position(|notification| notification.key == NotificationKey::Status)
            {
                self.notifications.remove(pos);
                self.dirty = true;
            }
        } else {
            let current = self
                .notifications
                .iter()
                .find(|notification| notification.key == NotificationKey::Status)
                .map(|notification| notification.text.as_str());
            if current != Some(self.status_message.as_str()) {
                let (level, ttl) = classify_status_notification(&self.status_message);
                upsert_notification_item(
                    &mut self.notifications,
                    Notification {
                        key: NotificationKey::Status,
                        text: sanitize_control_chars(&dipi_ai::redact::redact_sensitive(
                            &self.status_message,
                        ))
                        .replace('\n', " "),
                        level,
                        expires_at: Some(std::time::Instant::now() + ttl),
                    },
                );
                self.dirty = true;
            }
        }
    }

    fn ensure_transcript_cache(&mut self) {
        let (cols, _) = terminal_size();
        let cols = cols.max(20);
        let (_, main_w) = self.layout_widths(cols);
        let transcript_w = transcript_content_width(main_w);
        if self.transcript_dirty
            || self.cached_width != transcript_w
            || self.cached_expanded != self.details_expanded
        {
            let mut built = build_transcript_with_all_overrides(
                &self.entries,
                transcript_w,
                self.details_expanded,
                &self.fold_overrides,
                &self.tool_overrides,
                &self.thinking_overrides,
                &self.prompt_overrides,
                self.streaming,
            );
            if let Some(status) = &self.compaction_status
                && let Some(line) = compaction_status_line(status)
            {
                ensure_blank(&mut built.lines);
                built.lines.push(line);
                ensure_blank(&mut built.lines);
            }
            self.cached_rendered = built.lines;
            self.cached_fold_lines = built.fold_lines;
            self.cached_tool_fold_lines = built.tool_fold_lines;
            self.cached_thinking_fold_lines = built.thinking_fold_lines;
            self.cached_prompt_fold_lines = built.prompt_fold_lines;
            self.cached_fold_blocks = built.fold_blocks;
            self.cached_child_folds = built.child_folds;
            self.cached_width = transcript_w;
            self.cached_expanded = self.details_expanded;
            self.cached_activity_status = built.activity_status;
            self.transcript_dirty = false;
            self.search_dirty = true;
        }
    }

    fn update_search_matches(&mut self) {
        if self.search_query.is_empty() {
            self.search_matches.clear();
            self.search_current = None;
            self.search_dirty = false;
            return;
        }
        if !self.search_dirty {
            return;
        }
        self.ensure_transcript_cache();
        self.search_matches = compute_search_matches(
            &self.cached_rendered,
            &self.search_query,
            self.search_case_sensitive,
        );
        if self.search_matches.is_empty() {
            self.search_current = None;
        } else {
            let current = self
                .search_current
                .unwrap_or(0)
                .min(self.search_matches.len() - 1);
            self.search_current = Some(current);
        }
        self.search_dirty = false;
    }

    fn begin_keyboard_transcript_selection(&mut self) {
        if !self.has_session() {
            self.notify_action("No session transcript to select", "warning");
            return;
        }
        let (cols, _) = terminal_size();
        let cols = cols.max(20);
        let (sidebar_w, _main_w) = self.layout_widths(cols);
        let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
        let (min_col, max_col) = selection_pane_bounds_with(main_x + 2, cols, &self.layout_prefs);
        let (start_row, end_row) = self.transcript_screen_rows;
        let start_row = start_row.min(end_row.max(start_row));
        let start = ScreenPos {
            row: start_row,
            col: min_col,
        };
        self.selection = Some(TextSelection {
            anchor: start,
            focus: start,
            finished: false,
            min_col,
            max_col,
        });
        self.keyboard_selecting = true;
        self.clear_autocomplete();
        self.notify_action(
            "Keyboard selection: arrows move, Enter copies, Esc cancels",
            "info",
        );
        self.dirty = true;
    }

    fn handle_keyboard_selection_key(&mut self, key: Key) {
        let (_, rows) = terminal_size();
        let rows = rows.max(1);
        let (start_row, end_row) = self.transcript_screen_rows;
        let start_row = start_row.min(end_row).min(rows);
        let end_row = end_row.max(start_row).min(rows);
        let mut finish = false;
        let mut cancel = false;
        match key {
            Key::Up => {
                if let Some(selection) = self.selection.as_mut() {
                    selection.focus.row = selection.focus.row.saturating_sub(1).max(start_row);
                    selection.finished = false;
                }
            }
            Key::Down => {
                if let Some(selection) = self.selection.as_mut() {
                    selection.focus.row = (selection.focus.row + 1).min(end_row);
                    selection.finished = false;
                }
            }
            Key::Left => {
                if let Some(selection) = self.selection.as_mut() {
                    selection.focus.col =
                        selection.focus.col.saturating_sub(1).max(selection.min_col);
                    selection.finished = false;
                }
            }
            Key::Right => {
                if let Some(selection) = self.selection.as_mut() {
                    selection.focus.col = (selection.focus.col + 1).min(selection.max_col);
                    selection.finished = false;
                }
            }
            Key::PageUp => {
                if let Some(selection) = self.selection.as_mut() {
                    selection.focus.row = selection.focus.row.saturating_sub(10).max(start_row);
                    selection.finished = false;
                }
            }
            Key::PageDown => {
                if let Some(selection) = self.selection.as_mut() {
                    selection.focus.row = (selection.focus.row + 10).min(end_row);
                    selection.finished = false;
                }
            }
            Key::Home | Key::ShiftHome => {
                if let Some(selection) = self.selection.as_mut() {
                    selection.focus.col = selection.min_col;
                    selection.finished = false;
                }
            }
            Key::End | Key::ShiftEnd => {
                if let Some(selection) = self.selection.as_mut() {
                    selection.focus.col = selection.max_col;
                    selection.finished = false;
                }
            }
            Key::Enter => finish = true,
            Key::Esc | Key::CtrlC | Key::CtrlT => cancel = true,
            _ => {}
        }
        if finish {
            let text = self.selection_as_text();
            self.keyboard_selecting = false;
            match text {
                Some(text) if !text.is_empty() => {
                    if let Some(selection) = self.selection.as_mut() {
                        selection.finished = true;
                    }
                    self.copy_text_with_notice(text, COPIED_NOTICE.into());
                }
                _ => {
                    self.selection = None;
                    self.notify_action("No selected content to copy", "warning");
                }
            }
        } else if cancel {
            self.keyboard_selecting = false;
            self.selection = None;
            self.dirty = true;
        } else {
            self.dirty = true;
        }
    }

    fn deliver_clipboard(&mut self, text: &str) -> Result<(), String> {
        if self.terminal_caps.osc52 {
            self.pending_clipboard_escape = Some(osc52_clipboard_sequence(text));
            return Ok(());
        }
        if let Some(command) = self.clipboard_command.clone() {
            return copy_via_external_command(&command, text);
        }
        Err(
            "Copy unavailable: terminal does not support OSC 52 (set DIPI_OSC52=1 or configure DIPI_CLIPBOARD_COMMAND=wl-copy|xclip|xsel|clip.exe)"
                .into(),
        )
    }

    fn copy_text_with_notice(&mut self, text: String, notice: String) {
        if text.is_empty() {
            self.notify_action("Nothing to copy", "warning");
            return;
        }
        match self.deliver_clipboard(&text) {
            Ok(()) => {
                self.push_notification(
                    NotificationKey::Copied,
                    notice,
                    NotificationLevel::Success,
                    Some(COPIED_NOTIFICATION_TTL),
                );
                self.dirty = true;
            }
            Err(error) => {
                self.notify_action(
                    format!("Copy failed: {}", dipi_ai::redact::redact_sensitive(&error)),
                    "error",
                );
            }
        }
    }

    fn selection_as_text(&self) -> Option<String> {
        if let Some(selection) = self.selection
            && !self.prev_frame.is_empty()
        {
            let text = extract_selected_text_with_metadata(
                &self.prev_frame,
                &selection,
                &self.last_copy_prefix_ends,
                &self.last_copy_content_ends,
                &self.last_copy_join_previous,
                &self.last_copy_skip,
                &self.last_copy_skip_ranges,
            );
            if !text.is_empty() {
                return Some(text);
            }
        }
        self.editor.selection_text()
    }

    fn selection_as_raw_text(&self) -> Option<String> {
        let selection = self.selection?;
        if self.prev_frame.is_empty() {
            return None;
        }
        let (start, end) = selection.normalized();
        let mut out_lines: Vec<String> = Vec::new();
        let mut seen: std::collections::HashSet<(usize, u16, usize)> =
            std::collections::HashSet::new();
        for row in start.row..=end.row {
            let row_idx = row.saturating_sub(1);
            let Some(frame_line) = self.prev_frame.get(row_idx) else {
                continue;
            };
            let start_col = if row == start.row {
                start.col
            } else {
                selection.min_col
            };
            let end_col = if row == end.row {
                end.col
            } else {
                selection.max_col
            };
            if let Some(source) = self.last_copy_sources.get(row_idx).copied().flatten()
                && let Some(raw_lines) = self.raw_source_lines(source)
            {
                for (idx, line) in raw_lines.into_iter().enumerate() {
                    let key = (
                        source.entry,
                        source.block,
                        source.line_start.saturating_add(idx),
                    );
                    if seen.insert(key) {
                        out_lines.push(line);
                    }
                }
                continue;
            }
            if self.last_copy_skip.get(row_idx).copied().unwrap_or(false) {
                continue;
            }
            let plain = strip_ansi_sequences(frame_line);
            let exclude_before = self
                .last_copy_prefix_ends
                .get(row_idx)
                .copied()
                .unwrap_or(0);
            let content_end = self
                .last_copy_content_ends
                .get(row_idx)
                .copied()
                .unwrap_or(0);
            let mut text = String::new();
            let mut col = 1usize;
            for ch in plain.chars() {
                let w = char_display_width(ch).max(1);
                let cell_start = col;
                let cell_end = col.saturating_add(w).saturating_sub(1);
                let within_selection = cell_end >= start_col && cell_start <= end_col;
                let within_content =
                    cell_start >= exclude_before && (content_end == 0 || cell_start <= content_end);
                if within_selection && within_content {
                    text.push(ch);
                }
                col += w;
            }
            out_lines.push(text.trim_end().to_string());
        }
        while out_lines.last().is_some_and(|line| line.is_empty()) {
            out_lines.pop();
        }
        if out_lines.is_empty() {
            None
        } else {
            Some(out_lines.join("\n"))
        }
    }

    fn raw_source_lines(&self, source: LineSource) -> Option<Vec<String>> {
        let entry = self.entries.get(source.entry)?;
        match entry {
            Entry::User { text, .. } if source.block == u16::MAX => {
                Some(text.split('\n').map(str::to_string).collect())
            }
            Entry::Assistant { blocks, .. } => {
                let ContentBlock::Text { text, .. } = blocks.get(source.block as usize)? else {
                    return None;
                };
                let lines: Vec<&str> = text.split('\n').collect();
                if lines.is_empty() {
                    return None;
                }
                let start = source.line_start.min(lines.len() - 1);
                let end = source.line_end.min(lines.len() - 1).max(start);
                Some(
                    lines[start..=end]
                        .iter()
                        .map(|line| (*line).to_string())
                        .collect(),
                )
            }
            _ => None,
        }
    }

    fn editor_keyboard_selection_screen_ranges(&self) -> Vec<(usize, usize, usize)> {
        let Some(((sr, sc), (er, ec))) = self.editor.selection_range() else {
            return Vec::new();
        };
        let mut ranges = Vec::new();
        for geo in &self.editor_row_geometries {
            let line_idx = geo.line_idx;
            if line_idx < sr || line_idx > er {
                continue;
            }
            let Some(line) = self.editor.lines.get(line_idx) else {
                continue;
            };
            let sel_start = if line_idx == sr {
                sc.min(line.len())
            } else {
                0
            };
            let sel_end = if line_idx == er {
                ec.min(line.len())
            } else {
                line.len()
            };
            let lo = sel_start.max(geo.start);
            let hi = sel_end.min(geo.end);
            if lo >= hi {
                continue;
            }
            let offset: usize = line[geo.start.min(lo)..lo]
                .iter()
                .map(|c| char_display_width(*c))
                .sum();
            let width: usize = line[lo..hi].iter().map(|c| char_display_width(*c)).sum();
            if width == 0 {
                continue;
            }
            let start = geo.content_start_col + offset;
            let end = start + width - 1;
            ranges.push((geo.screen_row, start, end));
        }
        ranges
    }

    fn assistant_messages_latest_first(&self) -> Vec<String> {
        self.entries
            .iter()
            .rev()
            .filter_map(|entry| match entry {
                Entry::Assistant { blocks, .. } => {
                    let text = blocks
                        .iter()
                        .filter_map(|block| block.as_text())
                        .filter(|text| !text.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    if text.is_empty() { None } else { Some(text) }
                }
                _ => None,
            })
            .collect()
    }

    fn user_prompts_latest_first(&self) -> Vec<String> {
        self.entries
            .iter()
            .rev()
            .filter_map(|entry| match entry {
                Entry::User { text, .. } if !text.is_empty() => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn code_blocks_latest_first(&self) -> Vec<String> {
        let mut blocks_out = Vec::new();
        for entry in self.entries.iter().rev() {
            let Entry::Assistant { blocks, .. } = entry else {
                continue;
            };
            for block in blocks.iter().rev() {
                if let Some(text) = block.as_text() {
                    let mut extracted =
                        dipi_client::presentation::markdown::fenced_code_blocks(text);
                    extracted.reverse();
                    for block in extracted {
                        blocks_out.push(block.code);
                    }
                }
            }
        }
        blocks_out
    }

    fn tool_outputs_latest_first(&self) -> Vec<String> {
        let mut outputs = Vec::new();
        for entry in self.entries.iter().rev() {
            match entry {
                Entry::Tool { output, .. } if !output.is_empty() => {
                    outputs.push(output.clone());
                }
                Entry::ToolResult { content, .. } if !content.is_empty() => {
                    outputs.push(content.clone());
                }
                _ => {}
            }
        }
        outputs
    }

    fn clear_search(&mut self) {
        self.search_query.clear();
        self.search_case_sensitive = false;
        self.search_matches.clear();
        self.search_current = None;
        self.search_dirty = false;
        self.pending_scroll_to_line = None;
    }

    fn show_search_status(&mut self) {
        if self.search_matches.is_empty() {
            self.notify_action(format!("No matches for {}", self.search_query), "info");
        } else {
            let current = self.search_current.unwrap_or(0) + 1;
            let total = self.search_matches.len();
            let suffix = if self.search_case_sensitive {
                " (case-sensitive)"
            } else {
                ""
            };
            self.notify_action(
                format!("Match {current}/{total} for {}{suffix}", self.search_query),
                "info",
            );
        }
    }

    fn set_search(&mut self, query: String, case_sensitive: bool) {
        self.search_query = query;
        self.search_case_sensitive = case_sensitive;
        self.search_current = None;
        self.search_dirty = true;
        self.search_matches.clear();
        self.update_search_matches();
        if let Some(first) = self.search_matches.first() {
            self.pending_scroll_to_line = Some(first.line);
        }
        self.transcript_dirty = true;
        self.dirty = true;
    }

    fn search_ranges_for_line(&self, line_idx: usize) -> Vec<(usize, usize, bool)> {
        let mut ranges = Vec::new();
        for (idx, m) in self.search_matches.iter().enumerate() {
            if m.line == line_idx {
                ranges.push((m.start_col, m.end_col, Some(idx) == self.search_current));
            }
        }
        ranges
    }

    fn render(&mut self, out: &mut String) {
        self.sync_notifications();
        let (cols, rows) = terminal_size();
        let cols = cols.max(20);
        let rows = rows.max(1);
        let width = cols;
        let (sidebar_w, main_w) = self.layout_widths(cols);
        let transcript_w = transcript_content_width(main_w);
        let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
        self.ensure_transcript_cache();
        self.update_search_matches();
        let header_h = 1usize;
        let input_footer_content = self.input_footer_content();
        let input_footer_text_rows = input_footer_required_rows(main_w, &input_footer_content);
        let input_footer_rows = input_footer_text_rows + INPUT_FOOTER_BOTTOM_GAP;
        let pending_block = build_pending_prompt_block(&self.pending_prompts, main_w);
        let attachment_preview_rows = self.attachment_preview_block(main_w);
        let pending_rows = pending_block.rows.len() + attachment_preview_rows.len();
        let editor_visuals = wrap_editor_lines(&self.editor.lines, editor_content_width(main_w));
        let editor_rows = editor_visible_rows(
            editor_visuals.len(),
            self.layout_prefs.input_rows,
            rows.saturating_sub(input_footer_rows.saturating_add(pending_rows)),
        );
        let transcript_h =
            transcript_height_for(rows, editor_rows, input_footer_rows, pending_rows);
        let max_screen_row = rows.saturating_sub(1).max(1);
        let selection_start_row = 2.min(max_screen_row);
        let selection_end_row = (1 + transcript_h).clamp(selection_start_row, max_screen_row);
        self.transcript_screen_rows = (selection_start_row, selection_end_row);
        let mut scrollbar_cells: Vec<Option<(char, &'static str)>> = vec![None; transcript_h];
        let pointer_hover = self.hover_divider;
        // The autocomplete menu overlays the bottom of the transcript instead of
        // shrinking it, so opening `/` or `@` never shifts history rows.
        let body_h = rows.saturating_sub(2);
        let mut frame: Vec<String> = vec![String::new(); rows];
        let mut pending_cancel_hit_rows: HashMap<usize, (usize, usize, usize)> = HashMap::new();
        // Build the left sidebar (sessions only).
        let mut sidebar_lines: Vec<String> = vec![" ".repeat(sidebar_w); body_h];
        let mut session_hit_rows: HashMap<usize, PathBuf> = HashMap::new();
        let mut new_session_hit: Option<(usize, usize, usize)> = None;
        if sidebar_w > 0 && body_h > 0 {
            // Leave one blank row above the Sessions heading; the new-session
            // action lives on the right side of that heading row.
            let sessions_top = if body_h > 1 {
                let (heading, hit) = render_sidebar_heading(sidebar_w, self.hover_new_session);
                sidebar_lines[1] = heading;
                if let Some((start, end)) = hit {
                    new_session_hit = Some((3, start, end));
                }
                if body_h > 2 { SIDEBAR_SESSIONS_TOP } else { 2 }
            } else {
                1usize
            };
            let sessions_top = sessions_top.min(body_h);
            let sessions_avail = body_h.saturating_sub(sessions_top);
            let filter_query = self.sidebar_filter.trim().to_string();
            let filtered_indices: Vec<usize> = self
                .sidebar_sessions
                .iter()
                .enumerate()
                .filter(|(_, session)| session_matches_filter(session, &filter_query))
                .map(|(idx, _)| idx)
                .collect();
            let session_count = filtered_indices.len();
            if self.sidebar_focused || !self.sidebar_filter.is_empty() {
                let filter_text = if self.sidebar_filter.is_empty() {
                    " /type to filter".to_string()
                } else {
                    format!(
                        " /{}  {}/{}",
                        self.sidebar_filter,
                        session_count,
                        self.sidebar_sessions.len()
                    )
                };
                sidebar_lines[0] = fixed_style("38;5;215", &filter_text, sidebar_w);
            }
            let shown_sessions = if session_count == 0 {
                usize::from(sessions_avail > 0)
            } else {
                sessions_avail
                    .div_ceil(SIDEBAR_SESSION_ITEM_HEIGHT)
                    .min(session_count)
            };
            if self.sidebar_focused && session_count > 0 && shown_sessions > 0 {
                if self.sidebar_keyboard_index < self.session_scroll {
                    self.session_scroll = self.sidebar_keyboard_index;
                } else if self.sidebar_keyboard_index >= self.session_scroll + shown_sessions {
                    self.session_scroll = self.sidebar_keyboard_index + 1 - shown_sessions;
                }
            }
            let max_session_scroll = session_count.saturating_sub(shown_sessions);
            if self.session_scroll > max_session_scroll {
                self.session_scroll = max_session_scroll;
            }
            if session_count == 0 {
                if sessions_top < body_h {
                    let empty = if self.sidebar_filter.is_empty() {
                        "  (no sessions)"
                    } else {
                        "  (no matches)"
                    };
                    sidebar_lines[sessions_top] = fixed_style(DIM, empty, sidebar_w);
                }
            } else {
                for slot in 0..shown_sessions {
                    let line_idx = sessions_top + slot * SIDEBAR_SESSION_ITEM_HEIGHT;
                    if line_idx >= body_h {
                        break;
                    }
                    let Some(&session_idx) = filtered_indices.get(self.session_scroll + slot)
                    else {
                        break;
                    };
                    let Some(session) = self.sidebar_sessions.get(session_idx) else {
                        break;
                    };
                    let is_current = self.is_current_session(session);
                    let unread = self.unread_sessions.contains(&session_choice_key(session));
                    let hit_rows = sidebar_session_hit_rows(line_idx, body_h);
                    let pointer_hovered = self
                        .hover_sidebar_row
                        .is_some_and(|row| hit_rows.contains(&row));
                    let keyboard_selected = self.sidebar_focused
                        && self.session_scroll + slot == self.sidebar_keyboard_index;
                    let hovered = pointer_hovered || keyboard_selected;
                    let spinner =
                        streaming_spinner(self.animation_frame / SIDEBAR_SPINNER_TICK_FRAMES);
                    let (text, style) = sidebar_session_text(
                        session, sidebar_w, is_current, unread, spinner, hovered,
                    );
                    sidebar_lines[line_idx] = if session.streaming {
                        styled_sidebar_session_text(&text, style, spinner)
                    } else {
                        fixed_style(style, &text, sidebar_w)
                    };
                    for hit_y in hit_rows {
                        session_hit_rows.insert(hit_y, session.path.clone());
                    }
                }
            }
        }
        let jump_button = if self.has_session()
            && !self.follow_bottom
            && self.question_modal.is_none()
            && self.delete_confirm_modal.is_none()
            && self.autocomplete_items.is_empty()
        {
            bottom_button_position(sidebar_w, main_w, transcript_h)
        } else {
            None
        };
        self.bottom_button_hit = jump_button;
        let border_glyph = |row0: usize, handle: ResizeHandle| -> String {
            if pointer_hover.is_some_and(|h| h.handle == handle && h.y == row0 + 1) {
                styled_line(BOLD_CYAN, "↔", 1)
            } else {
                styled_line(GRAY, "│", 1)
            }
        };
        // Initialize body rows with sidebar/left separator, padded main area, and
        // the right vertical border (leaving the right panel space blank).
        for (bi, line) in sidebar_lines.iter().enumerate().take(body_h) {
            let row = bi + 1;
            if row >= rows {
                break;
            }
            let prefix = if sidebar_w > 0 {
                format!("{line}{}", border_glyph(row, ResizeHandle::Sidebar))
            } else {
                String::new()
            };
            frame[row] = format!(
                "{prefix}{}{}",
                " ".repeat(main_w),
                border_glyph(row, ResizeHandle::Right)
            );
        }
        let put_main = |frame: &mut Vec<String>, row: usize, main_line: String| {
            if row >= rows {
                return;
            }
            let prefix = if sidebar_w > 0 {
                let line = sidebar_lines
                    .get(row.saturating_sub(1))
                    .cloned()
                    .unwrap_or_else(|| " ".repeat(sidebar_w));
                format!("{line}{}", border_glyph(row, ResizeHandle::Sidebar))
            } else {
                String::new()
            };
            let padded = pad_ansi_to_width(&main_line, main_w);
            frame[row] = format!("{prefix}{padded}{}", border_glyph(row, ResizeHandle::Right));
        };
        let put_transcript =
            |frame: &mut Vec<String>,
             row: usize,
             main_line: String,
             scrollbar: Option<(char, &'static str)>| {
                if row >= rows {
                    return;
                }
                let prefix = if sidebar_w > 0 {
                    let line = sidebar_lines
                        .get(row.saturating_sub(1))
                        .cloned()
                        .unwrap_or_else(|| " ".repeat(sidebar_w));
                    format!("{line}{}", border_glyph(row, ResizeHandle::Sidebar))
                } else {
                    String::new()
                };
                let padded = pad_ansi_to_width(&main_line, transcript_w);
                let scrollbar = match scrollbar {
                    Some((glyph, style)) => format!("{style}{glyph}{RESET}"),
                    None => " ".to_string(),
                };
                frame[row] = format!(
                    "{prefix}{padded}{scrollbar}{}",
                    border_glyph(row, ResizeHandle::Right)
                );
            };

        let mut fold_hit_rows: HashMap<usize, usize> = HashMap::new();
        let mut tool_fold_hit_rows: HashMap<usize, usize> = HashMap::new();
        let mut thinking_fold_hit_rows: HashMap<usize, usize> = HashMap::new();
        let mut prompt_fold_hit_rows: HashMap<usize, usize> = HashMap::new();
        let mut copy_prefix_ends = vec![0usize; rows];
        let mut copy_content_ends = vec![0usize; rows];
        let mut copy_join_previous = vec![false; rows];
        let mut copy_skip = vec![false; rows];
        let mut copy_skip_ranges: Vec<Option<(usize, usize)>> = vec![None; rows];
        let mut copy_sources: Vec<Option<LineSource>> = vec![None; rows];
        let mut sticky_h = 0usize;
        if !self.has_session() {
            let lines = unattached_center_lines(&self.workspace_cwd);
            let start = header_h + transcript_h.saturating_sub(lines.len()) / 2;
            for (offset, (text, style)) in lines.into_iter().enumerate() {
                let row = start + offset;
                if row >= header_h + transcript_h || row >= rows.saturating_sub(1) {
                    break;
                }
                let text = truncate_chars(&text, main_w);
                let left = main_w.saturating_sub(display_width(&text)) / 2;
                let line = if style.is_empty() {
                    format!("{}{text}", " ".repeat(left))
                } else {
                    format!("{style}{}{text}{RESET}", " ".repeat(left))
                };
                put_main(&mut frame, row, line);
            }
        } else {
            let len = self.cached_rendered.len();
            let max_scroll = len.saturating_sub(transcript_h);
            if let Some(line_idx) = self.pending_scroll_to_line.take() {
                let target = line_idx.saturating_sub(transcript_h / 2).min(max_scroll);
                self.follow_bottom = false;
                self.scroll_pin_top = Some(target);
            }
            let scroll_from_bottom = if self.follow_bottom {
                self.scroll_pin_top = None;
                0
            } else {
                let top = self.scroll_pin_top.unwrap_or(max_scroll).min(max_scroll);
                self.scroll_pin_top = Some(top);
                scroll_offset_for_pinned_top(len, transcript_h, top)
            };
            self.scroll_from_bottom = scroll_from_bottom;
            let (view_start, view_end, sticky_headers) = layout_viewport(
                len,
                &self.cached_fold_blocks,
                &self.cached_child_folds,
                transcript_h,
                scroll_from_bottom,
            );
            self.last_view_top = view_end.saturating_sub(transcript_h);
            let current_top = max_scroll.saturating_sub(scroll_from_bottom);
            let geometry = scrollbar_geometry(len, transcript_h, current_top);
            scrollbar_cells = scrollbar_track_cells(
                geometry,
                transcript_h,
                self.scrollbar_drag.is_some() || self.hover_scrollbar,
            );
            let scrollbar_cell = |row: usize| -> Option<(char, &'static str)> {
                row.checked_sub(header_h)
                    .and_then(|offset| scrollbar_cells.get(offset).copied().flatten())
            };
            let mut sticky_row = header_h;
            for sticky_header in &sticky_headers {
                sticky_h += 1 + sticky_header.summary_len;
                if sticky_row < rows.saturating_sub(1) {
                    put_transcript(
                        &mut frame,
                        sticky_row,
                        String::new(),
                        scrollbar_cell(sticky_row),
                    );
                }
                sticky_row += 1;
                for line in &self.cached_rendered[sticky_header.summary_start
                    ..sticky_header.summary_start + sticky_header.summary_len]
                {
                    if sticky_row < rows.saturating_sub(1) {
                        put_transcript(
                            &mut frame,
                            sticky_row,
                            line.to_ansi_with_frame(
                                transcript_w,
                                self.animation_frame,
                                self.terminal_caps.osc8,
                            ),
                            scrollbar_cell(sticky_row),
                        );
                        let y = sticky_row + 1;
                        match sticky_header.kind {
                            StickyKind::Fold(block_id) => {
                                fold_hit_rows.insert(y, block_id);
                            }
                            StickyKind::Tool(key) => {
                                tool_fold_hit_rows.insert(y, key);
                            }
                            StickyKind::Thinking(key) => {
                                thinking_fold_hit_rows.insert(y, key);
                            }
                        }
                    }
                    sticky_row += 1;
                }
            }
            let content_row_start = header_h + sticky_h;
            let visible_end = view_end.min(self.cached_rendered.len());
            if view_start < visible_end {
                for (i, line) in self.cached_rendered[view_start..visible_end]
                    .iter()
                    .enumerate()
                {
                    let row = content_row_start + i;
                    if row < header_h + transcript_h && row < rows.saturating_sub(1) {
                        let ranges = if self.search_matches.is_empty() {
                            Vec::new()
                        } else {
                            self.search_ranges_for_line(view_start + i)
                        };
                        let rendered_line = if ranges.is_empty() {
                            line.to_ansi_with_frame(
                                transcript_w,
                                self.animation_frame,
                                self.terminal_caps.osc8,
                            )
                        } else {
                            line.with_search_highlights(&ranges).to_ansi_with_frame(
                                transcript_w,
                                self.animation_frame,
                                self.terminal_caps.osc8,
                            )
                        };
                        put_transcript(&mut frame, row, rendered_line, scrollbar_cell(row));
                        if line.copy_prefix_width > 0 {
                            let content_start = (main_x + 1) + line.copy_prefix_width;
                            copy_prefix_ends[row] = content_start;
                            let content_width =
                                line.text_width().saturating_sub(line.copy_prefix_width);
                            if content_width > 0 {
                                copy_content_ends[row] = content_start + content_width - 1;
                            }
                        }
                        if line.copy_join_previous {
                            copy_join_previous[row] = true;
                        }
                        copy_skip[row] = line.copy_skip;
                        copy_sources[row] = line.source;
                        if let Some(block) = self.cached_fold_lines.get(&(view_start + i)) {
                            fold_hit_rows.insert(row + 1, *block);
                        }
                        if let Some(key) = self.cached_tool_fold_lines.get(&(view_start + i)) {
                            tool_fold_hit_rows.insert(row + 1, *key);
                        }
                        if let Some(key) = self.cached_thinking_fold_lines.get(&(view_start + i)) {
                            thinking_fold_hit_rows.insert(row + 1, *key);
                        }
                        if let Some(key) = self.cached_prompt_fold_lines.get(&(view_start + i)) {
                            prompt_fold_hit_rows.insert(row + 1, *key);
                        }
                    }
                }
            } else if rows > content_row_start {
                put_transcript(
                    &mut frame,
                    content_row_start,
                    styled_line(
                        DIM,
                        "    Start typing a message, or /help for commands.",
                        transcript_w,
                    ),
                    scrollbar_cell(content_row_start),
                );
            }
        }
        // Branding-only header; all transient UI feedback goes to the
        // top-right notification overlay.
        let header = format!(" dipi {}", env!("CARGO_PKG_VERSION"));
        frame[0] = render_header_line(&header, width);
        // Autocomplete popup overlays the bottom transcript rows above the editor.
        let mut autocomplete_hit_rows: HashMap<usize, usize> = HashMap::new();
        let (autocomplete_visible, autocomplete_offset) =
            autocomplete_overlay_geometry(transcript_h, self.autocomplete_items.len());
        if autocomplete_visible > 0 {
            let selected = self
                .autocomplete_selected
                .min(self.autocomplete_items.len().saturating_sub(1));
            let first = selected.saturating_sub(autocomplete_visible.saturating_sub(1));
            let end = self
                .autocomplete_items
                .len()
                .min(first + autocomplete_visible);
            let base_row = header_h + autocomplete_offset;
            for (slot, idx) in (first..end).enumerate() {
                let row = base_row + slot;
                if row >= header_h + transcript_h || row >= rows.saturating_sub(1) {
                    break;
                }
                let item = &self.autocomplete_items[idx];
                let marker = if idx == selected { "▸" } else { " " };
                let text = format!(" {marker} {}  {}", item.label, item.description);
                let style = if idx == selected { REVERSE } else { "" };
                put_main(&mut frame, row, styled_line(style, &text, main_w));
                autocomplete_hit_rows.insert(row + 1, idx);
            }
        }
        // Pending steer/queue prompts sit at the bottom of the chat window,
        // pushing the transcript viewport upward (max 5, newest at bottom).
        let pending_start = header_h + transcript_h;
        for (offset, pending_row) in pending_block.rows.iter().enumerate() {
            let row_idx = pending_start + offset;
            if row_idx >= rows.saturating_sub(1) {
                break;
            }
            if let Some(line) = pending_row {
                put_main(&mut frame, row_idx, line.clone());
            }
        }
        let attachment_start = pending_start + pending_block.rows.len();
        for (offset, line) in attachment_preview_rows.iter().enumerate() {
            let row_idx = attachment_start + offset;
            if row_idx >= rows.saturating_sub(1) {
                break;
            }
            put_main(&mut frame, row_idx, line.clone());
        }
        let cancel_w = display_width(PENDING_PROMPT_CANCEL);
        for hit in &pending_block.cancel_hits {
            let row_idx = pending_start + hit.row_offset;
            if row_idx >= rows.saturating_sub(1) {
                continue;
            }
            let abs_start = main_x + hit.button_start_col;
            let abs_end = abs_start + cancel_w.saturating_sub(1);
            pending_cancel_hit_rows.insert(row_idx + 1, (abs_start, abs_end, hit.prompt_index));
        }
        // Editor separator (draggable horizontally) and wrapped editor lines.
        let sep_idx = header_h + transcript_h + pending_rows;
        if sep_idx < rows {
            let sep_hover_col = pointer_hover.and_then(|h| {
                (h.handle == ResizeHandle::Input && h.y == sep_idx + 1)
                    .then(|| h.x.saturating_sub(main_x + 1))
                    .filter(|idx| *idx < main_w)
            });
            put_main(
                &mut frame,
                sep_idx,
                divider_line_ansi(main_w, sep_hover_col),
            );
        }
        let editor_start = sep_idx + 1;
        let (cursor_visual_idx, cursor_cells) = editor_cursor_visual(
            &editor_visuals,
            &self.editor.lines,
            self.editor.row,
            self.editor.col,
        );
        let start_visual = if cursor_visual_idx >= editor_rows {
            cursor_visual_idx + 1 - editor_rows
        } else {
            0
        };
        let mut cursor_row = editor_start;
        let mut cursor_col = main_x + 3;
        self.editor_row_geometries.clear();
        if editor_start < rows.saturating_sub(1) {
            for (offset, visual_idx) in
                (start_visual..editor_visuals.len().min(start_visual + editor_rows)).enumerate()
            {
                let row = editor_start + offset;
                if row >= rows - 1 {
                    break;
                }
                let visual = &editor_visuals[visual_idx];
                let visible = editor_visual_text(&self.editor.lines[visual.line_idx], visual);
                let prefix = if visual.line_idx == 0 && visual.is_first {
                    "> "
                } else {
                    "  "
                };
                let style = if self.has_session() { CYAN } else { DIM };
                let token_style = if self.has_session() {
                    EDITOR_FILE_REF_STYLE
                } else {
                    DIM
                };
                let line_ansi = render_editor_line_ansi(
                    prefix,
                    &self.editor.lines[visual.line_idx],
                    visual.start,
                    &visible,
                    style,
                    token_style,
                    main_w,
                );
                put_main(&mut frame, row, line_ansi);
                // Editor selection copy uses the same clean content metadata as
                // thinking blocks: strip the `> `/two-space prefix, exclude
                // frame padding, preserve real trailing spaces, and join
                // soft-wrapped continuation rows without inserting newlines.
                let content_start = main_x + 3;
                let content_width = display_width(&visible);
                if content_width > 0 {
                    copy_prefix_ends[row] = content_start;
                    copy_content_ends[row] = content_start + content_width - 1;
                }
                if !visual.is_first {
                    copy_join_previous[row] = true;
                }
                self.editor_row_geometries.push(EditorRowGeometry {
                    screen_row: row + 1,
                    line_idx: visual.line_idx,
                    start: visual.start,
                    end: visual.end,
                    content_start_col: content_start,
                    content_width,
                });
                if visual_idx == cursor_visual_idx {
                    cursor_row = row;
                    cursor_col = (main_x + 3 + cursor_cells).min(main_x + main_w).min(cols);
                }
            }
        }
        for (screen_row, start_col, end_col) in self.editor_keyboard_selection_screen_ranges() {
            let row_idx = screen_row.saturating_sub(1);
            if let Some(line) = frame.get_mut(row_idx) {
                *line = highlight_ansi_range(line, start_col, end_col);
            }
        }
        // Input footer (part of the input box, below the editor and above the
        // fixed key-hints footer): cwd | status on the left, model | thinking |
        // context on the right, with two-line fallback on narrow widths.
        let input_footer_start = editor_start + editor_rows;
        for (offset, line) in
            render_input_footer_rows(&input_footer_content, self.animation_frame, main_w)
                .into_iter()
                .take(input_footer_text_rows)
                .enumerate()
        {
            let row = input_footer_start + offset;
            if row >= rows.saturating_sub(1) {
                break;
            }
            put_main(&mut frame, row, line);
        }
        // Fixed key-hints footer.
        if rows > 0 {
            let status = if self.has_session() {
                footer_text(self.streaming)
            } else {
                " Ctrl+N new session · Ctrl+R resume latest session · Ctrl+Q quit".to_string()
            };
            frame[rows - 1] = styled_line(DIM, &status, width);
        }
        if let Some(selection) = self
            .selection
            .filter(|selection| selection.finished || selection.anchor != selection.focus)
        {
            let (start, end) = selection.normalized();
            for (idx, line) in frame.iter_mut().enumerate() {
                let row = idx + 1;
                if row < start.row || row > end.row {
                    continue;
                }
                let start_col = if row == start.row {
                    start.col
                } else {
                    selection.min_col
                };
                let end_col = if row == end.row {
                    end.col
                } else {
                    selection.max_col
                };
                *line = highlight_ansi_range(line, start_col, end_col);
            }
        }
        let mut question_hit_rows: HashMap<usize, usize> = HashMap::new();
        let mut delete_confirm_hit_rows: Vec<(usize, usize, usize, usize)> = Vec::new();
        if let Some(modal) = &self.delete_confirm_modal {
            let modal_rows = build_delete_confirm_modal_rows(modal, main_w);
            let max_h = transcript_h.saturating_sub(1).max(1);
            let shown = modal_rows.len().min(max_h);
            let start = header_h + transcript_h.saturating_sub(shown) / 2;
            for (offset, (text, style, hits)) in modal_rows.into_iter().take(shown).enumerate() {
                let row = start + offset;
                if row >= header_h + transcript_h {
                    break;
                }
                let rendered = if style.is_empty() {
                    pad_ansi_to_width(&text, main_w)
                } else {
                    styled_line(style, &text, main_w)
                };
                put_main(&mut frame, row, rendered);
                for (hit_start, hit_end, idx) in hits {
                    delete_confirm_hit_rows.push((row + 1, hit_start, hit_end, idx));
                }
            }
        } else if let Some(modal) = &self.question_modal {
            let modal_rows = build_question_modal_rows(modal, main_w);
            let max_h = transcript_h.saturating_sub(1).max(1);
            let shown = modal_rows.len().min(max_h);
            let start = header_h + transcript_h.saturating_sub(shown) / 2;
            for (offset, (text, style, hit)) in modal_rows.into_iter().take(shown).enumerate() {
                let row = start + offset;
                if row >= header_h + transcript_h {
                    break;
                }
                put_main(&mut frame, row, styled_line(style, &text, main_w));
                if let Some(idx) = hit {
                    question_hit_rows.insert(row + 1, idx);
                }
            }
        }
        if let Some((button_row, start_col, end_col)) = jump_button {
            let row_idx = button_row.saturating_sub(1);
            if let Some(line) = frame.get_mut(row_idx) {
                *line = overlay_ansi_columns(
                    line,
                    start_col,
                    end_col,
                    "\x1b[1;38;5;16;48;5;81m[↓]\x1b[0m",
                );
            }
            if row_idx < copy_skip_ranges.len() {
                copy_skip_ranges[row_idx] = Some((start_col, end_col));
            }
        }
        // Right sidebar: active (loaded and injected) skills/MCP for the
        // current session, grouped and collapsible at the top of the panel.
        let metrics = layout_metrics(cols, &self.layout_prefs);
        let panel_w = metrics.right_w.saturating_sub(1);
        if panel_w > 0 && body_h > 0 {
            let right_border_col = main_x + main_w + 1;
            let panel_start_col = right_border_col + 1;
            let (panel_lines, hits) = render_right_panel_lines(
                &self.active_skills,
                &self.active_mcp,
                self.right_panel_skills_collapsed,
                self.right_panel_mcp_collapsed,
                &mut self.right_panel_scroll,
                self.hover_right_panel_row,
                panel_w,
                body_h,
                panel_start_col,
                2,
            );
            self.right_panel_hit_rows = hits;
            for (bi, line) in panel_lines.into_iter().enumerate() {
                let frame_idx = bi + 1;
                if frame_idx < rows.saturating_sub(1) && frame_idx < frame.len() {
                    frame[frame_idx].push_str(&line);
                }
            }
        } else {
            self.right_panel_hit_rows.clear();
        }
        draw_notification_overlay(&mut frame, &self.notifications, cols, rows);
        for line in &mut frame {
            if !self.terminal_caps.osc8 {
                *line = strip_osc8_sequences(line);
            }
            if !matches!(
                self.terminal_caps.color_depth,
                ColorDepth::Ansi256 | ColorDepth::TrueColor
            ) {
                *line = degrade_ansi_colors(line, self.terminal_caps.color_depth);
            }
        }
        let cursor_row_1 = cursor_row.min(rows.saturating_sub(1)) + 1;
        let cursor_col_1 = cursor_col.min(cols.max(1));

        let size = (cols, rows);
        let resized = self.last_size != size || self.prev_frame.len() != rows;
        if resized {
            self.prev_frame = vec![String::new(); rows];
            self.last_size = size;
            self.prev_cursor = None;
        }
        if let Some(escape) = self.pending_clipboard_escape.take() {
            out.push_str(&escape);
        }
        let mut updates = String::new();
        if resized {
            // One clear on startup or terminal resize only.
            updates.push_str("\x1b[2J");
        }
        updates.push_str(&frame_row_updates(&mut self.prev_frame, &frame));
        let cursor_pos = (cursor_row_1, cursor_col_1);
        let cursor_moved = self.prev_cursor != Some(cursor_pos);
        let cursor_cmd = format!("\x1b[{};{}H\x1b[?25h", cursor_row_1, cursor_col_1);
        if !updates.is_empty() {
            if self.terminal_caps.synchronized_output {
                out.push_str("\x1b[?2026h");
                out.push_str(&updates);
                out.push_str(&cursor_cmd);
                out.push_str("\x1b[?2026l");
            } else {
                out.push_str(&updates);
                out.push_str(&cursor_cmd);
            }
        } else if cursor_moved {
            out.push_str(&cursor_cmd);
        }
        if cursor_moved || !updates.is_empty() {
            self.prev_cursor = Some(cursor_pos);
        }
        self.fold_hit_rows = fold_hit_rows;
        self.tool_fold_hit_rows = tool_fold_hit_rows;
        self.thinking_fold_hit_rows = thinking_fold_hit_rows;
        self.prompt_fold_hit_rows = prompt_fold_hit_rows;
        self.session_hit_rows = session_hit_rows;
        self.new_session_hit = new_session_hit;
        self.autocomplete_hit_rows = autocomplete_hit_rows;
        self.last_copy_prefix_ends = copy_prefix_ends;
        self.last_copy_content_ends = copy_content_ends;
        self.last_copy_join_previous = copy_join_previous;
        self.last_copy_skip = copy_skip;
        self.last_copy_skip_ranges = copy_skip_ranges;
        self.last_copy_sources = copy_sources;
        self.question_hit_rows = question_hit_rows;
        self.delete_confirm_hit_rows = delete_confirm_hit_rows;
        self.pending_cancel_hit_rows = pending_cancel_hit_rows;
    }
}

fn model_display_label(provider: &str, id: &str, name: Option<&str>) -> Option<String> {
    let provider = provider.trim();
    let id = id.trim();
    let name = name.map(str::trim).filter(|n| !n.is_empty() && *n != id);
    if let Some(name) = name {
        return Some(name.to_string());
    }
    if provider.is_empty() && id.is_empty() {
        None
    } else if provider.is_empty() {
        Some(id.to_string())
    } else if id.is_empty() {
        Some(provider.to_string())
    } else {
        Some(format!("{provider}/{id}"))
    }
}

fn transcript_content_width(main_w: usize) -> usize {
    main_w.saturating_sub(SCROLLBAR_WIDTH).max(1)
}

fn scrollbar_geometry(
    total_lines: usize,
    viewport_h: usize,
    top: usize,
) -> Option<ScrollbarGeometry> {
    if viewport_h == 0 || total_lines <= viewport_h {
        return None;
    }
    let max_top = total_lines - viewport_h;
    let top = top.min(max_top);
    let thumb_height = ((viewport_h * viewport_h) / total_lines)
        .max(1)
        .min(viewport_h);
    let travel = viewport_h.saturating_sub(thumb_height);
    let thumb_top = if travel == 0 || max_top == 0 {
        0
    } else {
        ((top * travel) + max_top / 2) / max_top
    }
    .min(travel);
    Some(ScrollbarGeometry {
        max_top,
        thumb_top,
        thumb_height,
        track_height: viewport_h,
    })
}

fn scrollbar_top_for_pointer(
    geometry: &ScrollbarGeometry,
    track_offset: usize,
    grab_offset: usize,
) -> usize {
    let travel = geometry.track_height.saturating_sub(geometry.thumb_height);
    if travel == 0 || geometry.max_top == 0 {
        return 0;
    }
    let thumb_top = track_offset.saturating_sub(grab_offset).min(travel);
    (thumb_top * geometry.max_top + travel / 2) / travel
}

fn scrollbar_track_cells(
    geometry: Option<ScrollbarGeometry>,
    height: usize,
    active: bool,
) -> Vec<Option<(char, &'static str)>> {
    match geometry {
        None => vec![None; height],
        Some(geometry) => (0..height)
            .map(|idx| {
                if idx >= geometry.thumb_top
                    && idx < geometry.thumb_top.saturating_add(geometry.thumb_height)
                {
                    Some((
                        '█',
                        if active {
                            BOLD_CYAN
                        } else {
                            SCROLLBAR_THUMB_STYLE
                        },
                    ))
                } else {
                    Some(('│', SCROLLBAR_TRACK_STYLE))
                }
            })
            .collect(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LayoutMetrics {
    sidebar_w: usize,
    main_w: usize,
    right_w: usize,
}

fn layout_metrics(cols: usize, prefs: &TuiLayoutPrefs) -> LayoutMetrics {
    let cols = cols.max(20);
    let default_sidebar = sidebar_width_for(cols);
    let sidebar_w = match prefs.sidebar_width {
        Some(width) => {
            let max = SIDEBAR_MAX_WIDTH.min(cols.saturating_sub(3).max(1));
            let min = SIDEBAR_MIN_WIDTH.min(max);
            width.clamp(min, max)
        }
        None => default_sidebar,
    };
    let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
    let available = cols.saturating_sub(main_x).max(1);
    // Default right reserve is 32 columns (user-draggable larger while preserving
    // the main content floor); the first reserved column is its vertical border.
    let min_main = MAIN_CONTENT_MIN_WIDTH.min(available.saturating_sub(1));
    let max_right = available.saturating_sub(min_main).max(1);
    let desired_right = prefs
        .right_width
        .map(|w| w.max(1))
        .unwrap_or(RIGHT_SPACE_DEFAULT_WIDTH);
    let right_w = desired_right.min(max_right).max(1);
    let main_w = available.saturating_sub(right_w).max(1);
    LayoutMetrics {
        sidebar_w,
        main_w,
        right_w,
    }
}

#[allow(clippy::too_many_arguments)]
fn divider_hit_at(
    x: usize,
    y: usize,
    cols: usize,
    rows: usize,
    editor_rows: usize,
    input_footer_rows: usize,
    pending_prompt_rows: usize,
    prefs: &TuiLayoutPrefs,
) -> Option<ResizeHandle> {
    let metrics = layout_metrics(cols, prefs);
    let main_x = if metrics.sidebar_w > 0 {
        metrics.sidebar_w + 1
    } else {
        0
    };
    // Vertical dividers are only hittable on the body rows (not header/footer).
    // Expand the hit zone into the non-main side only: sidebar divider is hittable
    // on two sidebar columns + border; right divider on border + two right-panel
    // columns. This keeps all main-content columns (including fold arrows/text)
    // from being mistaken for a divider drag.
    if y >= 2 && y <= rows.saturating_sub(1) {
        if metrics.sidebar_w > 0 {
            let border = metrics.sidebar_w + 1;
            if x >= border.saturating_sub(DIVIDER_HIT_HALF_WIDTH) && x <= border {
                return Some(ResizeHandle::Sidebar);
            }
        }
        let border = main_x + metrics.main_w + 1;
        if x >= border && x <= border.saturating_add(DIVIDER_HIT_HALF_WIDTH) {
            return Some(ResizeHandle::Right);
        }
    }
    let sep_y = transcript_height_for(rows, editor_rows, input_footer_rows, pending_prompt_rows)
        .saturating_add(pending_prompt_rows)
        .saturating_add(2);
    if x > main_x && x <= main_x + metrics.main_w && y == sep_y {
        return Some(ResizeHandle::Input);
    }
    None
}

fn input_rows_from_drag_y(
    y: usize,
    rows: usize,
    input_footer_rows: usize,
    pending_prompt_rows: usize,
) -> usize {
    let max_rows = rows
        .saturating_sub(4)
        .saturating_sub(input_footer_rows)
        .saturating_sub(pending_prompt_rows)
        .max(1);
    rows.saturating_sub(y)
        .saturating_sub(1)
        .saturating_sub(input_footer_rows)
        .clamp(1, max_rows)
}

fn layout_widths_with(cols: usize, prefs: &TuiLayoutPrefs) -> (usize, usize) {
    let metrics = layout_metrics(cols, prefs);
    (metrics.sidebar_w, metrics.main_w)
}

#[cfg(test)]
fn layout_widths(cols: usize) -> (usize, usize) {
    layout_widths_with(cols, &TuiLayoutPrefs::default())
}

fn tui_state_path_in(agent_dir: &Path) -> PathBuf {
    agent_dir.join("tui-state.json")
}

fn load_tui_state_from(path: &Path) -> TuiState {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_tui_state_to(path: &Path, state: &TuiState) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let raw = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, raw).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            // Windows may refuse rename-over-existing in some filesystems;
            // fall back to replacing the file non-atomically.
            if path.exists() {
                let _ = std::fs::remove_file(path);
                if std::fs::rename(&tmp, path).is_ok() {
                    return Ok(());
                }
            }
            Err(format!("rename {}: {e}", path.display()))
        }
    }
}

fn load_tui_state_in(agent_dir: &Path) -> TuiState {
    load_tui_state_from(&tui_state_path_in(agent_dir))
}

fn save_tui_state_in(agent_dir: &Path, state: &TuiState) -> Result<(), String> {
    save_tui_state_to(&tui_state_path_in(agent_dir), state)
}

fn sidebar_width_for(cols: usize) -> usize {
    if cols >= 100 {
        28
    } else if cols >= 78 {
        24
    } else if cols >= 62 {
        20
    } else {
        0
    }
}

fn divider_line_ansi(width: usize, hover_col: Option<usize>) -> String {
    let mut out = String::new();
    let mut buf = String::new();
    let flush = |out: &mut String, buf: &mut String| {
        if !buf.is_empty() {
            out.push_str(GRAY);
            out.push_str(buf);
            out.push_str(RESET);
            buf.clear();
        }
    };
    for idx in 0..width {
        if Some(idx) == hover_col {
            flush(&mut out, &mut buf);
            out.push_str(BOLD_CYAN);
            out.push('↕');
            out.push_str(RESET);
        } else {
            buf.push('─');
        }
    }
    flush(&mut out, &mut buf);
    out
}

fn pad_display(text: &str, width: usize) -> String {
    let mut out = truncate_chars(text, width);
    let used = display_width(&out);
    if used < width {
        out.push_str(&" ".repeat(width - used));
    }
    out
}

fn fixed_style(style: &str, text: &str, width: usize) -> String {
    format!("{style}{}{RESET}", pad_display(text, width))
}

/// Produce row-level terminal updates for the changed rows of a frame.
/// Only moves the cursor to changed rows; never clears the whole screen.
fn frame_row_updates(prev_frame: &mut [String], frame: &[String]) -> String {
    let mut updates = String::new();
    for (idx, line) in frame.iter().enumerate() {
        if prev_frame.get(idx) != Some(line) {
            updates.push_str(&format!("\x1b[{};1H{}\x1b[0m\x1b[K", idx + 1, line));
            if let Some(slot) = prev_frame.get_mut(idx) {
                *slot = line.clone();
            }
        }
    }
    updates
}

fn build_question_modal_rows(
    modal: &QuestionModal,
    main_w: usize,
) -> Vec<(String, &'static str, Option<usize>)> {
    let box_w = main_w.saturating_sub(2).clamp(20, 78);
    let inner = box_w.saturating_sub(2);
    let mut rows: Vec<(String, &'static str, Option<usize>)> = Vec::new();
    rows.push((format!(" ┌{}┐", "─".repeat(inner)), CYAN, None));
    let box_row = |content: String| format!(" │{}│", pad_display(&content, inner));
    for part in wrap_text(&modal.question, inner.saturating_sub(3).max(1)) {
        rows.push((box_row(format!(" {}", part)), BOLD, None));
    }
    rows.push((box_row(String::new()), "", None));
    for (idx, option) in modal.options.iter().enumerate() {
        let selected = modal.selected == idx && !modal.input_mode;
        let marker = if selected { "▸" } else { " " };
        let content = format!(" {marker} {}. {}", idx + 1, option);
        rows.push((
            box_row(content),
            if selected { REVERSE } else { "" },
            Some(idx),
        ));
    }
    let custom_index = modal.options.len();
    let custom_selected = modal.selected == custom_index && !modal.input_mode;
    let marker = if custom_selected { "▸" } else { " " };
    let custom_text = if modal.input_mode && !modal.input.is_empty() {
        format!(" {marker} ✎ Other: {}", modal.input)
    } else {
        format!(" {marker} ✎ Other (type your own answer)")
    };
    rows.push((
        box_row(custom_text),
        if custom_selected { REVERSE } else { "" },
        Some(custom_index),
    ));
    if modal.input_mode {
        rows.push((
            box_row(format!(" ✎ > {}█", modal.input)),
            CYAN,
            Some(custom_index),
        ));
    }
    rows.push((box_row(String::new()), "", None));
    rows.push((
        truncate_chars(
            &format!(
                " └{}┘  ↑↓ select · Enter confirm · Esc cancel",
                "─".repeat(inner)
            ),
            main_w,
        ),
        CYAN,
        None,
    ));
    rows
}

type DeleteModalHit = (usize, usize, usize);
type DeleteModalRow = (String, &'static str, Vec<DeleteModalHit>);

fn build_delete_confirm_modal_rows(
    modal: &DeleteConfirmModal,
    main_w: usize,
) -> Vec<DeleteModalRow> {
    let box_w = main_w.saturating_sub(2).clamp(20, 78);
    let inner = box_w.saturating_sub(2);
    let mut rows: Vec<DeleteModalRow> = Vec::new();
    rows.push((format!(" ┌{}┐", "─".repeat(inner)), CYAN, Vec::new()));
    let box_row = |content: String| format!(" │{}│", pad_display(&content, inner));
    rows.push((box_row(" Delete current session?".into()), BOLD, Vec::new()));
    rows.push((box_row(String::new()), "", Vec::new()));
    for part in wrap_text(&modal.label, inner.saturating_sub(3).max(1)) {
        rows.push((box_row(format!(" {part}")), "", Vec::new()));
    }
    let path_text = modal.path.display().to_string();
    for part in wrap_text(&path_text, inner.saturating_sub(3).max(1)) {
        rows.push((box_row(format!(" {part}")), GRAY, Vec::new()));
    }
    rows.push((box_row(String::new()), "", Vec::new()));

    let cancel_label = "[ Cancel ]";
    let delete_label = if inner >= 34 {
        "[ Delete session ]"
    } else {
        "[ Delete ]"
    };
    let cancel_w = display_width(cancel_label);
    let delete_w = display_width(delete_label);
    let gap = if inner >= cancel_w + delete_w + 4 {
        4
    } else {
        2
    };
    let total = cancel_w + gap + delete_w;
    let left_pad = inner.saturating_sub(total) / 2;
    let cancel_selected = modal.selected == 0;
    let cancel_ansi = if cancel_selected {
        format!("\x1b[1;38;5;16;48;5;81m{cancel_label}\x1b[0m")
    } else {
        format!("\x1b[38;5;250m{cancel_label}\x1b[0m")
    };
    let delete_ansi = if !cancel_selected {
        format!("\x1b[1;38;5;231;48;5;203m{delete_label}\x1b[0m")
    } else {
        format!("\x1b[38;5;203m{delete_label}\x1b[0m")
    };
    let spacer = " ".repeat(gap);
    let pad_left = " ".repeat(left_pad);
    let pad_right = " ".repeat(inner.saturating_sub(left_pad + total));
    let buttons = format!(" │{pad_left}{cancel_ansi}{spacer}{delete_ansi}{pad_right}│");
    let cancel_start = 3 + left_pad;
    let cancel_end = cancel_start + cancel_w - 1;
    let delete_start = cancel_end + 1 + gap;
    let delete_end = delete_start + delete_w - 1;
    rows.push((
        buttons,
        "",
        vec![(cancel_start, cancel_end, 0), (delete_start, delete_end, 1)],
    ));
    rows.push((box_row(String::new()), "", Vec::new()));
    rows.push((format!(" └{}┘", "─".repeat(inner)), CYAN, Vec::new()));
    rows.push((
        truncate_chars(
            "   ←→ select · Enter confirm · y confirm · n/Esc cancel",
            main_w,
        ),
        CYAN,
        Vec::new(),
    ));
    rows
}

fn editor_content_width(main_w: usize) -> usize {
    main_w.saturating_sub(EDITOR_PREFIX_WIDTH).max(1)
}

/// Character ranges of `@path` file-reference tokens: `@` at line start or
/// preceded by whitespace, extending until the next whitespace (unfinished
/// tokens included; multiple tokens supported; `user@host` is not a token).
fn file_reference_char_ranges(line: &[char]) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut i = 0usize;
    while i < line.len() {
        if line[i] == '@' && (i == 0 || line[i - 1].is_whitespace()) {
            let start = i;
            i += 1;
            while i < line.len() && !line[i].is_whitespace() {
                i += 1;
            }
            ranges.push((start, i));
        } else {
            i += 1;
        }
    }
    ranges
}

/// Render an editor visual row with `@path` tokens highlighted. Text/cursor
/// geometry and copied text remain the original plain characters.
#[allow(clippy::too_many_arguments)]
fn render_editor_line_ansi(
    prefix: &str,
    logical_line: &[char],
    visual_start: usize,
    visible: &str,
    base_style: &str,
    token_style: &str,
    max_width: usize,
) -> String {
    let ranges = file_reference_char_ranges(logical_line);
    let mut out = String::new();
    let mut used = 0usize;
    let mut prefix_text = String::new();
    for c in prefix.chars() {
        let w = char_display_width(c);
        if used + w > max_width {
            break;
        }
        prefix_text.push(c);
        used += w;
    }
    if !prefix_text.is_empty() {
        out.push_str(base_style);
        out.push_str(&prefix_text);
        out.push_str(RESET);
    }
    let mut run = String::new();
    let mut run_token = false;
    let mut run_active = false;
    for (offset, c) in visible.chars().enumerate() {
        let w = char_display_width(c);
        if used + w > max_width {
            break;
        }
        let idx = visual_start + offset;
        let is_token = ranges
            .iter()
            .any(|(start, end)| idx >= *start && idx < *end);
        if run_active && is_token != run_token {
            out.push_str(if run_token { token_style } else { base_style });
            out.push_str(&run);
            out.push_str(RESET);
            run.clear();
        }
        run_token = is_token;
        run_active = true;
        run.push(c);
        used += w;
    }
    if run_active {
        out.push_str(if run_token { token_style } else { base_style });
        out.push_str(&run);
        out.push_str(RESET);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EditorVisualLine {
    line_idx: usize,
    start: usize,
    end: usize,
    is_first: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EditorRowGeometry {
    screen_row: usize, // 1-based terminal row
    line_idx: usize,
    start: usize,             // inclusive char offset in the logical line
    end: usize,               // exclusive char offset in the logical line
    content_start_col: usize, // 1-based screen column of the first content cell
    content_width: usize,     // display width of the visible slice
}

/// Map a finished screen selection onto an editor range. Wrapped visual rows
/// share one logical line, so a selection spanning them maps to a contiguous
/// character range; selection across logical lines keeps the newline between
/// them. Returns exclusive `(line, col)` boundaries.
fn editor_selection_char_range(
    selection: &TextSelection,
    rows: &[EditorRowGeometry],
    lines: &[Vec<char>],
) -> Option<((usize, usize), (usize, usize))> {
    let (start, end) = selection.normalized();
    let mut first: Option<(usize, usize)> = None;
    let mut last_end: Option<(usize, usize)> = None;
    for geometry in rows {
        if geometry.screen_row < start.row || geometry.screen_row > end.row {
            continue;
        }
        let sel_start = if geometry.screen_row == start.row {
            start.col
        } else {
            selection.min_col
        };
        let sel_end = if geometry.screen_row == end.row {
            end.col
        } else {
            selection.max_col
        };
        if sel_end < sel_start {
            continue;
        }
        let Some(line) = lines.get(geometry.line_idx) else {
            continue;
        };
        let slice_start = geometry.start.min(line.len());
        let slice_end = geometry.end.min(line.len());
        if slice_start >= slice_end {
            continue;
        }
        let slice = &line[slice_start..slice_end];
        let mut cell_start = geometry.content_start_col;
        let mut local_first: Option<usize> = None;
        let mut local_end: Option<usize> = None;
        for (offset, ch) in slice.iter().enumerate() {
            let width = char_display_width(*ch).max(1);
            let cell_end = cell_start + width - 1;
            if cell_end >= sel_start && cell_start <= sel_end {
                if local_first.is_none() {
                    local_first = Some(offset);
                }
                local_end = Some(offset + 1);
            }
            cell_start += width;
        }
        if let (Some(lo), Some(hi)) = (local_first, local_end) {
            if first.is_none() {
                first = Some((geometry.line_idx, slice_start + lo));
            }
            last_end = Some((geometry.line_idx, slice_start + hi));
        }
    }
    let (start_pos, end_pos) = (first?, last_end?);
    if start_pos < end_pos {
        Some((start_pos, end_pos))
    } else {
        None
    }
}

/// Map a terminal click inside the input editor to an editor cursor `(row, col)`.
/// Returns `None` when the click is outside the bordered main-content columns or
/// not on a rendered editor row. Clicking on the left prefix maps to the start of
/// the visual slice; clicking beyond the visible text maps to its end. Double-width
/// characters treat the left cell as before and the right cell as after.
fn editor_cursor_at_screen_pos(
    x: usize,
    y: usize,
    rows: &[EditorRowGeometry],
    lines: &[Vec<char>],
    main_start_col: usize,
    main_end_col: usize,
) -> Option<(usize, usize)> {
    if x < main_start_col || x > main_end_col {
        return None;
    }
    let geometry = rows.iter().find(|geometry| geometry.screen_row == y)?;
    let line = lines.get(geometry.line_idx)?;
    let slice_start = geometry.start.min(line.len());
    let slice_end = geometry.end.min(line.len());
    let slice = &line[slice_start..slice_end];
    if slice.is_empty() {
        return Some((geometry.line_idx, slice_start));
    }
    let mut cell = geometry.content_start_col;
    for (idx, ch) in slice.iter().enumerate() {
        let width = char_display_width(*ch).max(1);
        if x < cell {
            return Some((geometry.line_idx, slice_start + idx));
        }
        if x < cell + width {
            let boundary = if x == cell { idx } else { idx + 1 };
            return Some((geometry.line_idx, slice_start + boundary));
        }
        cell += width;
    }
    Some((geometry.line_idx, slice_end))
}

fn wrap_editor_lines(lines: &[Vec<char>], content_width: usize) -> Vec<EditorVisualLine> {
    let width = content_width.max(1);
    let mut out = Vec::new();
    for (line_idx, line) in lines.iter().enumerate() {
        if line.is_empty() {
            out.push(EditorVisualLine {
                line_idx,
                start: 0,
                end: 0,
                is_first: true,
            });
            continue;
        }
        let mut start = 0usize;
        while start < line.len() {
            let mut used = 0usize;
            let mut end = start;
            while end < line.len() {
                let w = char_display_width(line[end]);
                if end > start && used + w > width {
                    break;
                }
                used += w;
                end += 1;
                if used >= width {
                    break;
                }
            }
            if end == start {
                end = (start + 1).min(line.len());
            }
            out.push(EditorVisualLine {
                line_idx,
                start,
                end,
                is_first: start == 0,
            });
            start = end;
        }
    }
    if out.is_empty() {
        out.push(EditorVisualLine {
            line_idx: 0,
            start: 0,
            end: 0,
            is_first: true,
        });
    }
    out
}

fn editor_visual_text(line: &[char], visual: &EditorVisualLine) -> String {
    line[visual.start.min(line.len())..visual.end.min(line.len())]
        .iter()
        .collect()
}

fn merge_pending_prompts(
    _old: &[PendingPrompt],
    steering: &[dipi_core::agent::PendingPromptInfo],
    follow_up: &[dipi_core::agent::PendingPromptInfo],
) -> Vec<PendingPrompt> {
    let mut merged = Vec::new();
    for prompt in steering {
        merged.push(PendingPrompt {
            id: prompt.id.clone(),
            kind: QueueKind::Steer,
            text: prompt.text.clone(),
        });
    }
    for prompt in follow_up {
        merged.push(PendingPrompt {
            id: prompt.id.clone(),
            kind: QueueKind::Queue,
            text: prompt.text.clone(),
        });
    }
    merged
}

fn build_pending_prompt_block(prompts: &[PendingPrompt], main_w: usize) -> PendingPromptBlock {
    let mut rows: Vec<Option<String>> = Vec::new();
    let mut cancel_hits = Vec::new();
    let reserve_w = PENDING_PROMPT_BUTTON_RESERVE;
    let text_width = main_w
        .saturating_sub(PENDING_PROMPT_PREFIX_WIDTH + reserve_w)
        .max(8);
    let cancel_w = display_width(PENDING_PROMPT_CANCEL);
    for (idx, prompt) in prompts.iter().take(MAX_PENDING_PROMPTS).enumerate() {
        if idx > 0 {
            rows.push(None);
        }
        let prefix = format!("{} ", prompt.kind.label());
        let continuation_prefix = " ".repeat(PENDING_PROMPT_PREFIX_WIDTH);
        let wrapped = wrap_text(&prompt.text, text_width);
        let lines = if wrapped.is_empty() {
            vec![String::new()]
        } else {
            wrapped
        };
        let suffix_first = format!(" {}", PENDING_PROMPT_CANCEL);
        let suffix_continuation = " ".repeat(display_width(&suffix_first));
        for (line_idx, line) in lines.iter().enumerate() {
            let prefix_text = if line_idx == 0 {
                prefix.as_str()
            } else {
                continuation_prefix.as_str()
            };
            let suffix = if line_idx == 0 {
                suffix_first.as_str()
            } else {
                suffix_continuation.as_str()
            };
            let line_width = display_width(line);
            let pad = text_width.saturating_sub(line_width);
            let mut raw = format!("{prefix_text}{line}{}{suffix}", " ".repeat(pad));
            let used = display_width(&raw);
            if used < main_w {
                raw.push_str(&" ".repeat(main_w - used));
            }
            if line_idx == 0 {
                cancel_hits.push(PendingCancelHit {
                    row_offset: rows.len(),
                    button_start_col: main_w.saturating_sub(cancel_w) + 1,
                    prompt_index: idx,
                });
            }
            rows.push(Some(format!("{PROMPT_STYLE}{raw}{RESET}")));
        }
    }
    PendingPromptBlock { rows, cancel_hits }
}

fn pending_prompt_block_height(prompts: &[PendingPrompt], main_w: usize) -> usize {
    build_pending_prompt_block(prompts, main_w).rows.len()
}

fn editor_cursor_visual(
    visuals: &[EditorVisualLine],
    lines: &[Vec<char>],
    row: usize,
    col: usize,
) -> (usize, usize) {
    let line = lines.get(row).map(Vec::as_slice).unwrap_or(&[]);
    let col = col.min(line.len());
    let candidates: Vec<usize> = visuals
        .iter()
        .enumerate()
        .filter_map(|(idx, v)| (v.line_idx == row).then_some(idx))
        .collect();
    let mut chosen = candidates.last().copied().unwrap_or(0);
    for (pos, &idx) in candidates.iter().enumerate() {
        let v = &visuals[idx];
        if col < v.end {
            chosen = idx;
            break;
        }
        if col == v.end && (v.end == line.len() || pos + 1 == candidates.len()) {
            chosen = idx;
            break;
        }
    }
    let v = &visuals[chosen];
    let cursor_cells = line[v.start.min(line.len())..col.min(line.len())]
        .iter()
        .map(|c| char_display_width(*c))
        .sum();
    (chosen, cursor_cells)
}

fn editor_visible_rows(visual_count: usize, override_rows: Option<usize>, rows: usize) -> usize {
    let max_rows = rows.saturating_sub(4).max(1);
    let desired = override_rows.unwrap_or_else(|| visual_count.clamp(1, AUTO_EDITOR_MAX_ROWS));
    desired.clamp(1, max_rows)
}

fn transcript_height_for(
    rows: usize,
    editor_rows: usize,
    input_footer_rows: usize,
    pending_prompt_rows: usize,
) -> usize {
    let rows = rows.max(1);
    // header (1) + transcript + pending prompts + separator (1) + editor_rows
    // + input footer + key footer (1)
    rows.saturating_sub(
        editor_rows
            .saturating_add(3)
            .saturating_add(input_footer_rows)
            .saturating_add(pending_prompt_rows),
    )
    .max(1)
}

fn scroll_offset_for_pinned_top(
    total_lines: usize,
    transcript_h: usize,
    pinned_top: usize,
) -> usize {
    total_lines.saturating_sub(pinned_top.saturating_add(transcript_h))
}

fn footer_text(streaming: bool) -> String {
    let hints = if streaming {
        FOOTER_HINTS.replacen("Enter send", "Enter steer · Ctrl+E queue", 1)
    } else {
        FOOTER_HINTS.replacen("Esc abort · ", "", 1)
    };
    let suffix = if streaming {
        "Ctrl+C abort"
    } else {
        "Ctrl+Q quit"
    };
    format!(" {hints} | {suffix}")
}

fn activity_status_text(kind: ActivityKind) -> String {
    format!("{} {}", kind.icon(), kind.label())
}

fn activity_status_text_width(kind: ActivityKind) -> usize {
    display_width(kind.icon()) + 1 + display_width(kind.label())
}

fn activity_status_style(kind: ActivityKind) -> &'static str {
    if kind.is_active() {
        INPUT_FOOTER_STATUS_STYLE
    } else {
        INPUT_FOOTER_IDLE_STYLE
    }
}

fn activity_status_visible_width(kind: ActivityKind, include_scanner: bool) -> usize {
    let base = activity_status_text_width(kind);
    if kind.is_active() && include_scanner {
        base + 1 + ACTIVITY_SCANNER_WIDTH
    } else {
        base
    }
}

fn max_active_activity_status_width() -> usize {
    [
        ActivityKind::WaitingForModel,
        ActivityKind::Thinking,
        ActivityKind::GeneratingResponse,
        ActivityKind::CallingCommand,
        ActivityKind::CallingMcpRequest,
        ActivityKind::CallingFileEdit,
        ActivityKind::CallingTool,
    ]
    .into_iter()
    .map(|kind| activity_status_visible_width(kind, true))
    .max()
    .unwrap_or(0)
}

fn activity_status_ansi(kind: ActivityKind, frame: usize, include_scanner: bool) -> String {
    let text = activity_status_text(kind);
    let style = activity_status_style(kind);
    if kind.is_active() && include_scanner {
        let width = activity_status_text_width(kind) + 1 + ACTIVITY_SCANNER_WIDTH;
        RenderedLine::activity(text, style).to_ansi_with_frame(width, frame, true)
    } else {
        format!("{style}{text}{RESET}")
    }
}

fn truncate_left_with_ellipsis(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if display_width(text) <= width {
        return text.to_string();
    }
    if width == 1 {
        return "…".to_string();
    }
    let budget = width - 1;
    let mut used = 0usize;
    let mut tail: Vec<char> = Vec::new();
    for c in text.chars().rev() {
        let w = char_display_width(c);
        if used + w > budget {
            break;
        }
        used += w;
        tail.push(c);
    }
    tail.reverse();
    let mut out = String::from("…");
    out.extend(tail);
    out
}

fn input_footer_inner_width(main_w: usize) -> usize {
    let pad = INPUT_FOOTER_PAD_X.min(main_w / 2);
    main_w.saturating_sub(pad * 2).max(1)
}

fn input_footer_right_full(model: &str, thinking: &str, context: &str) -> String {
    format!("{model} | {thinking} | {context}")
}

fn fit_input_footer_right_parts(
    model: &str,
    thinking: &str,
    context_full: &str,
    context_compact: &str,
    width: usize,
) -> (String, Option<String>, Option<String>) {
    for context_field in [context_full, context_compact] {
        let fixed = display_width(thinking) + display_width(context_field) + 6;
        if fixed + 1 > width {
            continue;
        }
        let budget = width - fixed;
        let model_fit = truncate_chars(model, budget);
        let line = format!("{model_fit} | {thinking} | {context_field}");
        if display_width(&line) <= width {
            return (
                model_fit,
                Some(thinking.to_string()),
                Some(context_field.to_string()),
            );
        }
    }
    let compact = format!("{model} | {thinking} | {context_compact}");
    (truncate_chars(&compact, width), None, None)
}

#[cfg(test)]
fn fit_input_footer_right(
    model: &str,
    thinking: &str,
    context_full: &str,
    context_compact: &str,
    width: usize,
) -> String {
    let (model, thinking, context) =
        fit_input_footer_right_parts(model, thinking, context_full, context_compact, width);
    let mut parts = vec![model];
    if let Some(thinking) = thinking {
        parts.push(thinking);
    }
    if let Some(context) = context {
        parts.push(context);
    }
    parts.join(" | ")
}

fn input_footer_sep_ansi() -> String {
    format!("{INPUT_FOOTER_SEP_STYLE} | {RESET}")
}

fn render_input_footer_right_ansi(
    model: &str,
    thinking: Option<&str>,
    context: Option<&str>,
    context_style: &str,
) -> String {
    let mut out = format!("{INPUT_FOOTER_MODEL_STYLE}{model}{RESET}");
    if let Some(thinking) = thinking {
        out.push_str(&input_footer_sep_ansi());
        out.push_str(&format!("{INPUT_FOOTER_THINKING_STYLE}{thinking}{RESET}"));
    }
    if let Some(context) = context {
        out.push_str(&input_footer_sep_ansi());
        out.push_str(&format!("{context_style}{context}{RESET}"));
    }
    out
}

fn fit_input_footer_left(
    cwd: &str,
    kind: ActivityKind,
    frame: usize,
    width: usize,
) -> (String, usize) {
    let mut include_scanner = kind.is_active();
    loop {
        let status_w = activity_status_visible_width(kind, include_scanner);
        let needed = 3 + 1 + status_w;
        if width >= needed {
            let cwd_budget = width - 3 - status_w;
            let cwd_fit = truncate_left_with_ellipsis(cwd, cwd_budget);
            let status_ansi = activity_status_ansi(kind, frame, include_scanner);
            let used = display_width(&cwd_fit) + 3 + status_w;
            let line = format!(
                "{INPUT_FOOTER_CWD_STYLE}{cwd_fit}{RESET}{INPUT_FOOTER_SEP_STYLE} | {RESET}{status_ansi}"
            );
            return (line, used);
        }
        if include_scanner {
            include_scanner = false;
            continue;
        }
        break;
    }
    // Extremely narrow: keep the real status icon and truncate its label.
    let icon = kind.icon();
    let icon_w = display_width(icon);
    let label_budget = width.saturating_sub(icon_w + 1);
    let label = if label_budget >= 2 {
        truncate_chars(kind.label(), label_budget)
    } else {
        String::new()
    };
    let text = if label.is_empty() {
        icon.to_string()
    } else {
        format!("{icon} {label}")
    };
    let used = display_width(&text).min(width);
    let style = activity_status_style(kind);
    (format!("{style}{text}{RESET}"), used)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct InputFooterContent {
    cwd: String,
    status: ActivityKind,
    model: String,
    thinking: String,
    context_full: String,
    context_compact: String,
    context_style: &'static str,
}

fn input_footer_required_rows(main_w: usize, content: &InputFooterContent) -> usize {
    let inner_w = input_footer_inner_width(main_w);
    let left_w = display_width(&content.cwd) + 3 + max_active_activity_status_width();
    let right_w = display_width(&input_footer_right_full(
        &content.model,
        &content.thinking,
        &content.context_full,
    ));
    if left_w.saturating_add(2).saturating_add(right_w) <= inner_w {
        1
    } else {
        2
    }
}

fn input_footer_block_rows(main_w: usize, content: &InputFooterContent) -> usize {
    input_footer_required_rows(main_w, content) + INPUT_FOOTER_BOTTOM_GAP
}

fn with_input_footer_bg(raw: &str) -> String {
    let rebg = format!("{RESET}{INPUT_FOOTER_BG}");
    format!("{INPUT_FOOTER_BG}{}{RESET}", raw.replace(RESET, &rebg))
}

fn wrap_input_footer_inner(inner_ansi: &str, main_w: usize) -> String {
    let pad = INPUT_FOOTER_PAD_X.min(main_w / 2);
    let inner_w = input_footer_inner_width(main_w);
    let inner = pad_ansi_to_width(inner_ansi, inner_w);
    let right_pad = main_w.saturating_sub(pad + inner_w);
    let raw = format!("{}{}{}", " ".repeat(pad), inner, " ".repeat(right_pad));
    with_input_footer_bg(&raw)
}

fn render_input_footer_rows(
    content: &InputFooterContent,
    frame: usize,
    main_w: usize,
) -> Vec<String> {
    let inner_w = input_footer_inner_width(main_w);
    if input_footer_required_rows(main_w, content) == 1 {
        let (left_ansi, left_w) =
            fit_input_footer_left(&content.cwd, content.status, frame, inner_w);
        let thinking_field = content.thinking.clone();
        let right_plain =
            input_footer_right_full(&content.model, &content.thinking, &content.context_full);
        let right_w = display_width(&right_plain);
        if left_w.saturating_add(2).saturating_add(right_w) <= inner_w {
            let gap = inner_w - left_w - right_w;
            let right_ansi = render_input_footer_right_ansi(
                &content.model,
                Some(&thinking_field),
                Some(&content.context_full),
                content.context_style,
            );
            let inner = format!("{left_ansi}{}{right_ansi}", " ".repeat(gap));
            return vec![wrap_input_footer_inner(&inner, main_w)];
        }
    }
    let (left_ansi, _) = fit_input_footer_left(&content.cwd, content.status, frame, inner_w);
    let (model_part, thinking_part, context_part) = fit_input_footer_right_parts(
        &content.model,
        &content.thinking,
        &content.context_full,
        &content.context_compact,
        inner_w,
    );
    let right_w = display_width(&model_part)
        + thinking_part
            .as_ref()
            .map(|part| 3 + display_width(part))
            .unwrap_or(0)
        + context_part
            .as_ref()
            .map(|part| 3 + display_width(part))
            .unwrap_or(0);
    let right_ansi = render_input_footer_right_ansi(
        &model_part,
        thinking_part.as_deref(),
        context_part.as_deref(),
        content.context_style,
    );
    let left_pad = inner_w.saturating_sub(right_w);
    let inner_right = format!("{}{right_ansi}", " ".repeat(left_pad));
    vec![
        wrap_input_footer_inner(&left_ansi, main_w),
        wrap_input_footer_inner(&inner_right, main_w),
    ]
}

fn styled_line(style: &str, text: &str, width: usize) -> String {
    format!("{style}{}{RESET}", truncate_chars(text, width))
}

fn pad_ansi_to_width(line: &str, width: usize) -> String {
    let used = display_width(&strip_ansi_sequences(line));
    if used >= width {
        line.to_string()
    } else {
        format!("{line}{}", " ".repeat(width - used))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScreenPos {
    row: usize, // 1-based terminal row
    col: usize, // 1-based terminal column
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TextSelection {
    anchor: ScreenPos,
    focus: ScreenPos,
    finished: bool,
    min_col: usize,
    max_col: usize,
}

impl TextSelection {
    fn normalized(&self) -> (ScreenPos, ScreenPos) {
        let anchor = (self.anchor.row, self.anchor.col);
        let focus = (self.focus.row, self.focus.col);
        if anchor <= focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }
}

fn strip_ansi_sequences(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                for n in chars.by_ref() {
                    if ('@'..='~').contains(&n) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                let mut esc = false;
                for n in chars.by_ref() {
                    if n == '\x07' || (esc && n == '\\') {
                        break;
                    }
                    esc = n == '\x1b';
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
fn extract_selected_text(frame: &[String], selection: &TextSelection) -> String {
    extract_selected_text_with_prefixes(frame, selection, &[])
}

#[cfg(test)]
fn extract_selected_text_with_prefixes(
    frame: &[String],
    selection: &TextSelection,
    copy_prefix_ends: &[usize],
) -> String {
    extract_selected_text_with_metadata(frame, selection, copy_prefix_ends, &[], &[], &[], &[])
}

fn extract_selected_text_with_metadata(
    frame: &[String],
    selection: &TextSelection,
    copy_prefix_ends: &[usize],
    copy_content_ends: &[usize],
    copy_join_previous: &[bool],
    copy_skip: &[bool],
    copy_skip_ranges: &[Option<(usize, usize)>],
) -> String {
    let (start, end) = selection.normalized();
    let mut lines: Vec<(String, bool)> = Vec::new();
    for row in start.row..=end.row {
        let Some(line) = frame.get(row.saturating_sub(1)) else {
            continue;
        };
        let plain = strip_ansi_sequences(line);
        let start_col = if row == start.row {
            start.col
        } else {
            selection.min_col
        };
        let end_col = if row == end.row {
            end.col
        } else {
            selection.max_col
        };
        // Absolute 1-based screen column before which characters are pure UI
        // decoration (indentation/bar/prefix) and should not be copied.
        let row_idx = row.saturating_sub(1);
        if copy_skip.get(row_idx).copied().unwrap_or(false) {
            continue;
        }
        let skip_range = copy_skip_ranges.get(row_idx).and_then(|r| *r);
        let exclude_before = copy_prefix_ends.get(row_idx).copied().unwrap_or(0);
        // For lines with known exact copyable content width (thinking rows),
        // exclude frame padding beyond the content and preserve any real
        // trailing spaces inside the content.
        let content_end = copy_content_ends.get(row_idx).copied().unwrap_or(0);
        let join_previous = copy_join_previous.get(row_idx).copied().unwrap_or(false);
        let mut row_text = String::new();
        let mut col = 1usize;
        for ch in plain.chars() {
            let w = char_display_width(ch).max(1);
            let cell_start = col;
            let cell_end = col.saturating_add(w).saturating_sub(1);
            let within_selection = cell_end >= start_col && cell_start <= end_col;
            let within_content =
                cell_start >= exclude_before && (content_end == 0 || cell_start <= content_end);
            let in_skip_range = skip_range
                .is_some_and(|(start_col, end_col)| cell_end >= start_col && cell_start <= end_col);
            if within_selection && within_content && !in_skip_range {
                row_text.push(ch);
            }
            col = col.saturating_add(w);
        }
        if content_end == 0 {
            row_text = row_text.trim_end().to_string();
        }
        lines.push((row_text, join_previous));
    }
    while lines.last().is_some_and(|(line, _)| line.is_empty()) {
        lines.pop();
    }
    let mut out = String::new();
    for (idx, (line, join_previous)) in lines.into_iter().enumerate() {
        if idx > 0 && !join_previous {
            out.push('\n');
        }
        out.push_str(&line);
    }
    decode_control_chars(&out)
}

fn update_active_sgr(active: &mut String, seq: &str) {
    let params = seq
        .strip_prefix("\x1b[")
        .and_then(|s| s.strip_suffix('m'))
        .unwrap_or("");
    let parts: Vec<&str> = params.split(';').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() || parts.contains(&"0") {
        active.clear();
        if !parts.is_empty() && parts.iter().any(|p| *p != "0") {
            active.push_str(seq);
        }
    } else {
        active.push_str(seq);
    }
}

/// Apply an SGR selection highlight to display columns `[start_col, end_col]`
/// (1-based, inclusive) while preserving the line's existing ANSI styling.
/// Overlay styled columns `[start_col, end_col]` (1-based display columns)
/// while keeping ANSI styles before/after intact.
fn overlay_ansi_columns(line: &str, start_col: usize, end_col: usize, replacement: &str) -> String {
    if start_col == 0 || end_col < start_col {
        return line.to_string();
    }
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut active_style = String::new();
    let mut col = 1usize;
    let mut i = 0usize;
    let mut inserted = false;
    while i < chars.len() {
        if chars[i] == '' && i + 1 < chars.len() && (chars[i + 1] == '[' || chars[i + 1] == ']') {
            let mut seq = String::new();
            seq.push(chars[i]);
            seq.push(chars[i + 1]);
            let csi = chars[i + 1] == '[';
            i += 2;
            let mut prev_esc = false;
            while i < chars.len() {
                let c = chars[i];
                i += 1;
                seq.push(c);
                if csi {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                } else if c == '\x07' || (prev_esc && c == '\\') {
                    break;
                }
                prev_esc = c == '';
            }
            if csi && seq.ends_with('m') {
                update_active_sgr(&mut active_style, &seq);
            }
            if !inserted && col > end_col {
                out.push_str(RESET);
                out.push_str(replacement);
                out.push_str(&active_style);
                inserted = true;
            }
            if inserted || col < start_col {
                out.push_str(&seq);
            }
            continue;
        }
        let c = chars[i];
        i += 1;
        let w = char_display_width(c).max(1);
        let cell_start = col;
        let cell_end = col.saturating_add(w).saturating_sub(1);
        if cell_end < start_col {
            out.push(c);
        } else if cell_start > end_col {
            if !inserted {
                out.push_str(RESET);
                out.push_str(replacement);
                out.push_str(&active_style);
                inserted = true;
            }
            out.push(c);
        }
        col += w;
    }
    if !inserted {
        out.push_str(replacement);
        out.push_str(RESET);
    }
    out
}

fn highlight_ansi_range(line: &str, start_col: usize, end_col: usize) -> String {
    if start_col == 0 || end_col < start_col {
        return line.to_string();
    }
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut active_style = String::new();
    let mut selection_active = false;
    let mut col = 1usize;
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '\x1b' && i + 1 < chars.len() && chars[i + 1] == '[' {
            let start = i;
            i += 2;
            let mut seq = String::from("\x1b[");
            while i < chars.len() {
                let c = chars[i];
                i += 1;
                seq.push(c);
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
            if seq.ends_with('m') {
                update_active_sgr(&mut active_style, &seq);
            }
            out.push_str(&seq);
            if selection_active && seq.ends_with('m') {
                out.push_str(SELECT_STYLE);
            }
            let _ = start;
            continue;
        }
        if chars[i] == '\x1b' && i + 1 < chars.len() && chars[i + 1] == ']' {
            // Pass OSC sequences (e.g. OSC 8 hyperlinks) through unchanged;
            // they occupy no terminal columns.
            let mut seq = String::from("\x1b]");
            i += 2;
            let mut prev_esc = false;
            while i < chars.len() {
                let c = chars[i];
                i += 1;
                seq.push(c);
                if c == '\x07' || (prev_esc && c == '\\') {
                    break;
                }
                prev_esc = c == '\x1b';
            }
            out.push_str(&seq);
            continue;
        }
        let c = chars[i];
        i += 1;
        let w = char_display_width(c).max(1);
        let cell_start = col;
        let cell_end = col.saturating_add(w).saturating_sub(1);
        let selected = cell_end >= start_col && cell_start <= end_col;
        if selected {
            if !selection_active {
                out.push_str(RESET);
                out.push_str(SELECT_STYLE);
                selection_active = true;
            }
            out.push(c);
        } else {
            if selection_active {
                out.push_str(RESET);
                out.push_str(&active_style);
                selection_active = false;
            }
            out.push(c);
        }
        col = col.saturating_add(w);
    }
    if selection_active {
        out.push_str(RESET);
    }
    out
}

fn render_header_line(header: &str, width: usize) -> String {
    styled_line(REVERSE, header, width)
}

fn notification_level_for_info(level: &str) -> (NotificationLevel, std::time::Duration) {
    match level {
        "success" => (NotificationLevel::Success, SUCCESS_NOTIFICATION_TTL),
        "error" => (NotificationLevel::Error, ERROR_NOTIFICATION_TTL),
        "warning" => (NotificationLevel::Warning, INFO_NOTIFICATION_TTL),
        _ => (NotificationLevel::Info, INFO_NOTIFICATION_TTL),
    }
}

fn classify_status_notification(text: &str) -> (NotificationLevel, std::time::Duration) {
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

fn upsert_notification_item(list: &mut Vec<Notification>, item: Notification) {
    if let Some(pos) = list.iter().position(|existing| existing.key == item.key) {
        list.remove(pos);
    }
    list.insert(0, item);
}

fn prune_notification_items(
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

fn with_notification_bg(raw: &str) -> String {
    let rebg = format!("{RESET}{NOTIFICATION_BG}");
    format!("{NOTIFICATION_BG}{}{RESET}", raw.replace(RESET, &rebg))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NotificationOverlayRow {
    row_offset: usize,
    segment: String,
}

fn build_notification_overlay_rows(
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

fn ansi_prefix_to_width(line: &str, max_width: usize) -> String {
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

fn draw_notification_overlay(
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

fn osc52_clipboard_sequence(text: &str) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    format!("\x1b]52;c;{encoded}\x07")
}

fn copy_via_external_command(command: &str, text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    #[cfg(windows)]
    let mut cmd = {
        let mut cmd = Command::new("cmd");
        cmd.arg("/C").arg(command);
        cmd
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(command);
        cmd
    };
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Copy command failed to start: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("Copy command failed: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(format!(
            "Copy command exited with {}: {}",
            output.status, stderr
        ))
    }
}

fn autocomplete_overlay_geometry(transcript_h: usize, item_count: usize) -> (usize, usize) {
    let visible = item_count.min(AUTOCOMPLETE_MAX_ROWS).min(transcript_h);
    (visible, transcript_h.saturating_sub(visible))
}

fn selection_pane_bounds_with(x: usize, cols: usize, prefs: &TuiLayoutPrefs) -> (usize, usize) {
    let cols = cols.max(20);
    let (sidebar_w, main_w) = layout_widths_with(cols, prefs);
    let main_text_w = transcript_content_width(main_w);
    if sidebar_w == 0 {
        (1, main_text_w.min(cols))
    } else if x <= sidebar_w {
        (1, sidebar_w)
    } else {
        let start = sidebar_w + 2;
        let end = (sidebar_w + 1 + main_text_w).min(cols).max(start);
        (start, end)
    }
}

#[cfg(test)]
fn selection_pane_bounds(x: usize, cols: usize) -> (usize, usize) {
    selection_pane_bounds_with(x, cols, &TuiLayoutPrefs::default())
}

fn clamp_screen_pos(x: usize, y: usize) -> ScreenPos {
    let (cols, rows) = terminal_size();
    ScreenPos {
        row: y.clamp(1, rows.max(1)),
        col: x.clamp(1, cols.max(20)),
    }
}

/// Clip a string to at most `width` terminal cells without adding an ellipsis.
#[cfg(test)]
fn clip_display(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for c in text.chars() {
        let w = char_display_width(c);
        if used + w > width {
            break;
        }
        out.push(c);
        used += w;
    }
    out
}

/// Return the visible part of an editor line for a terminal of `width` cells,
/// keeping the cursor (when present) in view, and the cursor's cell offset from
/// the start of the visible content. Uses terminal display widths so CJK/wide
/// characters and IME preedit text line up with the hardware cursor.
#[cfg(test)]
fn editor_visible_slice(line: &[char], cursor_col: Option<usize>, width: usize) -> (String, usize) {
    let avail = width.saturating_sub(2); // prompt prefix "> " or "  "
    match cursor_col {
        Some(col) => {
            let col = col.min(line.len());
            let max_before = width.saturating_sub(4); // leave cursor cell + one cell for IME preedit
            let mut scroll = 0usize;
            let mut before_width: usize = line[..col].iter().map(|c| char_display_width(*c)).sum();
            while before_width > max_before && scroll < col {
                before_width = before_width.saturating_sub(char_display_width(line[scroll]));
                scroll += 1;
            }
            let visible = clip_display(&line[scroll..].iter().collect::<String>(), avail);
            let cursor_cells = line[scroll..col]
                .iter()
                .map(|c| char_display_width(*c))
                .sum::<usize>()
                .min(width.saturating_sub(3));
            (visible, cursor_cells)
        }
        None => (clip_display(&line.iter().collect::<String>(), avail), 0),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LinkSpan {
    start_col: usize,
    end_col: usize,
    uri: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SearchMatch {
    line: usize,
    start_col: usize,
    end_col: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LineSource {
    entry: usize,
    block: u16,
    line_start: usize,
    line_end: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RenderedSource {
    entry: usize,
    block: u16,
}

#[derive(Clone, Debug)]
struct RenderedLine {
    segments: Vec<(String, String)>,
    /// OSC 8 hyperlink regions as 0-based display-column ranges within the line.
    links: Vec<LinkSpan>,
    /// Leading display columns in the main pane that are pure UI decoration
    /// (indent/bar/prefix) and must be stripped when copying text.
    copy_prefix_width: usize,
    /// True when this row is a soft-wrapped continuation of the previous source
    /// line and should be joined back without a newline when copied.
    copy_join_previous: bool,
    /// True when this row is pure UI decoration (e.g. code fence lines) and
    /// should be skipped entirely by screen-text copy.
    copy_skip: bool,
    /// Original transcript source for `/copy selection raw`.
    source: Option<LineSource>,
    /// Trailing animated activity scanner rendered dynamically at display time.
    activity_indicator: bool,
    /// Leading animated spinner rendered dynamically at display time.
    dynamic_spinner: bool,
}

impl RenderedLine {
    fn plain(text: impl Into<String>, style: impl Into<String>) -> Self {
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
    fn activity(text: impl Into<String>, style: impl Into<String>) -> Self {
        let mut line = Self::plain(text, style);
        line.activity_indicator = true;
        line
    }
    fn with_dynamic_spinner(mut self) -> Self {
        self.dynamic_spinner = true;
        self
    }
    fn with_copy_prefix(mut self, width: usize) -> Self {
        self.copy_prefix_width = width;
        self
    }
    fn with_copy_join_previous(mut self) -> Self {
        self.copy_join_previous = true;
        self
    }
    fn with_copy_skip(mut self) -> Self {
        self.copy_skip = true;
        self
    }
    fn text_width(&self) -> usize {
        self.segments
            .iter()
            .map(|(text, _)| display_width(text))
            .sum()
    }
    fn prepend(&mut self, text: &str, style: &str) {
        if text.is_empty() {
            return;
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
    fn plain_text(&self) -> String {
        self.segments.iter().map(|(t, _)| t.as_str()).collect()
    }

    fn with_search_highlights(&self, ranges: &[(usize, usize, bool)]) -> Self {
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
            copy_skip: false,
            source: None,
            activity_indicator: self.activity_indicator,
            dynamic_spinner: self.dynamic_spinner,
        }
    }

    fn is_blank(&self) -> bool {
        self.segments.iter().all(|(t, _)| t.trim().is_empty())
    }
    fn to_ansi_with_frame(&self, width: usize, animation_frame: usize, osc8: bool) -> String {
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

fn compute_search_matches(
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

fn sanitize_rendered_segment(text: &str) -> std::borrow::Cow<'_, str> {
    if text.chars().any(char::is_control) {
        let safe = sanitize_control_chars(text).replace('\n', "␊");
        std::borrow::Cow::Owned(safe)
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

fn push_ansi_chunk(out: &mut String, chunk: &str, style: &str, link: Option<&str>) {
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

fn push_rendered_span(target: &mut Vec<(String, String)>, text: &str, style: &str) {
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

fn starts_with_chars(chars: &[char], idx: usize, marker: &str) -> bool {
    let marker_chars: Vec<char> = marker.chars().collect();
    idx + marker_chars.len() <= chars.len()
        && chars[idx..idx + marker_chars.len()] == marker_chars[..]
}

fn find_marker(chars: &[char], from: usize, marker: &str) -> Option<usize> {
    let marker_chars: Vec<char> = marker.chars().collect();
    if marker_chars.is_empty() || chars.len() < marker_chars.len() || from > chars.len() {
        return None;
    }
    (from..=chars.len() - marker_chars.len())
        .find(|&i| chars[i..i + marker_chars.len()] == marker_chars[..])
}

#[derive(Clone, Debug)]
struct MarkdownSpan {
    text: String,
    style: String,
    link: Option<String>,
}

fn push_markdown_span(target: &mut Vec<MarkdownSpan>, text: &str, style: &str, link: Option<&str>) {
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

fn flush_raw_markdown_span(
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

fn strip_inline_controls(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

fn parse_inline_markdown(text: &str, base_style: &str) -> Vec<MarkdownSpan> {
    parse_inline_markdown_inner(text, base_style, None)
}

fn parse_inline_markdown_inner(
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

fn push_link_span(links: &mut Vec<LinkSpan>, start: usize, end: usize, uri: &str) {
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

fn wrap_spans(spans: &[MarkdownSpan], width: usize) -> Vec<RenderedLine> {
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

fn markdown_cell_plain(cell: &str) -> String {
    parse_inline_markdown(cell, "")
        .into_iter()
        .map(|span| span.text)
        .collect()
}

fn pad_table_cell(text: &str, width: usize, align: TableAlign) -> String {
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

fn render_markdown_table(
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

fn render_markdown_lines(text: &str, width: usize, base_style: &str) -> Vec<RenderedLine> {
    render_markdown_lines_with_source(text, width, base_style, None)
}

fn render_markdown_lines_with_source(
    text: &str,
    width: usize,
    base_style: &str,
    origin: Option<RenderedSource>,
) -> Vec<RenderedLine> {
    let sanitized = sanitize_control_chars(text);
    let mut out = Vec::new();
    let mut code_fence: Option<char> = None;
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
            if code_fence.is_none() {
                let info = leading.trim_start_matches(fc).trim();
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
                code_fence = Some(fc);
                out.push(RenderedLine::plain(format!("  ╰─ {label} ─"), GRAY).with_copy_skip());
                idx += 1;
            } else if code_fence == Some(fc) {
                code_fence = None;
                out.push(RenderedLine::plain("  ╰─ end code ─", GRAY).with_copy_skip());
                idx += 1;
            } else {
                // Mismatched fence inside a code block is rendered as source.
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
fn context_usage_style(percent: f64, known: bool) -> &'static str {
    if !known {
        INPUT_FOOTER_IDLE_STYLE
    } else if percent >= 90.0 {
        INPUT_FOOTER_CONTEXT_HIGH_STYLE
    } else if percent >= 70.0 {
        INPUT_FOOTER_CONTEXT_WARN_STYLE
    } else {
        INPUT_FOOTER_CONTEXT_STYLE
    }
}

#[derive(Default, Clone, Copy)]
struct ContextUsage {
    tokens: u64,
    window: u64,
    percent: f64,
}

impl ContextUsage {
    fn from_stats(stats: &Value) -> Option<Self> {
        let ctx = stats.get("contextUsage")?;
        let tokens = ctx.get("tokens").and_then(Value::as_u64)?;
        let window = ctx
            .get("contextWindow")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let percent = ctx
            .get("percent")
            .and_then(Value::as_f64)
            .unwrap_or_else(|| {
                if window > 0 {
                    tokens as f64 / window as f64 * 100.0
                } else {
                    0.0
                }
            });
        Some(Self {
            tokens,
            window,
            percent,
        })
    }

    fn header_label(&self) -> Option<String> {
        if self.tokens == 0 && self.window == 0 {
            return None;
        }
        if self.window > 0 {
            Some(format!(
                "ctx {:.0}% {}/{}",
                self.percent,
                format_tokens(self.tokens),
                format_tokens(self.window)
            ))
        } else {
            Some(format!("ctx {} tokens", format_tokens(self.tokens)))
        }
    }

    fn compact_label(&self) -> Option<String> {
        if self.tokens == 0 && self.window == 0 {
            return None;
        }
        if self.window > 0 {
            Some(format!("ctx {:.0}%", self.percent))
        } else {
            Some(format!("ctx {} tokens", format_tokens(self.tokens)))
        }
    }

    fn detail_text(&self) -> String {
        if self.window > 0 {
            let remaining = self.window.saturating_sub(self.tokens);
            format!(
                "Context usage: {} / {} tokens ({:.0}%)\nRemaining: ~{} tokens\nWindow: {} tokens",
                format_tokens(self.tokens),
                format_tokens(self.window),
                self.percent,
                format_tokens(remaining),
                format_tokens(self.window)
            )
        } else if self.tokens > 0 {
            format!(
                "Context usage: ~{} tokens (context window unknown)",
                format_tokens(self.tokens)
            )
        } else {
            "Context usage: 0 tokens".into()
        }
    }
}

#[derive(Default)]
struct ProcessStats {
    modified_files: BTreeSet<String>,
    commands: usize,
    mcp_requests: usize,
    other_tools: usize,
    thinking_blocks: usize,
    tokens: u64,
    has_assistant: bool,
}

impl ProcessStats {
    fn add_assistant(&mut self, blocks: &[ContentBlock], tokens: u64) {
        self.has_assistant = true;
        self.tokens = self.tokens.saturating_add(tokens);
        for block in blocks {
            match block {
                ContentBlock::Thinking { thinking, .. } => {
                    if !thinking.trim().is_empty() {
                        self.thinking_blocks += 1;
                    }
                }
                ContentBlock::ToolCall { name, .. } => {
                    if name.starts_with("mcp__")
                        || matches!(
                            name.as_str(),
                            "list_mcp_resources"
                                | "list_mcp_resource_templates"
                                | "read_mcp_resource"
                        )
                    {
                        self.mcp_requests += 1;
                    } else if name == "bash" || name == "powershell" {
                        self.commands += 1;
                    } else if name == "write" || name == "edit" {
                        // Count modified files only after a successful tool result
                        // (streaming tool-call arguments are not valid JSON yet).
                    } else {
                        self.other_tools += 1;
                    }
                }
                _ => {}
            }
        }
    }

    fn has_process(&self) -> bool {
        self.thinking_blocks > 0
            || !self.modified_files.is_empty()
            || self.commands > 0
            || self.mcp_requests > 0
            || self.other_tools > 0
    }

    fn summary_text(&self, expanded: bool) -> Option<String> {
        if !self.has_assistant {
            return None;
        }
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        let files = self.modified_files.len();
        let mut parts = Vec::new();
        if files > 0 {
            parts.push(format!("✎ {files} file{} modified", plural(files)));
        }
        if self.commands > 0 {
            parts.push(format!(
                "⌘ {} command{}",
                self.commands,
                plural(self.commands)
            ));
        }
        if self.mcp_requests > 0 {
            parts.push(format!(
                "◎ {} MCP request{}",
                self.mcp_requests,
                plural(self.mcp_requests)
            ));
        }
        if self.other_tools > 0 {
            parts.push(format!(
                "⚙ {} other tool{}",
                self.other_tools,
                plural(self.other_tools)
            ));
        }
        if self.thinking_blocks > 0 {
            parts.push(format!(
                "◌ {} thinking block{}",
                self.thinking_blocks,
                plural(self.thinking_blocks)
            ));
        }
        if parts.is_empty() {
            // Keep a visible process summary for in-flight file tool calls; once a
            // phase has any real activity, zero-valued categories stay omitted so
            // later thinking/text phases never show a spurious modified-files zero.
            parts.push(format!("✎ {files} file{} modified", plural(files)));
        }
        parts.push(format!("∑ {} tokens", format_tokens(self.tokens)));
        let icon = if expanded { "▾" } else { "▸" };
        Some(format!("{}{}", indented_marker(icon), parts.join(" · ")))
    }
}

enum PhaseItem {
    Thinking {
        text: String,
        streaming: bool,
        cancelled: bool,
        key: usize,
    },
    ToolCall {
        id: String,
        name: String,
        args: Value,
    },
    ToolEntry(usize),
}

#[derive(Default)]
struct Phase {
    stats: ProcessStats,
    /// Chronological process items for expanded view.
    items: Vec<PhaseItem>,
    tool_calls: Vec<(String, String, Value)>,
    tool_entry_indices: Vec<usize>,
    texts: Vec<String>,
    text_origins: Vec<RenderedSource>,
    error_message: Option<String>,
    streaming: bool,
    waiting_for_token: bool,
    last_assistant_blocks: Vec<ContentBlock>,
    stop_reason: Option<StopReason>,
}

impl Phase {
    #[cfg(test)]
    fn add_assistant(&mut self, entry: &Entry) {
        let mut key = 0usize;
        self.add_assistant_with_keys(entry, 0, &mut key);
    }

    fn add_assistant_with_keys(
        &mut self,
        entry: &Entry,
        entry_index: usize,
        next_thinking_key: &mut usize,
    ) {
        if let Entry::Assistant {
            blocks,
            stop_reason,
            error_message,
            streaming,
            tokens,
        } = entry
        {
            self.stats.add_assistant(blocks, *tokens);
            self.stop_reason = Some(*stop_reason);
            self.streaming = *streaming;
            self.last_assistant_blocks = blocks.clone();
            let has_visible_block = blocks.iter().any(|block| match block {
                ContentBlock::Text { text, .. } => !text.is_empty(),
                ContentBlock::Thinking { thinking, .. } => !thinking.trim().is_empty(),
                ContentBlock::ToolCall { .. } | ContentBlock::Image { .. } => true,
            });
            self.waiting_for_token = *streaming && !has_visible_block;
            if let Some(err) = error_message
                && !err.is_empty()
            {
                self.error_message = Some(err.clone());
            }
            let last_visible_block = blocks.iter().rposition(|block| match block {
                ContentBlock::Text { text, .. } => !text.is_empty(),
                ContentBlock::Thinking { thinking, .. } => !thinking.trim().is_empty(),
                ContentBlock::ToolCall { .. } | ContentBlock::Image { .. } => true,
            });
            for (block_index, block) in blocks.iter().enumerate() {
                match block {
                    ContentBlock::Thinking { thinking, .. } => {
                        let key = *next_thinking_key;
                        *next_thinking_key += 1;
                        if !thinking.trim().is_empty() {
                            self.items.push(PhaseItem::Thinking {
                                text: thinking.clone(),
                                streaming: *streaming && last_visible_block == Some(block_index),
                                cancelled: *stop_reason == StopReason::Aborted,
                                key,
                            });
                        }
                    }
                    ContentBlock::ToolCall {
                        id,
                        name,
                        arguments,
                        ..
                    } => {
                        self.tool_calls
                            .push((id.clone(), name.clone(), arguments.clone()));
                        self.items.push(PhaseItem::ToolCall {
                            id: id.clone(),
                            name: name.clone(),
                            args: arguments.clone(),
                        });
                    }
                    ContentBlock::Text { text, .. } => {
                        if !text.is_empty() {
                            self.texts.push(text.clone());
                            self.text_origins.push(RenderedSource {
                                entry: entry_index,
                                block: block_index.min(u16::MAX as usize) as u16,
                            });
                        }
                    }
                    ContentBlock::Image { .. } => {}
                }
            }
        }
    }

    fn apply_modified_files(&mut self, entries: &[Entry]) {
        self.stats.modified_files.clear();
        for idx in &self.tool_entry_indices {
            let Some(entry) = entries.get(*idx) else {
                continue;
            };
            match entry {
                Entry::Tool {
                    name, args, status, ..
                } if (name == "write" || name == "edit") && status == "done" => {
                    if let Some(path) = tool_call_path(args) {
                        self.stats.modified_files.insert(path);
                    }
                }
                Entry::ToolResult {
                    tool_call_id,
                    name,
                    is_error: false,
                    ..
                } => {
                    let paired = if !tool_call_id.is_empty() {
                        self.tool_calls.iter().find(|(id, ..)| id == tool_call_id)
                    } else {
                        None
                    };
                    let tool_name = paired
                        .map(|(_, call_name, _)| call_name.as_str())
                        .unwrap_or(name.as_str());
                    if (tool_name == "write" || tool_name == "edit")
                        && let Some((_, _, args)) = paired
                        && let Some(path) = tool_call_path(args)
                    {
                        self.stats.modified_files.insert(path);
                    }
                }
                _ => {}
            }
        }
    }

    fn has_process(&self) -> bool {
        self.stats.has_process()
            || !self.tool_calls.is_empty()
            || !self.tool_entry_indices.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivityKind {
    Idle,
    WaitingForModel,
    Thinking,
    GeneratingResponse,
    CallingCommand,
    CallingMcpRequest,
    CallingFileEdit,
    CallingTool,
}

impl ActivityKind {
    fn icon(self) -> &'static str {
        match self {
            ActivityKind::Idle => "💤",
            ActivityKind::WaitingForModel => "⏳",
            ActivityKind::Thinking => "🤔",
            ActivityKind::GeneratingResponse => "💬",
            ActivityKind::CallingCommand => "💻",
            ActivityKind::CallingMcpRequest => "🔌",
            ActivityKind::CallingFileEdit => "📝",
            ActivityKind::CallingTool => "⚙",
        }
    }

    fn label(self) -> &'static str {
        match self {
            ActivityKind::Idle => "Idle",
            ActivityKind::WaitingForModel => "Waiting for model",
            ActivityKind::Thinking => "Thinking",
            ActivityKind::GeneratingResponse => "Generating response",
            ActivityKind::CallingCommand => "Calling command",
            ActivityKind::CallingMcpRequest => "Calling MCP request",
            ActivityKind::CallingFileEdit => "Calling file edit",
            ActivityKind::CallingTool => "Calling tool",
        }
    }

    fn is_active(self) -> bool {
        !matches!(self, ActivityKind::Idle)
    }
}

struct BuiltTranscript {
    lines: Vec<RenderedLine>,
    /// Map rendered line index -> fold block id for clickable summary lines.
    fold_lines: HashMap<usize, usize>,
    /// Map rendered line index -> tool entry index for command/MCP output folds.
    tool_fold_lines: HashMap<usize, usize>,
    /// Map rendered line index -> thinking block key for per-thinking folds.
    thinking_fold_lines: HashMap<usize, usize>,
    /// Map rendered line index -> user entry index for long prompt folds.
    prompt_fold_lines: HashMap<usize, usize>,
    /// Fold block ranges used to keep expanded summaries pinned when scrolled off.
    fold_blocks: Vec<FoldBlockInfo>,
    /// Per-child fold ranges (thinking / command / MCP) for sticky child headers.
    child_folds: Vec<ChildFoldInfo>,
    /// Current activity status for the fixed footer (real icon + label, never scrolled away).
    activity_status: Option<ActivityKind>,
}

#[derive(Debug, Clone)]
struct FoldBlockInfo {
    block_id: usize,
    summary_start: usize,
    summary_len: usize,
    /// Exclusive end of the fold summary + expanded details (not later phase text).
    content_end: usize,
    expanded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StickyKind {
    Fold(usize),
    Tool(usize),
    Thinking(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ChildFoldInfo {
    kind: StickyKind,
    summary_start: usize,
    summary_len: usize,
    /// Exclusive end of this child fold's summary + expanded body.
    content_end: usize,
    expanded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StickyHeader {
    kind: StickyKind,
    summary_start: usize,
    summary_len: usize,
}

/// Compute the visible transcript slice. Expanded outer phase summaries and expanded
/// child (thinking/command/MCP) headers that scrolled above the viewport are pinned at
/// the top while their own summary/body content still intersects the viewport. Each
/// pinned header reserves one blank padding row plus its summary rows.
fn layout_viewport(
    total_lines: usize,
    fold_blocks: &[FoldBlockInfo],
    child_folds: &[ChildFoldInfo],
    transcript_h: usize,
    scroll_from_bottom: usize,
) -> (usize, usize, Vec<StickyHeader>) {
    let len = total_lines;
    let max_scroll = len.saturating_sub(transcript_h);
    let scroll = scroll_from_bottom.min(max_scroll);
    let view_end = len.saturating_sub(scroll);
    let initial_start = view_end.saturating_sub(transcript_h);
    let mut headers = Vec::new();
    let mut reserved = 0usize;
    if transcript_h >= 3
        && let Some(block) = fold_blocks.iter().rev().find(|block| {
            block.expanded
                && block.summary_len > 0
                && block.summary_start + block.summary_len <= initial_start
                && initial_start < block.content_end
        })
    {
        let summary_len = block.summary_len.min(transcript_h.saturating_sub(2).max(1));
        if summary_len > 0 {
            headers.push(StickyHeader {
                kind: StickyKind::Fold(block.block_id),
                summary_start: block.summary_start,
                summary_len,
            });
            reserved += 1 + summary_len;
        }
    }
    let probe_after_outer = view_end.saturating_sub(transcript_h.saturating_sub(reserved).max(1));
    let remaining = transcript_h.saturating_sub(reserved);
    if remaining >= 3
        && let Some(child) = child_folds.iter().rev().find(|child| {
            child.expanded
                && child.summary_len > 0
                && child.summary_start + child.summary_len <= probe_after_outer
                && probe_after_outer < child.content_end
        })
    {
        let summary_len = child.summary_len.min(remaining.saturating_sub(2).max(1));
        if summary_len > 0 {
            headers.push(StickyHeader {
                kind: child.kind,
                summary_start: child.summary_start,
                summary_len,
            });
            reserved += 1 + summary_len;
        }
    }
    let content_h = transcript_h.saturating_sub(reserved).max(1);
    let view_start = view_end.saturating_sub(content_h);
    (view_start, view_end, headers)
}

fn ensure_blank(out: &mut Vec<RenderedLine>) {
    if !out.is_empty() && !out.last().is_some_and(RenderedLine::is_blank) {
        out.push(RenderedLine::plain("", ""));
    }
}

fn compaction_failure_text(status: &CompactionStatus) -> Option<(String, bool)> {
    match status.status.as_str() {
        "cancelled" => Some(("Compaction cancelled".into(), true)),
        "error" => {
            let message = status
                .error_message
                .as_deref()
                .map(str::trim)
                .filter(|message| !message.is_empty())
                .unwrap_or("Compaction failed");
            let message = if message.starts_with("Compaction failed") {
                message.to_string()
            } else {
                format!("Compaction failed: {message}")
            };
            Some((message, false))
        }
        _ => None,
    }
}

fn compaction_status_line(status: &CompactionStatus) -> Option<RenderedLine> {
    match status.status.as_str() {
        "running" => Some(
            RenderedLine::plain("Compacting ...", COMPACTION_STATUS_STYLE).with_dynamic_spinner(),
        ),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ActivityScannerState {
    active_position: usize,
    is_holding: bool,
    hold_progress: usize,
    hold_total: usize,
    movement_progress: usize,
    movement_total: usize,
    is_moving_forward: bool,
}

fn activity_scanner_state(frame: usize) -> ActivityScannerState {
    let total_chars = ACTIVITY_SCANNER_WIDTH;
    let forward_frames = total_chars;
    let hold_end = ACTIVITY_HOLD_END;
    let backward_frames = total_chars - 1;
    let hold_start = ACTIVITY_HOLD_START;
    let total_frames = forward_frames + hold_end + backward_frames + hold_start;
    let frame_index = frame % total_frames;
    if frame_index < forward_frames {
        ActivityScannerState {
            active_position: frame_index,
            is_holding: false,
            hold_progress: 0,
            hold_total: 0,
            movement_progress: frame_index,
            movement_total: forward_frames,
            is_moving_forward: true,
        }
    } else if frame_index < forward_frames + hold_end {
        ActivityScannerState {
            active_position: total_chars - 1,
            is_holding: true,
            hold_progress: frame_index - forward_frames,
            hold_total: hold_end,
            movement_progress: 0,
            movement_total: 0,
            is_moving_forward: true,
        }
    } else if frame_index < forward_frames + hold_end + backward_frames {
        let backward_index = frame_index - forward_frames - hold_end;
        ActivityScannerState {
            active_position: total_chars - 2 - backward_index,
            is_holding: false,
            hold_progress: 0,
            hold_total: 0,
            movement_progress: backward_index,
            movement_total: backward_frames,
            is_moving_forward: false,
        }
    } else {
        ActivityScannerState {
            active_position: 0,
            is_holding: true,
            hold_progress: frame_index - forward_frames - hold_end - backward_frames,
            hold_total: hold_start,
            movement_progress: 0,
            movement_total: 0,
            is_moving_forward: false,
        }
    }
}

fn activity_scanner_color_index(state: ActivityScannerState, char_index: usize) -> Option<usize> {
    let directional_distance = if state.is_moving_forward {
        state.active_position as isize - char_index as isize
    } else {
        char_index as isize - state.active_position as isize
    };
    let index = if state.is_holding {
        directional_distance + state.hold_progress as isize
    } else if directional_distance == 0 {
        0
    } else if directional_distance > 0 && directional_distance < ACTIVITY_TRAIL_STEPS as isize {
        directional_distance
    } else {
        -1
    };
    if index >= 0 && index < ACTIVITY_TRAIL_STEPS as isize {
        Some(index as usize)
    } else {
        None
    }
}

fn activity_scanner_inactive_style(state: ActivityScannerState) -> &'static str {
    const MIN_ALPHA: f32 = 0.3;
    let fade = if state.is_holding && state.hold_total > 0 {
        let progress = (state.hold_progress as f32 / state.hold_total as f32).min(1.0);
        (1.0 - progress * (1.0 - MIN_ALPHA)).max(MIN_ALPHA)
    } else if !state.is_holding && state.movement_total > 0 {
        let progress =
            (state.movement_progress as f32 / (state.movement_total.max(1) - 1) as f32).min(1.0);
        MIN_ALPHA + progress * (1.0 - MIN_ALPHA)
    } else {
        1.0
    };
    let bucket = ((fade - MIN_ALPHA) / (1.0 - MIN_ALPHA) * 5.0)
        .round()
        .clamp(0.0, 5.0) as usize;
    ACTIVITY_INACTIVE_STYLES[bucket]
}

fn activity_scanner_cell(frame: usize, char_index: usize) -> (char, &'static str) {
    let state = activity_scanner_state(frame);
    if let Some(index) = activity_scanner_color_index(state, char_index) {
        ('■', ACTIVITY_TRAIL_STYLES[index])
    } else {
        ('⬝', activity_scanner_inactive_style(state))
    }
}

fn tool_activity_kind(name: &str) -> ActivityKind {
    let is_mcp = name.starts_with("mcp__")
        || matches!(
            name,
            "list_mcp_resources" | "list_mcp_resource_templates" | "read_mcp_resource"
        );
    if name == "bash" || name == "powershell" {
        ActivityKind::CallingCommand
    } else if is_mcp {
        ActivityKind::CallingMcpRequest
    } else if name == "write" || name == "edit" {
        ActivityKind::CallingFileEdit
    } else {
        ActivityKind::CallingTool
    }
}

fn phase_activity_status(phase: &Phase, entries: &[Entry]) -> Option<ActivityKind> {
    let running_name =
        phase
            .tool_entry_indices
            .iter()
            .rev()
            .find_map(|idx| match entries.get(*idx) {
                Some(Entry::Tool { name, status, .. }) if status == "running" => {
                    Some(name.as_str())
                }
                _ => None,
            });
    let tool_running = phase.tool_entry_indices.iter().any(
        |idx| matches!(entries.get(*idx), Some(Entry::Tool { status, .. }) if status == "running"),
    );
    if !(phase.streaming || tool_running) {
        return None;
    }
    if let Some(name) = running_name {
        return Some(tool_activity_kind(name));
    }
    if tool_running {
        return Some(ActivityKind::CallingTool);
    }
    if !phase.streaming {
        return None;
    }
    if phase.waiting_for_token {
        return Some(ActivityKind::WaitingForModel);
    }
    // Decide the activity from the *current* assistant message (latest block
    // first). Earlier completed tool calls in a multi-turn phase must not mask
    // a new assistant's thinking/content stream as "Calling command".
    for block in phase.last_assistant_blocks.iter().rev() {
        match block {
            ContentBlock::Text { text, .. } if !text.trim().is_empty() => {
                return Some(ActivityKind::GeneratingResponse);
            }
            ContentBlock::Thinking { thinking, .. } if !thinking.trim().is_empty() => {
                return Some(ActivityKind::Thinking);
            }
            ContentBlock::ToolCall { name, .. } => {
                return Some(tool_activity_kind(name));
            }
            _ => {}
        }
    }
    if phase.stats.thinking_blocks > 0 && phase.texts.is_empty() {
        return Some(ActivityKind::Thinking);
    }
    Some(ActivityKind::GeneratingResponse)
}

fn render_phase_texts(phase: &Phase, width: usize, out: &mut Vec<RenderedLine>) {
    let mut first_text = true;
    for (text_index, text) in phase.texts.iter().enumerate() {
        let prefix = if first_text { "● " } else { "  " };
        first_text = false;
        let origin = phase.text_origins.get(text_index).copied();
        let mut lines = render_markdown_lines_with_source(
            text,
            width.saturating_sub(display_width(prefix)),
            GREEN,
            origin,
        );
        if lines.is_empty() {
            lines.push(RenderedLine::plain("", ""));
        }
        for (i, mut line) in lines.into_iter().enumerate() {
            let p = if i == 0 { prefix } else { "  " };
            let prefix_width = display_width(p);
            if line.copy_prefix_width > 0 {
                line.copy_prefix_width += prefix_width;
            }
            line.prepend(p, GREEN);
            out.push(line);
        }
        if !first_text {
            ensure_blank(out);
        }
    }
    if let Some(err) = &phase.error_message {
        if !err.is_empty() {
            ensure_blank(out);
            let err_color = if phase.stop_reason == Some(StopReason::Aborted) {
                LIGHT_ORANGE
            } else {
                RED
            };
            for line in wrap_text(err, width.saturating_sub(CONTENT_COLUMN)) {
                out.push(RenderedLine::plain(
                    format!("{}{line}", content_marker("✗")),
                    err_color,
                ));
            }
        }
    } else if phase.stop_reason == Some(StopReason::Length) {
        ensure_blank(out);
        out.push(RenderedLine::plain(
            "    (response truncated at output token limit)",
            YELLOW,
        ));
    }
}

fn tool_status_icon_color(status: &str, name: &str) -> (&'static str, &'static str) {
    match status {
        "done" => ("✓", GREEN),
        "error" => ("✗", LIGHT_RED),
        "cancelled" => ("⊘", LIGHT_ORANGE),
        _ => (tool_category_icon(name), YELLOW),
    }
}

#[cfg(test)]
fn has_unfinished_tool_call(blocks: &[ContentBlock], completed: &BTreeSet<String>) -> bool {
    blocks.iter().any(|block| match block {
        ContentBlock::ToolCall { id, .. } => !completed.contains(id),
        _ => false,
    })
}

#[allow(clippy::too_many_arguments)]
fn push_child_fold_summary(
    out: &mut Vec<RenderedLine>,
    fold_lines: &mut HashMap<usize, usize>,
    key: usize,
    expanded: bool,
    icon: &str,
    icon_style: &str,
    body: &str,
    body_style: &str,
    width: usize,
) -> usize {
    let arrow = if expanded { "▾" } else { "▸" };
    let prefix = format!("{NESTED_MARKER_INDENT}{arrow} {icon} ");
    let body = truncate_chars(body, width.saturating_sub(display_width(&prefix)));
    let idx = out.len();
    let mut segments = Vec::new();
    push_rendered_span(
        &mut segments,
        &format!("{NESTED_MARKER_INDENT}{arrow} "),
        SUMMARY_STYLE,
    );
    push_rendered_span(&mut segments, icon, icon_style);
    if !body.is_empty() {
        push_rendered_span(&mut segments, &format!(" {body}"), body_style);
    }
    out.push(RenderedLine {
        segments,
        links: Vec::new(),
        copy_prefix_width: 0,
        copy_join_previous: false,
        copy_skip: false,
        source: None,
        activity_indicator: false,
        dynamic_spinner: false,
    });
    fold_lines.insert(idx, key);
    idx
}

fn render_tool_output_lines(
    out: &mut Vec<RenderedLine>,
    output: &str,
    width: usize,
    color: &str,
    max_lines: usize,
) {
    if output.trim().is_empty() {
        return;
    }
    let lines: Vec<&str> = output.lines().collect();
    for line in lines.iter().take(max_lines) {
        for part in wrap_text(
            line,
            width.saturating_sub(display_width(NESTED_OUTPUT_PREFIX)),
        ) {
            out.push(
                RenderedLine::plain(format!("{NESTED_OUTPUT_PREFIX}{part}"), color)
                    .with_copy_prefix(display_width(NESTED_OUTPUT_PREFIX)),
            );
        }
    }
    if lines.len() > max_lines {
        let more = format!("… {} more lines", lines.len() - max_lines);
        push_wrapped_prefixed(
            out,
            &more,
            NESTED_OUTPUT_MORE_PREFIX,
            NESTED_OUTPUT_CONTINUATION,
            width,
            DIM,
        );
    }
}

fn render_thinking_lines(out: &mut Vec<RenderedLine>, output: &str, width: usize, color: &str) {
    if output.trim().is_empty() {
        return;
    }
    let mut first_line = true;
    for line in output.lines() {
        for (part_idx, part) in wrap_text(
            line,
            width.saturating_sub(display_width(NESTED_THINKING_PREFIX)),
        )
        .into_iter()
        .enumerate()
        {
            let prefix = if first_line {
                NESTED_THINKING_PREFIX
            } else {
                NESTED_THINKING_CONTINUATION
            };
            first_line = false;
            let mut rendered = RenderedLine::plain(format!("{prefix}{part}"), color)
                .with_copy_prefix(display_width(NESTED_THINKING_PREFIX));
            if part_idx > 0 {
                rendered = rendered.with_copy_join_previous();
            }
            out.push(rendered);
        }
    }
}

fn render_synthetic_tool_call(name: &str, args: &Value, width: usize, out: &mut Vec<RenderedLine>) {
    let call_text = format!("{name}({}) [called]", args.to_string().replace('\n', " "));
    push_wrapped_prefixed(
        out,
        &call_text,
        &format!("{NESTED_CONTENT_INDENT}⚙ "),
        NESTED_CALL_CONTINUATION,
        width,
        YELLOW,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_phase_details(
    phase: &Phase,
    entries: &[Entry],
    width: usize,
    tool_overrides: &HashMap<usize, bool>,
    thinking_overrides: &HashMap<usize, bool>,
    tool_fold_lines: &mut HashMap<usize, usize>,
    thinking_fold_lines: &mut HashMap<usize, usize>,
    child_folds: &mut Vec<ChildFoldInfo>,
    out: &mut Vec<RenderedLine>,
) {
    let live_tool_ids: BTreeSet<String> = phase
        .tool_entry_indices
        .iter()
        .filter_map(|idx| match entries.get(*idx) {
            Some(Entry::Tool { id, .. }) => Some(id.clone()),
            _ => None,
        })
        .collect();
    let paired_result_ids: BTreeSet<String> = phase
        .tool_entry_indices
        .iter()
        .filter_map(|idx| match entries.get(*idx) {
            Some(Entry::ToolResult { tool_call_id, .. }) if !tool_call_id.is_empty() => {
                Some(tool_call_id.clone())
            }
            _ => None,
        })
        .collect();
    for item in &phase.items {
        match item {
            PhaseItem::Thinking {
                text,
                streaming,
                cancelled,
                key,
            } => {
                ensure_blank(out);
                let expanded = thinking_overrides.get(key).copied().unwrap_or(false);
                let (label, summary_style, body_style) = if *cancelled {
                    ("Thinking [cancelled]", LIGHT_ORANGE, LIGHT_ORANGE)
                } else {
                    (
                        if *streaming {
                            "Thinking …"
                        } else {
                            "Thinking"
                        },
                        SUMMARY_STYLE,
                        MAGENTA,
                    )
                };
                let summary_start = push_child_fold_summary(
                    out,
                    thinking_fold_lines,
                    *key,
                    expanded,
                    "◌",
                    if *cancelled {
                        LIGHT_ORANGE
                    } else {
                        SUMMARY_STYLE
                    },
                    label,
                    summary_style,
                    width,
                );
                if expanded {
                    render_thinking_lines(out, text, width, body_style);
                }
                child_folds.push(ChildFoldInfo {
                    kind: StickyKind::Thinking(*key),
                    summary_start,
                    summary_len: 1,
                    content_end: out.len(),
                    expanded,
                });
                ensure_blank(out);
            }
            PhaseItem::ToolCall { id, name, args } => {
                if live_tool_ids.contains(id) || paired_result_ids.contains(id) {
                    continue;
                }
                ensure_blank(out);
                if is_command_or_mcp_name(name) {
                    let key = tool_fold_key(id, name);
                    let expanded = tool_overrides.get(&key).copied().unwrap_or(false);
                    let icon = tool_category_icon(name);
                    let args_preview = compact_args(args, 72);
                    let summary = if expanded {
                        format!("{name} [generating]")
                    } else {
                        format!("{name}({args_preview}) [generating]")
                    };
                    let summary_start = push_child_fold_summary(
                        out,
                        tool_fold_lines,
                        key,
                        expanded,
                        icon,
                        YELLOW,
                        &summary,
                        SUMMARY_STYLE,
                        width,
                    );
                    if expanded {
                        let call_text = format!("{name}({})", args.to_string().replace('\n', " "));
                        let call_start = out.len();
                        push_wrapped_prefixed(
                            out,
                            &call_text,
                            &format!("{NESTED_CONTENT_INDENT}{icon} "),
                            NESTED_CALL_CONTINUATION,
                            width,
                            YELLOW,
                        );
                        for line_idx in call_start..out.len() {
                            tool_fold_lines.insert(line_idx, key);
                        }
                    }
                    child_folds.push(ChildFoldInfo {
                        kind: StickyKind::Tool(key),
                        summary_start,
                        summary_len: 1,
                        content_end: out.len(),
                        expanded,
                    });
                } else if is_file_tool(name) {
                    let key = tool_fold_key(id, name);
                    let expanded = tool_overrides.get(&key).copied().unwrap_or(false);
                    let (icon, color) = tool_status_icon_color("running", name);
                    let summary = file_edit_summary(name, args, file_edit_active_status(name));
                    let summary_start = push_child_fold_summary(
                        out,
                        tool_fold_lines,
                        key,
                        expanded,
                        icon,
                        color,
                        &summary,
                        SUMMARY_STYLE,
                        width,
                    );
                    if expanded {
                        render_synthetic_tool_call(name, args, width, out);
                    }
                    child_folds.push(ChildFoldInfo {
                        kind: StickyKind::Tool(key),
                        summary_start,
                        summary_len: 1,
                        content_end: out.len(),
                        expanded,
                    });
                } else {
                    render_synthetic_tool_call(name, args, width, out);
                }
                ensure_blank(out);
            }
            PhaseItem::ToolEntry(idx) => {
                let Some(entry) = entries.get(*idx) else {
                    continue;
                };
                ensure_blank(out);
                match entry {
                    Entry::Tool {
                        id,
                        name,
                        args,
                        status,
                        output,
                        duration_ms,
                        ..
                    } if is_command_or_mcp_name(name) => {
                        let key = tool_fold_key(id, name);
                        let expanded = tool_overrides.get(&key).copied().unwrap_or(false);
                        let display_status = normalized_tool_status(status, output);
                        let (icon, color) = tool_status_icon_color(display_status, name);
                        let dur = duration_ms
                            .map(|d| format!(" ({})", format_duration_ms(d)))
                            .unwrap_or_default();
                        let out_lines = output.lines().count();
                        let out_note = if output.trim().is_empty() {
                            String::new()
                        } else {
                            format!(
                                " · {out_lines} line{} output",
                                if out_lines == 1 { "" } else { "s" }
                            )
                        };
                        let summary = if expanded {
                            format!("{name} [{display_status}{dur}]")
                        } else {
                            format!(
                                "{name}({}) [{display_status}{dur}]{out_note}",
                                compact_args(args, 72)
                            )
                        };
                        let summary_start = push_child_fold_summary(
                            out,
                            tool_fold_lines,
                            key,
                            expanded,
                            icon,
                            color,
                            &summary,
                            SUMMARY_STYLE,
                            width,
                        );
                        if expanded {
                            let call_text =
                                format!("{name}({})", args.to_string().replace('\n', " "));
                            let call_icon = tool_category_icon(name);
                            let call_start = out.len();
                            push_wrapped_prefixed(
                                out,
                                &call_text,
                                &format!("{NESTED_CONTENT_INDENT}{call_icon} "),
                                NESTED_CALL_CONTINUATION,
                                width,
                                color,
                            );
                            for line_idx in call_start..out.len() {
                                tool_fold_lines.insert(line_idx, key);
                            }
                            let (title_color, output_color) = match display_status {
                                "done" => (GRAY, GRAY),
                                "error" => (LIGHT_RED, LIGHT_RED),
                                "cancelled" => (LIGHT_ORANGE, LIGHT_ORANGE),
                                _ => (GRAY, GRAY),
                            };
                            let title_start = out.len();
                            push_wrapped_prefixed(
                                out,
                                &format!("{name} result:"),
                                &format!("{NESTED_CONTENT_INDENT}↳ "),
                                NESTED_CALL_CONTINUATION,
                                width,
                                title_color,
                            );
                            for line_idx in title_start..out.len() {
                                tool_fold_lines.insert(line_idx, key);
                            }
                            render_tool_output_lines(out, output, width, output_color, 200);
                        }
                        child_folds.push(ChildFoldInfo {
                            kind: StickyKind::Tool(key),
                            summary_start,
                            summary_len: 1,
                            content_end: out.len(),
                            expanded,
                        });
                    }
                    Entry::Tool {
                        id,
                        name,
                        args,
                        status,
                        output,
                        duration_ms,
                        ..
                    } if is_file_tool(name) => {
                        let key = tool_fold_key(id, name);
                        let expanded = tool_overrides.get(&key).copied().unwrap_or(false);
                        let display_status = normalized_tool_status(status, output);
                        let (icon, color) = tool_status_icon_color(display_status, name);
                        let status_text = file_edit_status_text(name, display_status, *duration_ms);
                        let summary = file_edit_summary(name, args, &status_text);
                        let summary_start = push_child_fold_summary(
                            out,
                            tool_fold_lines,
                            key,
                            expanded,
                            icon,
                            color,
                            &summary,
                            SUMMARY_STYLE,
                            width,
                        );
                        if expanded {
                            render_entry(entry, width, true, out);
                        }
                        child_folds.push(ChildFoldInfo {
                            kind: StickyKind::Tool(key),
                            summary_start,
                            summary_len: 1,
                            content_end: out.len(),
                            expanded,
                        });
                    }
                    Entry::ToolResult {
                        tool_call_id,
                        name,
                        content,
                        is_error,
                        ..
                    } => {
                        let paired = if !tool_call_id.is_empty() {
                            phase.tool_calls.iter().find(|(id, ..)| id == tool_call_id)
                        } else {
                            None
                        };
                        let display_name = paired
                            .map(|(_, call_name, _)| call_name.as_str())
                            .unwrap_or(name.as_str());
                        if is_file_tool(display_name) {
                            let key = tool_fold_key(tool_call_id, display_name);
                            let expanded = tool_overrides.get(&key).copied().unwrap_or(false);
                            let display_status = tool_result_status(*is_error, content);
                            let (icon, color) =
                                tool_status_icon_color(display_status, display_name);
                            let status_text =
                                file_edit_status_text(display_name, display_status, None);
                            let summary = match paired {
                                Some((_, _, args)) => {
                                    file_edit_summary(display_name, args, &status_text)
                                }
                                None => file_edit_summary(display_name, &Value::Null, &status_text),
                            };
                            let summary_start = push_child_fold_summary(
                                out,
                                tool_fold_lines,
                                key,
                                expanded,
                                icon,
                                color,
                                &summary,
                                SUMMARY_STYLE,
                                width,
                            );
                            if expanded {
                                if let Some((_, call_name, call_args)) = paired {
                                    render_synthetic_tool_call(call_name, call_args, width, out);
                                }
                                render_entry(entry, width, true, out);
                            }
                            child_folds.push(ChildFoldInfo {
                                kind: StickyKind::Tool(key),
                                summary_start,
                                summary_len: 1,
                                content_end: out.len(),
                                expanded,
                            });
                        } else if is_command_or_mcp_name(display_name) {
                            let key = tool_fold_key(tool_call_id, display_name);
                            let expanded = tool_overrides.get(&key).copied().unwrap_or(false);
                            let display_status = tool_result_status(*is_error, content);
                            let (icon, color) =
                                tool_status_icon_color(display_status, display_name);
                            let args_part = paired
                                .map(|(_, _, args)| format!("({})", compact_args(args, 72)))
                                .unwrap_or_default();
                            let out_lines = content.lines().count();
                            let status_note = match display_status {
                                "error" => " [error]",
                                "cancelled" => " [cancelled]",
                                _ => "",
                            };
                            let out_note = if content.trim().is_empty() {
                                String::new()
                            } else {
                                format!(
                                    " · {out_lines} line{} output",
                                    if out_lines == 1 { "" } else { "s" }
                                )
                            };
                            let summary = if expanded {
                                format!("{display_name} [{display_status}]")
                            } else {
                                format!("{display_name}{args_part} result{status_note}{out_note}")
                            };
                            let summary_start = push_child_fold_summary(
                                out,
                                tool_fold_lines,
                                key,
                                expanded,
                                icon,
                                color,
                                &summary,
                                SUMMARY_STYLE,
                                width,
                            );
                            if expanded {
                                if let Some((_, call_name, call_args)) = paired {
                                    let call_text = format!(
                                        "{call_name}({}) [called]",
                                        call_args.to_string().replace('\n', " ")
                                    );
                                    let call_icon = tool_category_icon(call_name);
                                    let call_color = match display_status {
                                        "done" => GREEN,
                                        "error" => LIGHT_RED,
                                        "cancelled" => LIGHT_ORANGE,
                                        _ => YELLOW,
                                    };
                                    let call_start = out.len();
                                    push_wrapped_prefixed(
                                        out,
                                        &call_text,
                                        &format!("{NESTED_CONTENT_INDENT}{call_icon} "),
                                        NESTED_CALL_CONTINUATION,
                                        width,
                                        call_color,
                                    );
                                    for line_idx in call_start..out.len() {
                                        tool_fold_lines.insert(line_idx, key);
                                    }
                                }
                                let (title_color, output_color) = match display_status {
                                    "done" => (GRAY, GRAY),
                                    "error" => (LIGHT_RED, LIGHT_RED),
                                    "cancelled" => (LIGHT_ORANGE, LIGHT_ORANGE),
                                    _ => (GRAY, GRAY),
                                };
                                let title_start = out.len();
                                push_wrapped_prefixed(
                                    out,
                                    &format!("{name} result:"),
                                    &format!("{NESTED_CONTENT_INDENT}↳ "),
                                    NESTED_CALL_CONTINUATION,
                                    width,
                                    title_color,
                                );
                                for line_idx in title_start..out.len() {
                                    tool_fold_lines.insert(line_idx, key);
                                }
                                render_tool_output_lines(out, content, width, output_color, 200);
                            }
                            child_folds.push(ChildFoldInfo {
                                kind: StickyKind::Tool(key),
                                summary_start,
                                summary_len: 1,
                                content_end: out.len(),
                                expanded,
                            });
                        } else {
                            if let Some((_, call_name, call_args)) = paired {
                                render_synthetic_tool_call(call_name, call_args, width, out);
                            }
                            render_entry(entry, width, true, out);
                        }
                    }
                    _ => render_entry(entry, width, true, out),
                }
                ensure_blank(out);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn flush_phase(
    mut phase: Phase,
    entries: &[Entry],
    width: usize,
    global_expanded: bool,
    overrides: &HashMap<usize, bool>,
    tool_overrides: &HashMap<usize, bool>,
    thinking_overrides: &HashMap<usize, bool>,
    block_counter: &mut usize,
    out: &mut BuiltTranscript,
) {
    phase.apply_modified_files(entries);
    let activity_status = if phase
        .error_message
        .as_deref()
        .is_some_and(|e| !e.is_empty())
    {
        None
    } else {
        phase_activity_status(&phase, entries)
    };
    let has_process = phase.has_process();
    let emit_fold = phase.stats.has_assistant && has_process;
    let tool_running = phase.tool_entry_indices.iter().any(
        |idx| matches!(entries.get(*idx), Some(Entry::Tool { status, .. }) if status == "running"),
    );
    if !emit_fold
        && phase.texts.is_empty()
        && phase.error_message.is_none()
        && !phase.streaming
        && !tool_running
    {
        return;
    }
    let start_len = out.lines.len();
    let mut active_fold_idx = None;
    if emit_fold {
        let block_id = *block_counter;
        *block_counter += 1;
        let expanded = overrides.get(&block_id).copied().unwrap_or(global_expanded);
        let summary_start = out.lines.len();
        let mut summary_len = 0usize;
        if let Some(text) = phase.stats.summary_text(expanded) {
            for part in wrap_text(&text, width.max(8)) {
                let line_idx = out.lines.len();
                out.fold_lines.insert(line_idx, block_id);
                out.lines.push(RenderedLine::plain(part, SUMMARY_STYLE));
                summary_len += 1;
            }
        }
        if summary_len > 0 {
            out.fold_blocks.push(FoldBlockInfo {
                block_id,
                summary_start,
                summary_len,
                content_end: out.lines.len(),
                expanded,
            });
            active_fold_idx = Some(out.fold_blocks.len() - 1);
        }
        if expanded {
            render_phase_details(
                &phase,
                entries,
                width,
                tool_overrides,
                thinking_overrides,
                &mut out.tool_fold_lines,
                &mut out.thinking_fold_lines,
                &mut out.child_folds,
                &mut out.lines,
            );
        }
        if let Some(idx) = active_fold_idx {
            out.fold_blocks[idx].content_end = out.lines.len();
        }
        ensure_blank(&mut out.lines);
    }
    render_phase_texts(&phase, width, &mut out.lines);
    if out.lines.len() > start_len {
        ensure_blank(&mut out.lines);
    }
    out.activity_status = activity_status;
}

const MAX_COLLAPSED_USER_PROMPT_LINES: usize = 6;

/// Render a transcript user prompt box. Long prompts fold to at most
/// `MAX_COLLAPSED_USER_PROMPT_LINES` visible lines (including the fold hint)
/// unless expanded. Returns the rendered box line indices and whether the
/// prompt is long enough to fold.
fn render_user_prompt(
    text: &str,
    image_count: usize,
    width: usize,
    expanded: bool,
    entry_index: Option<usize>,
    out: &mut Vec<RenderedLine>,
) -> (Vec<usize>, bool) {
    let prefix = ">>> ";
    let content_width = width.saturating_sub(display_width(prefix)).max(1);
    let mut all_lines = wrap_text(text, content_width);
    if image_count > 0 {
        all_lines.push(format!("[{image_count} image attachment(s)]"));
    }
    let total = all_lines.len();
    let foldable = total > MAX_COLLAPSED_USER_PROMPT_LINES;
    let collapsed = foldable && !expanded;
    let content_count = if collapsed {
        MAX_COLLAPSED_USER_PROMPT_LINES - 1
    } else {
        total
    };
    let start = out.len();
    if width > 0 {
        out.push(RenderedLine::plain(" ".repeat(width), PROMPT_STYLE));
    }
    for (i, line) in all_lines.iter().take(content_count).enumerate() {
        let p = if i == 0 { prefix } else { "    " };
        out.push(RenderedLine::plain(
            pad_display(&format!("{p}{line}"), width),
            PROMPT_STYLE,
        ));
    }
    if collapsed {
        let removed = total - content_count;
        let mut hint = format!(
            "    ▸ … {removed} more line{}",
            if removed == 1 { "" } else { "s" }
        );
        if image_count > 0 {
            let image_line_index = total - 1;
            if image_line_index >= content_count {
                hint.push_str(&format!(" · [{image_count} image attachment(s)]"));
                if display_width(&hint) > width {
                    hint = format!("    ▸ … {removed} more · [{image_count} image(s)]");
                }
                if display_width(&hint) > width {
                    hint = format!("    ▸ … {removed} more · [{image_count} img]");
                }
            }
        }
        out.push(RenderedLine::plain(pad_display(&hint, width), PROMPT_STYLE));
    }
    if width > 0 {
        out.push(RenderedLine::plain(" ".repeat(width), PROMPT_STYLE));
    }
    let box_end = out.len();
    if let Some(entry) = entry_index {
        for line in &mut out[start..box_end] {
            line.source = Some(LineSource {
                entry,
                block: u16::MAX,
                line_start: 0,
                line_end: usize::MAX,
            });
        }
    }
    out.push(RenderedLine::plain("", ""));
    ((start..box_end).collect(), foldable)
}

#[cfg(test)]
fn build_transcript(
    entries: &[Entry],
    width: usize,
    global_expanded: bool,
    overrides: &HashMap<usize, bool>,
    active_streaming: bool,
) -> BuiltTranscript {
    build_transcript_with_tool_overrides(
        entries,
        width,
        global_expanded,
        overrides,
        &HashMap::new(),
        &HashMap::new(),
        active_streaming,
    )
}

#[cfg(test)]
fn build_transcript_with_tool_overrides(
    entries: &[Entry],
    width: usize,
    global_expanded: bool,
    overrides: &HashMap<usize, bool>,
    tool_overrides: &HashMap<usize, bool>,
    thinking_overrides: &HashMap<usize, bool>,
    active_streaming: bool,
) -> BuiltTranscript {
    build_transcript_with_all_overrides(
        entries,
        width,
        global_expanded,
        overrides,
        tool_overrides,
        thinking_overrides,
        &HashMap::new(),
        active_streaming,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_transcript_with_all_overrides(
    entries: &[Entry],
    width: usize,
    global_expanded: bool,
    overrides: &HashMap<usize, bool>,
    tool_overrides: &HashMap<usize, bool>,
    thinking_overrides: &HashMap<usize, bool>,
    prompt_overrides: &HashMap<usize, bool>,
    active_streaming: bool,
) -> BuiltTranscript {
    let mut out = BuiltTranscript {
        lines: Vec::new(),
        fold_lines: HashMap::new(),
        tool_fold_lines: HashMap::new(),
        thinking_fold_lines: HashMap::new(),
        prompt_fold_lines: HashMap::new(),
        fold_blocks: Vec::new(),
        child_folds: Vec::new(),
        activity_status: None,
    };
    let mut pending = Phase::default();
    let mut block_counter = 0usize;
    let mut next_thinking_key = 0usize;
    let mut i = 0usize;
    while i < entries.len() {
        match &entries[i] {
            Entry::User { text, image_count } => {
                flush_phase(
                    std::mem::take(&mut pending),
                    entries,
                    width,
                    global_expanded,
                    overrides,
                    tool_overrides,
                    thinking_overrides,
                    &mut block_counter,
                    &mut out,
                );
                let expanded = prompt_overrides.get(&i).copied().unwrap_or(false);
                let (line_indices, foldable) = render_user_prompt(
                    text,
                    *image_count,
                    width,
                    expanded,
                    Some(i),
                    &mut out.lines,
                );
                if foldable {
                    for line_idx in line_indices {
                        out.prompt_fold_lines.insert(line_idx, i);
                    }
                }
                i += 1;
            }
            Entry::Info { .. }
            | Entry::CompactionSummary { .. }
            | Entry::CompactionFailure { .. } => {
                flush_phase(
                    std::mem::take(&mut pending),
                    entries,
                    width,
                    global_expanded,
                    overrides,
                    tool_overrides,
                    thinking_overrides,
                    &mut block_counter,
                    &mut out,
                );
                render_entry(&entries[i], width, false, &mut out.lines);
                i += 1;
            }
            Entry::Assistant { .. } => {
                pending.add_assistant_with_keys(&entries[i], i, &mut next_thinking_key);
                let mut j = i + 1;
                while j < entries.len()
                    && matches!(entries[j], Entry::Tool { .. } | Entry::ToolResult { .. })
                {
                    pending.tool_entry_indices.push(j);
                    pending.items.push(PhaseItem::ToolEntry(j));
                    j += 1;
                }
                if !pending.texts.is_empty() || pending.error_message.is_some() {
                    flush_phase(
                        std::mem::take(&mut pending),
                        entries,
                        width,
                        global_expanded,
                        overrides,
                        tool_overrides,
                        thinking_overrides,
                        &mut block_counter,
                        &mut out,
                    );
                }
                i = j;
            }
            Entry::Tool { .. } | Entry::ToolResult { .. } => {
                pending.tool_entry_indices.push(i);
                pending.items.push(PhaseItem::ToolEntry(i));
                i += 1;
            }
        }
    }
    flush_phase(
        pending,
        entries,
        width,
        global_expanded,
        overrides,
        tool_overrides,
        thinking_overrides,
        &mut block_counter,
        &mut out,
    );
    // Initial placeholder while a submitted prompt has not produced an assistant entry yet.
    if active_streaming {
        let last_relevant = entries.iter().rev().find(|entry| {
            !matches!(
                entry,
                Entry::Info { .. }
                    | Entry::CompactionSummary { .. }
                    | Entry::CompactionFailure { .. }
            )
        });
        let last_assistant_streaming = entries.iter().rev().find_map(|entry| match entry {
            Entry::Assistant { streaming, .. } => Some(*streaming),
            _ => None,
        });
        let waiting_before_assistant = matches!(last_relevant, None | Some(Entry::User { .. }));
        let tool_finished = matches!(
            last_relevant,
            Some(Entry::Tool { status, .. }) if status != "running"
        ) || matches!(last_relevant, Some(Entry::ToolResult { .. }));
        if !last_assistant_streaming.unwrap_or(false) && (waiting_before_assistant || tool_finished)
        {
            out.activity_status = Some(ActivityKind::WaitingForModel);
        }
    }
    out
}

fn push_wrapped_prefixed(
    out: &mut Vec<RenderedLine>,
    text: &str,
    first_prefix: &str,
    continuation_prefix: &str,
    width: usize,
    style: &str,
) {
    let prefix_width = display_width(first_prefix).max(display_width(continuation_prefix));
    for (i, part) in wrap_text(text, width.saturating_sub(prefix_width))
        .into_iter()
        .enumerate()
    {
        let prefix = if i == 0 {
            first_prefix
        } else {
            continuation_prefix
        };
        out.push(RenderedLine::plain(format!("{prefix}{part}"), style));
    }
}

fn render_entry(entry: &Entry, width: usize, show_details: bool, out: &mut Vec<RenderedLine>) {
    match entry {
        Entry::User { text, image_count } => {
            // Full-width light-orange band with padding rows makes each user
            // prompt read as a distinct block separating turns. Direct callers
            // get the expanded view; transcript building applies prompt folds.
            render_user_prompt(text, *image_count, width, true, None, out);
        }
        Entry::Assistant {
            blocks,
            stop_reason,
            error_message,
            streaming,
            ..
        } => {
            let start_len = out.len();
            let mut first = true;
            for block in blocks {
                match block {
                    ContentBlock::Text { text, .. } => {
                        let prefix = if first { "● " } else { "  " };
                        first = false;
                        let mut lines = render_markdown_lines(
                            text,
                            width.saturating_sub(display_width(prefix)),
                            GREEN,
                        );
                        if lines.is_empty() {
                            lines.push(RenderedLine::plain("", ""));
                        }
                        for (i, mut line) in lines.into_iter().enumerate() {
                            let p = if i == 0 { prefix } else { "  " };
                            let prefix_width = display_width(p);
                            if line.copy_prefix_width > 0 {
                                line.copy_prefix_width += prefix_width;
                            }
                            line.prepend(p, GREEN);
                            out.push(line);
                        }
                    }
                    ContentBlock::Thinking { thinking, .. } => {
                        if !show_details {
                            continue;
                        }
                        let first_prefix = if first {
                            indented_marker("◌")
                        } else {
                            "    ".to_string()
                        };
                        first = false;
                        for (i, line) in wrap_text(thinking, width.saturating_sub(CONTENT_COLUMN))
                            .into_iter()
                            .enumerate()
                        {
                            let prefix = if i == 0 { &first_prefix } else { "    " };
                            out.push(RenderedLine::plain(format!("{prefix}{line}"), MAGENTA));
                        }
                    }
                    ContentBlock::ToolCall {
                        name, arguments, ..
                    } => {
                        let _ = name;
                        let _ = arguments;
                    }
                    ContentBlock::Image { .. } => {
                        out.push(RenderedLine::plain("    [image]", DIM));
                    }
                }
            }
            if let Some(err) = error_message {
                if !err.is_empty() {
                    let err_color = if *stop_reason == StopReason::Aborted {
                        LIGHT_ORANGE
                    } else {
                        RED
                    };
                    for line in wrap_text(err, width.saturating_sub(CONTENT_COLUMN)) {
                        out.push(RenderedLine::plain(
                            format!("{}{line}", content_marker("✗")),
                            err_color,
                        ));
                    }
                }
            } else if *streaming && (show_details || out.len() > start_len) {
                out.push(RenderedLine::plain("    …", DIM));
            } else if *stop_reason == StopReason::Length {
                out.push(RenderedLine::plain(
                    "    (response truncated at output token limit)",
                    YELLOW,
                ));
            }
            if out.len() > start_len {
                out.push(RenderedLine::plain("", ""));
            }
        }
        Entry::Tool {
            name,
            args,
            status,
            output,
            duration_ms,
            ..
        } => {
            if !show_details {
                return;
            }
            let display_status = normalized_tool_status(status, output);
            let icon = match display_status {
                "done" => "✓",
                "error" => "✗",
                "cancelled" => "⊘",
                _ => "⚙",
            };
            let color = match display_status {
                "done" => GREEN,
                "error" => LIGHT_RED,
                "cancelled" => LIGHT_ORANGE,
                _ => YELLOW,
            };
            let call_text = format!(
                "{name}({}) [{display_status}{duration}]",
                args.to_string().replace('\n', " "),
                duration = duration_ms
                    .map(|d| format!(" ({})", format_duration_ms(d)))
                    .unwrap_or_default(),
            );
            push_wrapped_prefixed(
                out,
                &call_text,
                &format!("{NESTED_CONTENT_INDENT}{icon} "),
                NESTED_CALL_CONTINUATION,
                width,
                color,
            );
            if !output.trim().is_empty() {
                let lines: Vec<&str> = output.lines().collect();
                let max_lines = if show_details { 200 } else { 4 };
                for line in lines.iter().take(max_lines) {
                    for part in wrap_text(line, width.saturating_sub(display_width(OUTPUT_PREFIX)))
                    {
                        out.push(
                            RenderedLine::plain(format!("{OUTPUT_PREFIX}{part}"), GRAY)
                                .with_copy_prefix(display_width(OUTPUT_PREFIX)),
                        );
                    }
                }
                if lines.len() > max_lines {
                    let more = format!(
                        "… {} more lines (Ctrl+O to toggle)",
                        lines.len() - max_lines
                    );
                    push_wrapped_prefixed(
                        out,
                        &more,
                        OUTPUT_MORE_PREFIX,
                        OUTPUT_CONTINUATION,
                        width,
                        DIM,
                    );
                }
            }
            out.push(RenderedLine::plain("", ""));
        }
        Entry::ToolResult {
            name,
            content,
            is_error,
            ..
        } => {
            if !show_details {
                return;
            }
            let display_status = tool_result_status(*is_error, content);
            let color = match display_status {
                "error" => LIGHT_RED,
                "cancelled" => LIGHT_ORANGE,
                _ => GRAY,
            };
            let title = format!("{name} result:");
            push_wrapped_prefixed(
                out,
                &title,
                &format!("{NESTED_CONTENT_INDENT}↳ "),
                NESTED_CALL_CONTINUATION,
                width,
                color,
            );
            let max_lines = if show_details { 200 } else { 4 };
            let lines: Vec<&str> = content.lines().collect();
            for line in lines.iter().take(max_lines) {
                for part in wrap_text(line, width.saturating_sub(display_width(OUTPUT_PREFIX))) {
                    out.push(
                        RenderedLine::plain(format!("{OUTPUT_PREFIX}{part}"), color)
                            .with_copy_prefix(display_width(OUTPUT_PREFIX)),
                    );
                }
            }
            if lines.len() > max_lines {
                let more = format!("… {} more lines", lines.len() - max_lines);
                push_wrapped_prefixed(
                    out,
                    &more,
                    OUTPUT_MORE_PREFIX,
                    OUTPUT_CONTINUATION,
                    width,
                    DIM,
                );
            }
            out.push(RenderedLine::plain("", ""));
        }
        Entry::Info { text, level } => {
            let color = match *level {
                "error" => RED,
                "success" => GREEN,
                _ => DIM,
            };
            for line in wrap_text(text, width.saturating_sub(CONTENT_COLUMN)) {
                out.push(RenderedLine::plain(
                    format!("{}{line}", content_marker("ℹ")),
                    color,
                ));
            }
            out.push(RenderedLine::plain("", ""));
        }
        Entry::CompactionSummary {
            summary,
            tokens_before,
            tokens_after,
        } => {
            let header = match tokens_after {
                Some(after) => format!(
                    "Compaction complete: {} → ~{} tokens",
                    format_tokens(*tokens_before),
                    format_tokens(*after)
                ),
                None => format!(
                    "Compaction complete: {} tokens before",
                    format_tokens(*tokens_before)
                ),
            };
            out.push(RenderedLine::plain(
                format!("{}{header}", content_marker("✓")),
                GREEN,
            ));
            if !summary.trim().is_empty() {
                let body_width = width.saturating_sub(CONTENT_COLUMN).max(8);
                let mut body = render_markdown_lines(summary, body_width, COMPACTION_SUMMARY_STYLE);
                for line in &mut body {
                    if !line.is_blank() {
                        line.prepend("  ", COMPACTION_SUMMARY_STYLE);
                    }
                }
                out.append(&mut body);
            }
            out.push(RenderedLine::plain("", ""));
        }
        Entry::CompactionFailure { message, cancelled } => {
            let (icon, color) = if *cancelled {
                ("⊘", LIGHT_ORANGE)
            } else {
                ("✗", LIGHT_RED)
            };
            for (i, line) in wrap_text(message, width.saturating_sub(CONTENT_COLUMN))
                .into_iter()
                .enumerate()
            {
                let prefix = if i == 0 {
                    content_marker(icon)
                } else {
                    " ".repeat(CONTENT_COLUMN)
                };
                out.push(RenderedLine::plain(format!("{prefix}{line}"), color));
            }
            out.push(RenderedLine::plain("", ""));
        }
    }
}

fn result_content_text(value: &Value) -> String {
    if let Some(content) = value.get("content").and_then(|v| v.as_array()) {
        let mut parts = Vec::new();
        for block in content {
            if let Some(text) = block.get("text").and_then(|v| v.as_str()) {
                parts.push(text.to_string());
            } else if block.get("type").and_then(|v| v.as_str()) == Some("image") {
                parts.push("[image]".into());
            }
        }
        if !parts.is_empty() {
            return parts.join("\n");
        }
    }
    if let Some(sc) = value.get("structuredContent") {
        return serde_json::to_string_pretty(sc).unwrap_or_default();
    }
    String::new()
}

fn session_event_matches(current_session_id: &str, event_session_id: Option<&str>) -> bool {
    match event_session_id {
        None => true,
        Some(event_id) => current_session_id.is_empty() || current_session_id == event_id,
    }
}

#[derive(Clone)]
pub struct TuiReconnect {
    pub args: crate::cli::CliArgs,
    pub cwd: PathBuf,
    pub host: Option<String>,
    pub socket: PathBuf,
    pub token: Option<String>,
    pub agent_dir: PathBuf,
    pub auto_start_serve: bool,
}

fn session_id_from_open_response(data: &Value) -> Option<String> {
    data.get("sessionId")
        .or_else(|| data.get("state").and_then(|s| s.get("sessionId")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

async fn open_and_subscribe_after_reconnect(
    backend: &SessionBackend,
    session_id: &str,
    session_file: &str,
) -> Result<String, String> {
    let (query, fallback_path) = if !session_id.is_empty() {
        (
            json!({"sessionId": session_id}),
            (!session_file.is_empty()).then_some(session_file),
        )
    } else if !session_file.is_empty() {
        (json!({"sessionPath": session_file}), None)
    } else {
        return Ok(String::new());
    };
    let data = match backend.request("session_open", query).await {
        Ok(data) => data,
        Err(err) => match fallback_path {
            Some(path) => {
                backend
                    .request("session_open", json!({"sessionPath": path}))
                    .await?
            }
            None => {
                let _ = err;
                return Err("Previous session is no longer available".into());
            }
        },
    };
    let opened_id = session_id_from_open_response(&data)
        .or_else(|| (!session_id.is_empty()).then(|| session_id.to_string()))
        .unwrap_or_default();
    if !opened_id.is_empty() {
        backend
            .request("session_view_subscribe", json!({"sessionId": opened_id}))
            .await?;
    }
    Ok(opened_id)
}

async fn reconnect_backend(
    config: &TuiReconnect,
    session_id: &str,
    session_file: &str,
    tx: &mpsc::UnboundedSender<TuiMsg>,
) -> Result<SessionBackend, String> {
    let init = match &config.host {
        Some(host) => {
            crate::backend::connect_remote_host_unattached(
                &config.args,
                &config.cwd,
                host,
                config.token.as_deref(),
            )
            .await?
        }
        None => {
            if config.auto_start_serve
                && crate::backend::try_connect_local(&config.socket)
                    .await
                    .is_none()
            {
                let _ = crate::backend::start_local_serve(&config.socket, Some(&config.agent_dir));
                if crate::backend::wait_for_local_serve(
                    &config.socket,
                    std::time::Duration::from_secs(10),
                )
                .await
                {
                    crate::debug_log::log_event("tui", "reconnect_auto_started_serve", json!({}));
                }
            }
            crate::backend::connect_remote_unattached(&config.args, &config.cwd, &config.socket)
                .await?
        }
    };
    let backend = init.backend;
    open_and_subscribe_after_reconnect(&backend, session_id, session_file).await?;
    let view_tx = tx.clone();
    backend.set_view_callback(Arc::new(move |frame| {
        let _ = view_tx.send(TuiMsg::View(frame));
    }));
    let event_tx = tx.clone();
    backend.set_event_callback(Arc::new(move |session_id, event| {
        let _ = event_tx.send(TuiMsg::Event { session_id, event });
    }));
    let close_tx = tx.clone();
    backend.set_close_callback(Arc::new(move |message| {
        let _ = close_tx.send(TuiMsg::ConnectionClosed(message));
    }));
    Ok(backend)
}

async fn open_and_subscribe(backend: &SessionBackend, query: Value) -> Result<String, String> {
    let data = backend.request("session_open", query).await?;
    let sid = data
        .get("sessionId")
        .or_else(|| data.get("state").and_then(|s| s.get("sessionId")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "session_open did not return a sessionId".to_string())?
        .to_string();
    backend
        .request("session_view_subscribe", json!({"sessionId": sid}))
        .await?;
    Ok(sid)
}

async fn create_and_subscribe(backend: &SessionBackend, args: Value) -> Result<String, String> {
    let data = backend.request("session_create", args).await?;
    let sid = data
        .get("sessionId")
        .or_else(|| data.get("state").and_then(|s| s.get("sessionId")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "session_create did not return a sessionId".to_string())?
        .to_string();
    if let Err(err) = backend
        .request("session_view_subscribe", json!({"sessionId": sid}))
        .await
    {
        let _ = backend
            .request("session_delete", json!({"sessionId": sid}))
            .await;
        return Err(err);
    }
    Ok(sid)
}

async fn run_delete_current_session_flow(
    backend: SessionBackend,
    path: String,
    was_streaming: bool,
    current_id: String,
) -> Result<Value, String> {
    if was_streaming && !current_id.is_empty() {
        let _ = backend
            .request(
                "session_abort",
                json!({"sessionId": current_id, "scope": "all"}),
            )
            .await;
    }
    let list = backend
        .request("session_list", json!({"limit": 200}))
        .await?;
    let sessions: Vec<SessionChoice> = list
        .get("sessions")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let current_file = path.clone();
    let fallback = next_active_session_after_delete(&sessions, &current_id, &current_file);
    if let Some(target) = fallback {
        let _ = open_and_subscribe(
            &backend,
            json!({"sessionPath": target.path.to_string_lossy()}),
        )
        .await?;
    } else {
        let _ = create_and_subscribe(&backend, json!({})).await?;
    }
    backend
        .request(
            "session_delete",
            json!({"sessionPath": path, "sessionId": current_id}),
        )
        .await?;
    Ok(Value::Null)
}

fn spawn_backend_rpc(
    tx: &mpsc::UnboundedSender<TuiMsg>,
    backend: &SessionBackend,
    tag: String,
    command: &str,
    args: Value,
) {
    let tx = tx.clone();
    let backend = backend.clone();
    let tag = tag.to_string();
    let command = command.to_string();
    tokio::spawn(async move {
        let result = backend.request(&command, args).await;
        let _ = tx.send(TuiMsg::Rpc { tag, result });
    });
}

pub async fn run_tui(
    backend: SessionBackend,
    plan: PromptPlan,
    attached: bool,
    startup_cwd: PathBuf,
    agent_dir: PathBuf,
    reconnect: Option<TuiReconnect>,
) -> i32 {
    let terminal_caps = TerminalCapabilities::detect_from_env();
    let guard = match TerminalGuard::enter(terminal_caps) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("Failed to initialize terminal: {e}");
            return 1;
        }
    };
    let (tx, mut rx) = mpsc::unbounded_channel::<TuiMsg>();
    let input_tx = tx.clone();
    spawn_input_thread(input_tx);
    let view_tx = tx.clone();
    backend.set_view_callback(Arc::new(move |frame| {
        let _ = view_tx.send(TuiMsg::View(frame));
    }));
    let event_tx = tx.clone();
    backend.set_event_callback(Arc::new(move |session_id, event| {
        let _ = event_tx.send(TuiMsg::Event { session_id, event });
    }));
    let close_tx = tx.clone();
    backend.set_close_callback(Arc::new(move |message| {
        let _ = close_tx.send(TuiMsg::ConnectionClosed(message));
    }));
    let mut app = TuiApp::new(backend.clone(), startup_cwd, agent_dir);
    app.terminal_caps = terminal_caps;
    app.clipboard_command = clipboard_command_from_env();
    app.out_tx = Some(tx.clone());
    // Kick off sidebar listing; session-scoped loads start once the first
    // snapshot identifies the viewed session.
    spawn_backend_rpc(
        &tx,
        &backend,
        "sessions".into(),
        "session_list",
        json!({"limit": 200}),
    );
    if attached {
        app.needs_snapshot = false;
    } else {
        app.sidebar_dirty = false;
        app.dirty = true;
    }
    let mut initial_prompt: Option<(String, Vec<dipi_ai::types::ContentBlock>)> = plan
        .initial_message
        .map(|m| (m, plan.initial_images.clone()));
    let mut next_render = std::time::Instant::now();
    let mut next_sidebar_live = std::time::Instant::now() + std::time::Duration::from_millis(800);
    let animation_interval = std::time::Duration::from_millis(ACTIVITY_FRAME_MS);
    let mut next_animation = std::time::Instant::now() + animation_interval;
    let frame_interval = std::time::Duration::from_millis(8);
    loop {
        if app.should_quit {
            break;
        }
        app.prune_expired_notifications();
        let mut disconnected = false;
        for _ in 0..256 {
            match rx.try_recv() {
                Ok(msg) => app.handle_tui_message(msg),
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if app.should_quit {
            break;
        }
        if initial_prompt.is_some() && !app.current_session_id.is_empty() && !app.connection_lost {
            let (initial, images) = initial_prompt.take().unwrap();
            app.streaming = true;
            app.dirty = true;
            let images = serde_json::to_value(&images).unwrap_or_else(|_| json!([]));
            let payload = json!({"message": initial, "images": images, "mode": "auto"});
            app.spawn_session_bg("prompt", "session_send", payload, None);
        }
        if app.needs_snapshot && !app.connection_lost {
            app.needs_snapshot = false;
            app.spawn_session_bg(
                "request_snapshot",
                "session_view_request_snapshot",
                Value::Null,
                None,
            );
        }
        if app.compaction_status_dirty && app.has_session() && !app.connection_lost {
            app.compaction_status_dirty = false;
            spawn_backend_rpc(
                &tx,
                &app.backend,
                "compaction".into(),
                "session_inspect",
                json!({"sessionId": app.current_session_id}),
            );
        }
        if app.context_dirty && app.has_session() && !app.connection_lost {
            app.context_dirty = false;
            let sid = app.current_session_id.clone();
            app.spawn_session_bg("stats", "session_stats", Value::Null, Some(sid));
        }
        if let Some(slash) = app.pending_slash.take() {
            app.handle_slash_command(&slash);
            app.transcript_dirty = true;
            app.sidebar_dirty = true;
            spawn_backend_rpc(
                &tx,
                &app.backend,
                "state".into(),
                "session_inspect",
                json!({"sessionId": app.current_session_id}),
            );
        }
        if app.pending_reconnect && app.reconnect_in_flight {
            app.pending_reconnect = false;
            app.notify_action("Already reconnecting", "info");
        }
        let now_reconnect = std::time::Instant::now();
        let auto_reconnect_due = app.connection_lost
            && !app.reconnect_in_flight
            && app.next_reconnect_at.is_some_and(|at| now_reconnect >= at);
        if (app.pending_reconnect || auto_reconnect_due) && !app.reconnect_in_flight {
            app.pending_reconnect = false;
            let tx2 = tx.clone();
            if let Some(config) = reconnect.clone() {
                app.reconnect_in_flight = true;
                app.reconnect_attempt = app.reconnect_attempt.saturating_add(1);
                app.next_reconnect_at = None;
                if app.connection_lost && !app.connection_lost_message.is_empty() {
                    let text = format!(
                        "Connection lost: {} — reconnecting (attempt {}) …",
                        app.connection_lost_message, app.reconnect_attempt
                    );
                    app.push_notification(
                        NotificationKey::Connection,
                        text,
                        NotificationLevel::Warning,
                        None,
                    );
                }
                let session_id = app.current_session_id.clone();
                let session_file = app.current_session_file.clone();
                tokio::spawn(async move {
                    let result = reconnect_backend(&config, &session_id, &session_file, &tx2).await;
                    let _ = tx2.send(TuiMsg::Reconnected(result));
                });
            } else {
                app.notify_action("Reconnect is not available", "error");
                if app.connection_lost {
                    app.next_reconnect_at = None;
                }
            }
        }
        if let Some(action) = app.pending_action.take() {
            match action {
                SidebarAction::SwitchSession(path) => {
                    app.save_current_session_draft();
                    app.start_switch_session(json!({"sessionPath": path.to_string_lossy()}));
                }
                SidebarAction::NewSession => {
                    app.save_current_session_draft();
                    app.start_new_session(None);
                }
                SidebarAction::ResumeRecent => {
                    app.spawn_bg("resume_recent", "session_list", json!({"limit": 200}), None);
                }
            }
            app.sidebar_dirty = true;
        }
        if let Some(path) = app.pending_delete_session.take() {
            let path_str = path.to_string_lossy().into_owned();
            let is_current =
                !app.current_session_file.is_empty() && app.current_session_file == path_str;
            if is_current {
                let old_key = app.current_session_key();
                let ctx = json!({"path": path_str, "old_key": old_key}).to_string();
                let tag = app.new_bg_tag("delete_flow", Some(ctx));
                let backend = app.backend.clone();
                let tx2 = tx.clone();
                let streaming = app.streaming;
                let path_for_flow = path_str.clone();
                let current_id = app.current_session_id.clone();
                tokio::spawn(async move {
                    let result = run_delete_current_session_flow(
                        backend,
                        path_for_flow,
                        streaming,
                        current_id,
                    )
                    .await;
                    let _ = tx2.send(TuiMsg::Rpc { tag, result });
                });
            } else if app
                .sidebar_sessions
                .iter()
                .any(|session| session.path == path && session.streaming)
            {
                app.notify_action("Cannot delete a streaming session", "error");
            } else {
                app.spawn_bg(
                    "slash_delete",
                    "session_delete",
                    json!({"sessionPath": path_str}),
                    Some(path_str),
                );
            }
            app.sidebar_dirty = true;
        }
        if let Some(action) = app.pending_question_answer.take() {
            let mut args = json!({
                "questionId": action.question_id,
                "cancelled": action.cancelled,
            });
            if let Some(answer) = action.answer {
                args["answer"] = json!(answer);
            }
            let ctx = if action.cancelled {
                "cancelled".to_string()
            } else {
                "answered".to_string()
            };
            app.spawn_session_bg(
                "answer_question",
                "session_answer_question",
                args,
                Some(ctx),
            );
            app.dirty = true;
        }
        let now = std::time::Instant::now();
        if !app.connection_lost && now >= next_sidebar_live {
            next_sidebar_live = now + std::time::Duration::from_millis(800);
            spawn_backend_rpc(
                &tx,
                &app.backend,
                "live".into(),
                "session_list",
                json!({"liveOnly": true, "limit": 500}),
            );
        }
        if app.sidebar_dirty && !app.connection_lost {
            app.sidebar_dirty = false;
            let sid = app.current_session_id.clone();
            let commands_tag = app.new_bg_tag("commands", Some(sid.clone()));
            spawn_backend_rpc(
                &tx,
                &app.backend,
                commands_tag,
                "session_commands",
                json!({"sessionId": sid}),
            );
            let files_tag = app.new_bg_tag("files", Some(sid.clone()));
            spawn_backend_rpc(
                &tx,
                &app.backend,
                files_tag,
                "session_search_files",
                json!({"sessionId": sid}),
            );
            let sessions_tag = app.new_bg_tag("sessions", None);
            spawn_backend_rpc(
                &tx,
                &app.backend,
                sessions_tag,
                "session_list",
                json!({"limit": 200}),
            );
        }
        let animate_spinner = app.streaming || app.any_sidebar_streaming() || app.is_compacting();
        let now = std::time::Instant::now();
        if animate_spinner {
            if now >= next_animation {
                let ticks = 1
                    + (now.duration_since(next_animation).as_millis()
                        / u128::from(ACTIVITY_FRAME_MS)) as usize;
                app.animation_frame = app.animation_frame.wrapping_add(ticks);
                next_animation = now + animation_interval;
                app.dirty = true;
            }
        } else {
            next_animation = now + animation_interval;
        }
        if app.dirty && now >= next_render {
            let mut out = String::new();
            app.render(&mut out);
            if !out.is_empty() {
                let mut stdout = std::io::stdout();
                let _ = stdout.write_all(out.as_bytes());
                let _ = stdout.flush();
            }
            app.dirty = false;
            next_render = std::time::Instant::now() + frame_interval;
            if terminal_size() != app.last_size {
                app.dirty = true;
            }
        }
        if terminal_size() != app.last_size {
            app.dirty = true;
        }
        if disconnected {
            break;
        }
        let animate_spinner = app.streaming || app.any_sidebar_streaming() || app.is_compacting();
        let mut wait = if app.dirty {
            next_render.saturating_duration_since(std::time::Instant::now())
        } else if animate_spinner {
            next_animation.saturating_duration_since(std::time::Instant::now())
        } else {
            std::time::Duration::from_millis(250)
        };
        if let Some(until) = app.next_notification_expiry() {
            let now = std::time::Instant::now();
            if now >= until {
                app.prune_expired_notifications();
                wait = std::time::Duration::from_millis(1);
            } else {
                wait = wait.min(until.saturating_duration_since(now));
            }
        }
        let wait = wait.max(std::time::Duration::from_millis(1));
        match tokio::time::timeout(wait, rx.recv()).await {
            Ok(Some(msg)) => app.handle_tui_message(msg),
            Ok(None) => break,
            Err(_) => {
                if terminal_size() != app.last_size {
                    app.dirty = true;
                }
            }
        }
    }
    // Embedded sessions cancel active work on exit; shared serve sessions keep
    // running in the background so other clients/reconnecting TUIs are unaffected.
    if app.streaming && !backend.is_remote() && !app.current_session_id.is_empty() {
        let backend = backend.clone();
        let session_id = app.current_session_id.clone();
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), async move {
            let _ = backend
                .request(
                    "session_abort",
                    json!({"sessionId": session_id, "scope": "all"}),
                )
                .await;
        })
        .await;
    }
    app.tui_state.layout = app.layout_prefs.clone();
    let _ = save_tui_state_in(&app.agent_dir, &app.tui_state);
    drop(guard);
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use dipi_client::presentation::session_text::{normalize_modified_path, shorten_cwd_with_home};

    #[test]
    fn session_event_matching_filters_stale_session_ids() {
        assert!(session_event_matches("", Some("s1")));
        assert!(session_event_matches("s1", Some("s1")));
        assert!(!session_event_matches("s1", Some("s2")));
        // Embedded/local events without a session id always apply.
        assert!(session_event_matches("s1", None));
    }

    fn build_transcript_expanded_tools(
        entries: &[Entry],
        width: usize,
        global_expanded: bool,
        overrides: &HashMap<usize, bool>,
        active_streaming: bool,
    ) -> BuiltTranscript {
        let first = build_transcript_with_tool_overrides(
            entries,
            width,
            global_expanded,
            overrides,
            &HashMap::new(),
            &HashMap::new(),
            active_streaming,
        );
        let mut tool_overrides = HashMap::new();
        for key in first.tool_fold_lines.values() {
            tool_overrides.insert(*key, true);
        }
        let mut thinking_overrides = HashMap::new();
        for key in first.thinking_fold_lines.values() {
            thinking_overrides.insert(*key, true);
        }
        build_transcript_with_tool_overrides(
            entries,
            width,
            global_expanded,
            overrides,
            &tool_overrides,
            &thinking_overrides,
            active_streaming,
        )
    }

    #[test]
    fn editor_multiline_and_paste() {
        let mut ed = Editor::new();
        ed.insert_str("line1\nline两");
        assert_eq!(ed.row, 1);
        assert_eq!(ed.col, 5);
        assert_eq!(ed.text(), "line1\nline两");
        ed.backspace();
        assert_eq!(ed.text(), "line1\nline");
        ed.home();
        ed.delete();
        assert_eq!(ed.text(), "line1\nine");
        ed.move_up();
        ed.end();
        ed.newline();
        assert_eq!(ed.lines.len(), 3);
        let taken = ed.take();
        assert!(taken.contains('\n'));
        assert!(ed.is_empty());
        assert_eq!(ed.history.len(), 1);
    }

    #[test]
    fn row_diff_avoids_full_redraw() {
        let mut prev = vec![String::new(); 4];
        let frame1 = vec![
            "header".to_string(),
            "line".to_string(),
            String::new(),
            "footer".to_string(),
        ];
        let u1 = frame_row_updates(&mut prev, &frame1);
        assert!(u1.contains("\x1b[1;1Hheader"));
        assert!(u1.contains("\x1b[2;1Hline"));
        assert!(u1.contains("\x1b[4;1Hfooter"));
        assert!(!u1.contains("\x1b[2J"));
        assert_eq!(prev, frame1);
        // Identical frame produces no terminal writes.
        assert!(frame_row_updates(&mut prev, &frame1).is_empty());
        // Editing only the footer row updates only that row.
        let mut frame2 = frame1.clone();
        frame2[3] = "footer2".to_string();
        let u2 = frame_row_updates(&mut prev, &frame2);
        assert!(u2.contains("\x1b[4;1Hfooter2"));
        assert!(!u2.contains("\x1b[1;1Hheader"));
        assert_eq!(frame_row_updates(&mut prev, &frame2), "");
    }

    #[test]
    fn editor_cursor_uses_display_width_for_cjk_ime() {
        let chars: Vec<char> = "中文输入".chars().collect();
        let (visible, cells) = editor_visible_slice(&chars, Some(4), 100);
        assert_eq!(visible, "中文输入");
        assert_eq!(cells, 8);
        assert_eq!(3 + cells, 11);
        let chars: Vec<char> = "中文zenme".chars().collect();
        let (_, cells) = editor_visible_slice(&chars, Some(chars.len()), 100);
        assert_eq!(cells, 4 + 5);
        let chars: Vec<char> = "中文输入中文输入".chars().collect();
        let (visible, cells) = editor_visible_slice(&chars, Some(chars.len()), 12);
        assert!(display_width(&visible) <= 10);
        assert!(3 + cells <= 12);
        assert!(visible.ends_with('入'));
        let (clipped, _) = editor_visible_slice(&chars, None, 8);
        assert_eq!(clipped, "中文输");
    }

    #[test]
    fn csi_parser_handles_arrows_wheel_and_mouse() {
        assert!(matches!(parse_csi_sequence("A"), Some(Key::Up)));
        assert!(matches!(parse_csi_sequence("B"), Some(Key::Down)));
        assert!(matches!(parse_csi_sequence("Z"), Some(Key::ShiftTab)));
        assert!(matches!(parse_csi_sequence("5~"), Some(Key::PageUp)));
        // Ctrl+Enter variants: CSI-u, kitty keypad, xterm modifyOtherKeys.
        assert!(matches!(parse_csi_sequence("13;5u"), Some(Key::CtrlEnter)));
        assert!(matches!(
            parse_csi_sequence("57414;5u"),
            Some(Key::CtrlEnter)
        ));
        assert!(matches!(parse_csi_sequence("13;6u"), Some(Key::CtrlEnter)));
        assert!(matches!(parse_csi_sequence("13;8u"), Some(Key::CtrlEnter)));
        assert!(matches!(
            parse_csi_sequence("27;5;13~"),
            Some(Key::CtrlEnter)
        ));
        assert!(matches!(parse_csi_sequence("13;5~"), Some(Key::CtrlEnter)));
        assert!(parse_csi_sequence("13;1u").is_none());
        // Shift+Enter inserts a newline (same as Ctrl+J/newline).
        assert!(matches!(parse_csi_sequence("13;2u"), Some(Key::Newline)));
        assert!(matches!(parse_csi_sequence("57414;2u"), Some(Key::Newline)));
        assert!(matches!(parse_csi_sequence("27;2;13~"), Some(Key::Newline)));
        assert!(matches!(parse_csi_sequence("13;2~"), Some(Key::Newline)));
        assert!(parse_csi_sequence("13;4u").is_none());
        assert!(matches!(
            parse_csi_sequence("<64;10;5M"),
            Some(Key::WheelUp { x: 10, y: 5 })
        ));
        assert!(matches!(
            parse_csi_sequence("<65;10;5M"),
            Some(Key::WheelDown { x: 10, y: 5 })
        ));
        // Modifier bits (Shift=4/Alt=8/Ctrl=16) still resolve to wheel directions.
        assert!(matches!(
            parse_csi_sequence("<68;10;5M"),
            Some(Key::WheelUp { x: 10, y: 5 })
        ));
        // Left press/drag/release drive text selection (coordinates preserved).
        assert!(matches!(
            parse_csi_sequence("<0;10;5M"),
            Some(Key::MouseDown { x: 10, y: 5 })
        ));
        assert!(matches!(
            parse_csi_sequence("<0;10;5m"),
            Some(Key::MouseUp { x: 10, y: 5 })
        ));
        assert!(matches!(
            parse_csi_sequence("<32;12;5M"),
            Some(Key::MouseDrag { x: 12, y: 5 })
        ));
        // Motion with modifiers still means left-button drag.
        assert!(matches!(
            parse_csi_sequence("<36;12;5M"),
            Some(Key::MouseDrag { x: 12, y: 5 })
        ));
        assert!(matches!(parse_csi_sequence("1;2A"), Some(Key::ShiftUp)));
        assert!(parse_csi_sequence("99;9A").is_none());
    }

    #[test]
    fn thinking_blocks_use_readable_style_without_extra_gaps() {
        let entry = Entry::Assistant {
            blocks: vec![ContentBlock::thinking("first line\nsecond line")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 42,
        };
        let mut lines = Vec::new();
        render_entry(&entry, 80, true, &mut lines);
        let first = lines
            .iter()
            .position(|line| line.plain_text().contains("first line"))
            .unwrap();
        let second = lines
            .iter()
            .position(|line| line.plain_text().contains("second line"))
            .unwrap();
        assert_eq!(
            second,
            first + 1,
            "thinking lines should not have blank gaps"
        );
        assert_eq!(lines[first].segments[0].1, MAGENTA);
        assert!(!lines[first].segments[0].1.contains(DIM));
        assert!(MAGENTA.contains("38;5;183"));
    }

    #[test]
    fn inline_markdown_renders_bold_code_links_lists_and_code_blocks() {
        let lines = render_markdown_lines(
            "# Title\n- **bold** and `code`\n[OpenAI](https://openai.com)\n1. numbered",
            80,
            GREEN,
        );
        let all: String = lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(all.contains("Title"));
        assert!(!all.contains('#'));
        assert!(all.contains("• bold and code"));
        assert!(!all.contains("**"));
        assert!(!all.contains('`'));
        assert!(all.contains("OpenAI (https://openai.com)"));
        assert!(all.contains("1. numbered"));
        let bold_line = lines
            .iter()
            .find(|l| l.plain_text().contains("bold"))
            .unwrap();
        assert!(
            bold_line
                .segments
                .iter()
                .any(|(t, s)| t.contains("bold") && s.contains(BOLD))
        );
        assert!(
            bold_line
                .segments
                .iter()
                .any(|(t, s)| t.contains("code") && s.contains(CYAN))
        );

        let code = render_markdown_lines("```rust\nlet x = **1**;\n```", 80, GREEN);
        let text: String = code
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("let x = **1**;"));
        assert!(text.contains("╰─ rust ─"), "{text}");
        assert!(text.contains("╰─ end code ─"), "{text}");
        let tilde = render_markdown_lines("~~~python\nprint('ok')\n~~~", 80, GREEN);
        let tilde_text: String = tilde
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(tilde_text.contains("╰─ python ─"), "{tilde_text}");
        assert!(tilde_text.contains("print('ok')"), "{tilde_text}");
        let unlabeled = render_markdown_lines("```\nplain\n```", 80, GREEN);
        let unlabeled_text: String = unlabeled
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(unlabeled_text.contains("╰─ code ─"), "{unlabeled_text}");
    }

    #[test]
    fn transcript_control_sequences_are_sanitized_for_display_and_preserved_on_copy() {
        let malicious = "hello \x1b[2J\x1b]0;title\x07\x1b]52;c;abc\x07\x1b[1;1H\x1b[31mred world";
        let lines = render_markdown_lines(malicious, 120, GREEN);
        let ansi: String = lines
            .iter()
            .map(|line| line.to_ansi_with_frame(120, 0, true))
            .collect();
        assert!(!ansi.contains("\x1b[2J"), "{ansi:?}");
        assert!(!ansi.contains("\x1b]0;"), "{ansi:?}");
        assert!(!ansi.contains("\x1b]52;"), "{ansi:?}");
        assert!(!ansi.contains("\x1b[1;1H"), "{ansi:?}");
        assert!(ansi.contains("hello"), "{ansi:?}");
        assert!(ansi.contains("red world"), "{ansi:?}");
        let visible = strip_ansi_sequences(&ansi);
        assert!(visible.contains('␛'), "{visible:?}");
        assert!(visible.contains('␇'), "{visible:?}");
        // Selection/copy decodes control pictures back to the original content.
        let visible_line = visible.trim_end().to_string();
        let width = display_width(&visible_line);
        let selection = TextSelection {
            anchor: ScreenPos { row: 1, col: 1 },
            focus: ScreenPos { row: 1, col: width },
            finished: true,
            min_col: 1,
            max_col: width,
        };
        let frame = vec![ansi.clone()];
        let copied =
            extract_selected_text_with_metadata(&frame, &selection, &[], &[], &[], &[], &[]);
        assert!(copied.contains("hello "), "{copied:?}");
        assert!(copied.contains("\x1b[2J"), "{copied:?}");
        assert!(copied.contains("\x1b]0;title\x07"), "{copied:?}");
        assert!(copied.contains("\x1b]52;c;abc\x07"), "{copied:?}");
        // Tool output and Info rendering sanitize at the wrapping/display boundary too.
        let entry = Entry::Tool {
            id: "t1".into(),
            name: "read".into(),
            args: json!({"path": "a.txt"}),
            status: "done".into(),
            output: "out\x1b[2J\x1b]0;x\x07".into(),
            duration_ms: Some(1),
        };
        let mut rendered = Vec::new();
        render_entry(&entry, 80, true, &mut rendered);
        let rendered_ansi: String = rendered
            .iter()
            .map(|line| line.to_ansi_with_frame(80, 0, true))
            .collect();
        assert!(!rendered_ansi.contains("\x1b[2J"), "{rendered_ansi:?}");
        assert!(!rendered_ansi.contains("\x1b]0;x"), "{rendered_ansi:?}");
        // Editor input cannot keep/echo control characters.
        let mut editor = Editor::new();
        editor.insert_str("ab\x1b[2Jcd");
        assert_eq!(editor.text(), "ab[2Jcd");
    }

    #[test]
    fn markdown_links_render_osc8_with_copy_and_safety() {
        let lines = render_markdown_lines("[OpenAI](https://openai.com)", 80, GREEN);
        let line = lines
            .iter()
            .find(|line| line.plain_text().contains("OpenAI"))
            .expect("link line");
        assert_eq!(line.plain_text(), "  OpenAI (https://openai.com)");
        assert!(!line.links.is_empty());
        assert_eq!(line.links[0].uri, "https://openai.com");
        let ansi = line.to_ansi_with_frame(80, 0, true);
        assert!(
            ansi.contains("\x1b]8;;https://openai.com\x1b\\"),
            "missing OSC 8 open: {ansi:?}"
        );
        assert!(ansi.contains("\x1b]8;;\x1b\\"), "missing OSC 8 close");
        assert_eq!(strip_ansi_sequences(&ansi), line.plain_text());
        // Selection highlight preserves OSC 8 and copy text has only visible text.
        let highlighted = highlight_ansi_range(&ansi, 3, 8);
        assert!(highlighted.contains("\x1b]8;;https://openai.com\x1b\\"));
        assert_eq!(
            strip_ansi_sequences(&highlighted),
            strip_ansi_sequences(&ansi)
        );

        // Links wrap across lines without losing width or hyperlink metadata.
        let long = "[docs](https://example.com/a-very-long-link-path-that-wraps)";
        let wrapped = render_markdown_lines(long, 24, GREEN);
        assert!(wrapped.len() >= 2, "{wrapped:?}");
        let joined: String = wrapped.iter().map(|l| l.plain_text()).collect();
        assert!(joined.contains("https://example.com/a-very-long-link-path-that-wraps"));
        for line in &wrapped {
            assert!(display_width(&line.plain_text()) <= 24);
            for link in &line.links {
                assert_eq!(
                    link.uri,
                    "https://example.com/a-very-long-link-path-that-wraps"
                );
            }
        }
        assert!(wrapped.iter().any(|line| !line.links.is_empty()));

        // Unsafe schemes and control-sequence injection never emit OSC 8.
        for url in [
            "javascript:alert(1)",
            "data:text/html,<b>x</b>",
            "file:///etc/passwd",
        ] {
            let lines = render_markdown_lines(&format!("[bad]({url})"), 80, GREEN);
            let line = lines
                .iter()
                .find(|line| line.plain_text().contains("bad"))
                .unwrap();
            assert!(line.links.is_empty(), "unsafe URL produced link: {url}");
            let ansi = line.to_ansi_with_frame(80, 0, true);
            assert!(!ansi.contains("\x1b]8;"), "unsafe OSC 8 emitted: {ansi:?}");
        }
        let injected = "[click](https://ok.example/\x1b]8;;evil\x07)";
        let lines = render_markdown_lines(injected, 80, GREEN);
        let line = lines
            .iter()
            .find(|line| line.plain_text().contains("click"))
            .unwrap();
        assert!(line.links.is_empty());
        let ansi = line.to_ansi_with_frame(80, 0, true);
        assert!(!ansi.contains("\x1b]8;;evil"));
        assert!(!ansi.contains('\x07'));
        // Raw OSC/CSI control sequences in inline text are stripped, never executed.
        let raw = render_markdown_lines("plain \x1b]8;;https://evil\x07text", 80, GREEN);
        let raw_ansi: String = raw
            .iter()
            .map(|line| line.to_ansi_with_frame(80, 0, true))
            .collect();
        assert!(!raw_ansi.contains("\x1b]8;;"));
        assert!(strip_ansi_sequences(&raw_ansi).contains("plain"));
        assert!(strip_ansi_sequences(&raw_ansi).contains("text"));
    }

    #[test]
    fn collapsed_process_shows_summary_in_fixed_order() {
        let entries = vec![
            Entry::User {
                text: "do work".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![
                    ContentBlock::thinking("secret thought"),
                    ContentBlock::tool_call(
                        "c1",
                        "write",
                        serde_json::json!({"path": "./a.txt", "content": "x"}),
                    ),
                    ContentBlock::tool_call(
                        "c2",
                        "edit",
                        serde_json::json!({"path": "a.txt", "edits": []}),
                    ),
                    ContentBlock::tool_call(
                        "c3",
                        "bash",
                        serde_json::json!({"command": "echo hi"}),
                    ),
                    ContentBlock::tool_call("c4", "mcp__srv__echo", serde_json::json!({})),
                    ContentBlock::tool_call("c5", "read", serde_json::json!({"path": "a.txt"})),
                ],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 100,
            },
            Entry::Tool {
                id: "c1".into(),
                name: "write".into(),
                args: serde_json::json!({"path": "a.txt"}),
                status: "done".into(),
                output: "tool output secret".into(),
                duration_ms: Some(1),
            },
            Entry::ToolResult {
                tool_call_id: String::new(),
                name: "write".into(),
                content: "tool result secret".into(),
                is_error: false,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::text("Final **answer**")],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 50,
            },
        ];
        let collapsed_built = build_transcript(&entries, 200, false, &HashMap::new(), false);
        let collapsed = collapsed_built.lines;
        let all: String = collapsed
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(all.contains("Final answer"));
        assert!(!all.contains("secret thought"));
        assert!(!all.contains("tool output secret"));
        assert!(!all.contains("tool result secret"));
        let summary = collapsed
            .iter()
            .map(|l| l.plain_text())
            .find(|t| t.contains("1 file modified"))
            .expect("summary line");
        assert!(summary.contains("▸"));
        let parts = [
            "✎ 1 file modified",
            "⌘ 1 command",
            "◎ 1 MCP request",
            "⚙ 1 other tool",
            "◌ 1 thinking block",
            "∑ 150 tokens",
        ];
        let mut last = 0usize;
        for part in parts {
            let pos = summary
                .find(part)
                .unwrap_or_else(|| panic!("missing {part} in {summary}"));
            assert!(pos >= last, "summary order wrong for {part}: {summary}");
            last = pos;
        }
        assert!(summary.ends_with("∑ 150 tokens"));

        let expanded_built = build_transcript(&entries, 200, true, &HashMap::new(), false);
        let expanded = expanded_built.lines;
        let all_expanded: String = expanded
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        // Thinking blocks and file-edit tool calls are folded by default even after
        // expanding the phase.
        assert!(!all_expanded.contains("secret thought"), "{all_expanded}");
        assert!(all_expanded.contains("  ▸ ◌ Thinking"), "{all_expanded}");
        assert!(
            all_expanded.contains("    ▸ ✓ Write file a.txt [done (1ms)]"),
            "{all_expanded}"
        );
        assert!(
            all_expanded.contains("    ▸ ✓ Write file [done]"),
            "{all_expanded}"
        );
        assert!(
            !all_expanded.contains("tool output secret"),
            "{all_expanded}"
        );
        assert!(
            !all_expanded.contains("tool result secret"),
            "{all_expanded}"
        );
        assert!(all_expanded.contains("▾"));
        assert!(all_expanded.contains("∑ 150 tokens"));
        let mut tool_overrides: HashMap<usize, bool> = expanded_built
            .tool_fold_lines
            .values()
            .map(|key| (*key, true))
            .collect();
        let with_tools = build_transcript_with_tool_overrides(
            &entries,
            200,
            true,
            &HashMap::new(),
            &tool_overrides,
            &HashMap::new(),
            false,
        );
        let all_with_tools: String = with_tools
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            all_with_tools.contains("tool output secret"),
            "{all_with_tools}"
        );
        assert!(
            all_with_tools.contains("tool result secret"),
            "{all_with_tools}"
        );
        tool_overrides.clear();
        // Expanding the individual thinking fold reveals the content.
        let mut thinking_overrides = HashMap::new();
        let thinking_key = expanded_built
            .thinking_fold_lines
            .values()
            .next()
            .copied()
            .expect("thinking fold key");
        thinking_overrides.insert(thinking_key, true);
        let with_thought = build_transcript_with_tool_overrides(
            &entries,
            200,
            true,
            &HashMap::new(),
            &HashMap::new(),
            &thinking_overrides,
            false,
        );
        let all_with_thought: String = with_thought
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            all_with_thought.contains("  ▾ ◌ Thinking"),
            "{all_with_thought}"
        );
        assert!(
            all_with_thought.contains("secret thought"),
            "{all_with_thought}"
        );
        assert!(
            all_with_thought.contains(&format!("{NESTED_THINKING_PREFIX}secret thought")),
            "{all_with_thought}"
        );
    }

    #[test]
    fn file_edit_tool_blocks_fold_write_and_edit_live_states() {
        let generating = vec![
            Entry::User {
                text: "edit files".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![
                    ContentBlock::tool_call(
                        "w1",
                        "write",
                        json!({"path": "src/main.rs", "content": "let x = 1;"}),
                    ),
                    ContentBlock::tool_call(
                        "e1",
                        "edit",
                        json!({"path": "src/lib.rs", "edits": []}),
                    ),
                ],
                stop_reason: StopReason::Pending,
                error_message: None,
                streaming: true,
                tokens: 0,
            },
        ];
        let built = build_transcript(&generating, 140, true, &HashMap::new(), false);
        let text: String = built
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("    ▸ ✎ Write file src/main.rs [writing]"),
            "{text}"
        );
        assert!(
            text.contains("    ▸ ✎ Edit file src/lib.rs [editing]"),
            "{text}"
        );
        assert!(
            !text.lines().any(|line| line.starts_with("      ⚙ write(")),
            "file edit folds must start collapsed: {text}"
        );
        assert!(
            !text.lines().any(|line| line.starts_with("      ⚙ edit(")),
            "file edit folds must start collapsed: {text}"
        );
        let keys: Vec<usize> = built.tool_fold_lines.values().copied().collect();
        assert_eq!(keys.len(), 2);
        let overrides: HashMap<usize, bool> = keys.into_iter().map(|key| (key, true)).collect();
        let expanded = build_transcript_with_tool_overrides(
            &generating,
            140,
            true,
            &HashMap::new(),
            &overrides,
            &HashMap::new(),
            false,
        );
        let expanded_text: String = expanded
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            expanded_text.contains("    ▾ ✎ Write file src/main.rs [writing]"),
            "{expanded_text}"
        );
        assert!(
            expanded_text.contains("    ▾ ✎ Edit file src/lib.rs [editing]"),
            "{expanded_text}"
        );
        assert!(
            expanded_text
                .lines()
                .any(|line| line.starts_with("      ⚙ write(") && line.contains("src/main.rs")),
            "{expanded_text}"
        );
        assert!(
            expanded_text
                .lines()
                .any(|line| line.starts_with("      ⚙ edit(") && line.contains("src/lib.rs")),
            "{expanded_text}"
        );

        let running_entries = vec![
            Entry::User {
                text: "edit".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::tool_call(
                    "e1",
                    "edit",
                    json!({"path": "src/lib.rs", "edits": []}),
                )],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
            Entry::Tool {
                id: "e1".into(),
                name: "edit".into(),
                args: json!({"path": "src/lib.rs", "edits": []}),
                status: "running".into(),
                output: String::new(),
                duration_ms: None,
            },
        ];
        let running = build_transcript(&running_entries, 140, true, &HashMap::new(), false);
        let running_text: String = running
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            running_text.contains("    ▸ ✎ Edit file src/lib.rs [editing]"),
            "{running_text}"
        );
        assert!(
            !running_text
                .lines()
                .any(|line| line.starts_with("      ⚙ edit(")),
            "{running_text}"
        );
        let running_key = *running
            .tool_fold_lines
            .values()
            .next()
            .expect("running edit fold key");
        let gen_edit_key = built
            .tool_fold_lines
            .iter()
            .find_map(|(line_idx, key)| {
                let line = &built.lines[*line_idx];
                if line.plain_text().contains("Edit file src/lib.rs") {
                    Some(*key)
                } else {
                    None
                }
            })
            .expect("generating edit fold key");
        assert_eq!(gen_edit_key, running_key);
        let mut running_overrides = HashMap::new();
        running_overrides.insert(running_key, true);
        let expanded_running = build_transcript_with_tool_overrides(
            &running_entries,
            140,
            true,
            &HashMap::new(),
            &running_overrides,
            &HashMap::new(),
            false,
        );
        let expanded_running_text: String = expanded_running
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            expanded_running_text.contains("    ▾ ✎ Edit file src/lib.rs [editing]"),
            "{expanded_running_text}"
        );
        assert!(
            expanded_running_text
                .lines()
                .any(|line| line.starts_with("      ⚙ edit(") && line.contains("[running]")),
            "{expanded_running_text}"
        );
    }

    #[test]
    fn file_edit_tool_blocks_show_done_error_cancelled_and_history_states() {
        let with_tool = |name: &str,
                         id: &str,
                         path: &str,
                         status: &str,
                         output: &str,
                         duration: Option<u64>| {
            vec![
                Entry::User {
                    text: "run".into(),
                    image_count: 0,
                },
                Entry::Assistant {
                    blocks: vec![ContentBlock::tool_call(
                        id,
                        name,
                        json!({"path": path, "content": "x"}),
                    )],
                    stop_reason: StopReason::ToolUse,
                    error_message: None,
                    streaming: false,
                    tokens: 5,
                },
                Entry::Tool {
                    id: id.into(),
                    name: name.into(),
                    args: json!({"path": path, "content": "x"}),
                    status: status.into(),
                    output: output.into(),
                    duration_ms: duration,
                },
            ]
        };
        let done_entries = with_tool("write", "w1", "out.txt", "done", "wrote out.txt", Some(12));
        let done = build_transcript(&done_entries, 140, true, &HashMap::new(), false);
        let done_text = done
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            done_text.contains("    ▸ ✓ Write file out.txt [done (12ms)]"),
            "{done_text}"
        );
        assert!(!done_text.contains("wrote out.txt"), "{done_text}");
        let done_key = *done.tool_fold_lines.values().next().unwrap();
        let mut overrides = HashMap::new();
        overrides.insert(done_key, true);
        let done_expanded = build_transcript_with_tool_overrides(
            &done_entries,
            140,
            true,
            &HashMap::new(),
            &overrides,
            &HashMap::new(),
            false,
        );
        let done_expanded_text = done_expanded
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            done_expanded_text.contains("    ▾ ✓ Write file out.txt [done (12ms)]"),
            "{done_expanded_text}"
        );
        assert!(
            done_expanded_text.contains("wrote out.txt"),
            "{done_expanded_text}"
        );

        let error_entries = with_tool("edit", "e2", "src/a.rs", "error", "edit failed", Some(2));
        let error = build_transcript(&error_entries, 140, true, &HashMap::new(), false);
        let error_text = error
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            error_text.contains("    ▸ ✗ Edit file src/a.rs [error]"),
            "{error_text}"
        );

        let cancelled_entries = with_tool(
            "edit",
            "e3",
            "src/b.rs",
            "error",
            "Operation aborted",
            Some(2),
        );
        let cancelled = build_transcript(&cancelled_entries, 140, true, &HashMap::new(), false);
        let cancelled_text = cancelled
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            cancelled_text.contains("    ▸ ⊘ Edit file src/b.rs [cancelled]"),
            "{cancelled_text}"
        );

        let history_entries = vec![
            Entry::User {
                text: "edit".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::tool_call(
                    "h1",
                    "edit",
                    json!({"path": "docs/a.md", "edits": []}),
                )],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
            Entry::ToolResult {
                tool_call_id: "h1".into(),
                name: "edit".into(),
                content: "edited docs/a.md".into(),
                is_error: false,
            },
        ];
        let history = build_transcript(&history_entries, 140, true, &HashMap::new(), false);
        let history_text = history
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            history_text.contains("    ▸ ✓ Edit file docs/a.md [done]"),
            "{history_text}"
        );
        assert!(!history_text.contains("edited docs/a.md"), "{history_text}");
        let history_key = *history.tool_fold_lines.values().next().unwrap();
        let mut history_overrides = HashMap::new();
        history_overrides.insert(history_key, true);
        let history_expanded = build_transcript_with_tool_overrides(
            &history_entries,
            140,
            true,
            &HashMap::new(),
            &history_overrides,
            &HashMap::new(),
            false,
        );
        let history_expanded_text = history_expanded
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            history_expanded_text.contains("    ▾ ✓ Edit file docs/a.md [done]"),
            "{history_expanded_text}"
        );
        assert!(
            history_expanded_text
                .lines()
                .any(|line| line.starts_with("      ⚙ edit(")),
            "{history_expanded_text}"
        );
        assert!(
            history_expanded_text.contains("edited docs/a.md"),
            "{history_expanded_text}"
        );
    }

    #[test]
    fn read_tool_blocks_fold_live_and_history_states() {
        let generating = vec![
            Entry::User {
                text: "read".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::tool_call(
                    "r1",
                    "read",
                    json!({"path": "src/main.rs"}),
                )],
                stop_reason: StopReason::Pending,
                error_message: None,
                streaming: true,
                tokens: 0,
            },
        ];
        let built = build_transcript(&generating, 140, true, &HashMap::new(), false);
        let text = built
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("    ▸ ✎ Read file src/main.rs [reading]"),
            "{text}"
        );
        assert!(
            !text.lines().any(|line| line.starts_with("      ⚙ read(")),
            "read fold must start collapsed: {text}"
        );

        let running_entries = vec![
            Entry::User {
                text: "read".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::tool_call(
                    "r1",
                    "read",
                    json!({"path": "src/main.rs"}),
                )],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
            Entry::Tool {
                id: "r1".into(),
                name: "read".into(),
                args: json!({"path": "src/main.rs"}),
                status: "running".into(),
                output: String::new(),
                duration_ms: None,
            },
        ];
        let running = build_transcript(&running_entries, 140, true, &HashMap::new(), false);
        let running_text = running
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            running_text.contains("    ▸ ✎ Read file src/main.rs [reading]"),
            "{running_text}"
        );

        let long_output = (1..=205)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let done_entries = vec![
            Entry::User {
                text: "read".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::tool_call(
                    "r1",
                    "read",
                    json!({"path": "src/main.rs"}),
                )],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
            Entry::Tool {
                id: "r1".into(),
                name: "read".into(),
                args: json!({"path": "src/main.rs"}),
                status: "done".into(),
                output: long_output,
                duration_ms: Some(7),
            },
        ];
        let done = build_transcript(&done_entries, 140, true, &HashMap::new(), false);
        let done_text = done
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            done_text.contains("    ▸ ✓ Read file src/main.rs [done (7ms)]"),
            "{done_text}"
        );
        assert!(done_text.contains("⚙ 1 other tool"), "{done_text}");
        assert!(!done_text.contains("file modified"), "{done_text}");
        assert!(!done_text.contains("line 1"), "{done_text}");
        let done_key = *done.tool_fold_lines.values().next().unwrap();
        let mut overrides = HashMap::new();
        overrides.insert(done_key, true);
        let expanded = build_transcript_with_tool_overrides(
            &done_entries,
            140,
            true,
            &HashMap::new(),
            &overrides,
            &HashMap::new(),
            false,
        );
        let expanded_text = expanded
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            expanded_text.contains("    ▾ ✓ Read file src/main.rs [done (7ms)]"),
            "{expanded_text}"
        );
        assert!(expanded_text.contains("line 200"), "{expanded_text}");
        assert!(!expanded_text.contains("line 201"), "{expanded_text}");
        assert!(expanded_text.contains("more lines"), "{expanded_text}");

        let error_entries = vec![
            Entry::User {
                text: "read".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::tool_call(
                    "r2",
                    "read",
                    json!({"path": "missing.txt"}),
                )],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
            Entry::Tool {
                id: "r2".into(),
                name: "read".into(),
                args: json!({"path": "missing.txt"}),
                status: "error".into(),
                output: "file not found".into(),
                duration_ms: Some(2),
            },
        ];
        let error = build_transcript(&error_entries, 140, true, &HashMap::new(), false);
        let error_text = error
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            error_text.contains("    ▸ ✗ Read file missing.txt [error]"),
            "{error_text}"
        );

        let history_entries = vec![
            Entry::User {
                text: "read".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::tool_call(
                    "hr1",
                    "read",
                    json!({"path": "docs/a.md"}),
                )],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
            Entry::ToolResult {
                tool_call_id: "hr1".into(),
                name: "read".into(),
                content: "read docs/a.md contents".into(),
                is_error: false,
            },
        ];
        let history = build_transcript(&history_entries, 140, true, &HashMap::new(), false);
        let history_text = history
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            history_text.contains("    ▸ ✓ Read file docs/a.md [done]"),
            "{history_text}"
        );
        assert!(
            !history_text.contains("read docs/a.md contents"),
            "{history_text}"
        );
        let history_key = *history.tool_fold_lines.values().next().unwrap();
        let mut history_overrides = HashMap::new();
        history_overrides.insert(history_key, true);
        let history_expanded = build_transcript_with_tool_overrides(
            &history_entries,
            140,
            true,
            &HashMap::new(),
            &history_overrides,
            &HashMap::new(),
            false,
        );
        let history_expanded_text = history_expanded
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            history_expanded_text
                .lines()
                .any(|line| line.starts_with("      ⚙ read(")),
            "{history_expanded_text}"
        );
        assert!(
            history_expanded_text.contains("read docs/a.md contents"),
            "{history_expanded_text}"
        );
    }

    #[test]
    fn zero_ms_file_tool_duration_renders_less_than_one_ms() {
        let entries = vec![
            Entry::User {
                text: "write".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::tool_call(
                    "w1",
                    "write",
                    json!({"path": "a.txt", "content": "x"}),
                )],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
            Entry::Tool {
                id: "w1".into(),
                name: "write".into(),
                args: json!({"path": "a.txt", "content": "x"}),
                status: "done".into(),
                output: "wrote".into(),
                duration_ms: Some(0),
            },
        ];
        let built = build_transcript(&entries, 140, true, &HashMap::new(), false);
        let text = built
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("    ▸ ✓ Write file a.txt [done (<1ms)]"),
            "{text}"
        );
        assert!(!text.contains("[done (0ms)]"), "{text}");
    }

    #[test]
    fn markdown_tables_render_with_aligned_boxes_and_fit_width() {
        let md = "| # | 项目 | 任务 |\n|---|:---|---:|\n| 1 | SD-WAN | 测试 **粗体** |\n| 2 | NISG9000 | `code` |";
        let lines = render_markdown_lines(md, 80, GREEN);
        let texts: Vec<String> = lines.iter().map(|l| l.plain_text()).collect();
        let all = texts.join("\n");
        assert!(all.contains("┌"));
        assert!(all.contains("├"));
        assert!(all.contains("└"));
        assert!(all.contains("SD-WAN"));
        assert!(all.contains("粗体"));
        assert!(all.contains("code"));
        assert!(!all.contains("|---|"));
        assert!(!all.contains("**"));
        assert!(display_width(texts.first().unwrap()) <= 80);
        // All table rows have the same display width (CJK cells included).
        let table_widths: Vec<usize> = texts
            .iter()
            .filter(|t| t.contains('│') || t.contains('┌') || t.contains('└') || t.contains('├'))
            .map(|t| display_width(t))
            .collect();
        assert!(table_widths.len() >= 5);
        assert!(table_widths.iter().all(|w| *w == table_widths[0]));
        // Header row is bold.
        assert!(lines.iter().any(|l| {
            l.segments
                .iter()
                .any(|(t, s)| t.contains("项目") && s.contains(BOLD))
        }));
        // Right-aligned column pads numbers to the right.
        let body_row = lines
            .iter()
            .find(|l| l.plain_text().contains("SD-WAN"))
            .unwrap()
            .plain_text();
        assert!(body_row.contains("1 │"));
    }

    #[test]
    fn markdown_table_cells_wrap_instead_of_truncating() {
        let long_word = "longcellcontentthatwrapswithouttruncationvalue";
        let md = format!(
            "| Name | Notes |\n|---|---|\n| alpha | {long_word} |\n| 中文 | 中文表格单元格内容需要自动换行显示 |"
        );
        let lines = render_markdown_lines(&md, 46, GREEN);
        let texts: Vec<String> = lines.iter().map(|line| line.plain_text()).collect();
        let all = texts.join("\n");
        assert!(!all.contains('…'), "table must not truncate cells: {all}");
        assert!(all.contains("longcell"), "{all}");
        assert!(all.contains("runcationvalue"), "{all}");
        assert!(all.contains("中文表格"), "{all}");
        assert!(all.contains("自动换行显"), "{all}");
        assert!(all.contains("示"), "{all}");
        let table_rows: Vec<&String> = texts.iter().filter(|line| line.contains('│')).collect();
        assert!(
            table_rows.len() >= 5,
            "long cells should add wrapped row lines: {all}"
        );
        let width0 = display_width(table_rows[0]);
        assert!(width0 <= 46, "table overflow: width {width0}: {all}");
        assert!(
            table_rows.iter().all(|line| display_width(line) == width0),
            "wrapped table rows must stay aligned: {all}"
        );

        let narrow = "| A | B | C |\n|---|---|---|\n| one | two | three |";
        let narrow_lines = render_markdown_lines(narrow, 15, GREEN);
        let narrow_text: String = narrow_lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            narrow_text.contains("A | B | C") && narrow_text.contains("one | two |"),
            "narrow fallback should keep plain rows: {narrow_text}"
        );
        assert!(narrow_text.contains("hree"), "{narrow_text}");
        assert!(!narrow_text.contains('│'), "{narrow_text}");
        assert!(
            narrow_lines
                .iter()
                .all(|line| display_width(&line.plain_text()) <= 15)
        );
    }

    #[test]
    fn modified_file_count_ignores_partial_and_failed_calls_and_dedupes_paths() {
        let partial = vec![
            Entry::User {
                text: "改文件".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::tool_call(
                    "w1",
                    "write",
                    Value::String("{\"path\":\"a.tx".into()),
                )],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: true,
                tokens: 0,
            },
        ];
        let built = build_transcript_with_tool_overrides(
            &partial,
            100,
            false,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            true,
        );
        let text: String = built
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("0 files modified"), "{text}");
        assert!(!text.contains("1 file modified"), "{text}");
        assert!(!text.contains("unknown"), "{text}");

        let entries = vec![
            Entry::User {
                text: "改多个".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![
                    ContentBlock::tool_call("c1", "write", json!({"path": "./a.txt"})),
                    ContentBlock::tool_call("c2", "edit", json!({"path": "a.txt"})),
                    ContentBlock::tool_call("c3", "edit", json!({"path": "bad.txt"})),
                    ContentBlock::tool_call("c4", "edit", json!({"path": "b.txt"})),
                    ContentBlock::tool_call("c5", "edit", json!({"path": "c.txt"})),
                ],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 10,
            },
            Entry::Tool {
                id: "c1".into(),
                name: "write".into(),
                args: json!({"path": "./a.txt"}),
                status: "done".into(),
                output: "ok".into(),
                duration_ms: Some(1),
            },
            Entry::Tool {
                id: "c2".into(),
                name: "edit".into(),
                args: Value::String("{\"path\":\"a.txt\"}".into()),
                status: "done".into(),
                output: "ok".into(),
                duration_ms: Some(1),
            },
            Entry::Tool {
                id: "c3".into(),
                name: "edit".into(),
                args: json!({"path": "bad.txt"}),
                status: "error".into(),
                output: "failed".into(),
                duration_ms: Some(1),
            },
            Entry::ToolResult {
                tool_call_id: "c4".into(),
                name: "edit".into(),
                content: "ok".into(),
                is_error: false,
            },
            Entry::ToolResult {
                tool_call_id: "c5".into(),
                name: "edit".into(),
                content: "failed".into(),
                is_error: true,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::text("完成")],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
        ];
        let built = build_transcript(&entries, 120, false, &HashMap::new(), false);
        let text: String = built
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("✎ 2 files modified"), "{text}");
        assert!(!text.contains("3 files modified"), "{text}");
        assert!(!text.contains("unknown"), "{text}");
    }

    #[test]
    fn phases_are_separate_folds_with_text_below_each_fold() {
        let call1 = ContentBlock::tool_call(
            "mcp1",
            "mcp__srv__echo",
            serde_json::json!({"message": "one"}),
        );
        let call2 =
            ContentBlock::tool_call("bash1", "bash", serde_json::json!({"command": "echo hi"}));
        let entries = vec![
            Entry::User {
                text: "go".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::thinking("think one"), call1],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 10,
            },
            Entry::Tool {
                id: "mcp1".into(),
                name: "mcp__srv__echo".into(),
                args: serde_json::json!({"message": "one"}),
                status: "done".into(),
                output: "mcp output one".into(),
                duration_ms: Some(1),
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::text("First user text")],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::thinking("think two"), call2],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 7,
            },
            Entry::Tool {
                id: "bash1".into(),
                name: "bash".into(),
                args: serde_json::json!({"command": "echo hi"}),
                status: "done".into(),
                output: "hi".into(),
                duration_ms: Some(1),
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::text("Second user text")],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 8,
            },
        ];
        let built = build_transcript(&entries, 120, false, &HashMap::new(), false);
        let collapsed: Vec<String> = built.lines.iter().map(|l| l.plain_text()).collect();
        let all = collapsed.join("\n");
        let p1 = collapsed
            .iter()
            .position(|t| t.contains("1 MCP request") && t.contains("15 tokens"))
            .unwrap();
        let first_text = collapsed
            .iter()
            .position(|t| t.contains("First user text"))
            .unwrap();
        let p2 = collapsed
            .iter()
            .position(|t| t.contains("1 command") && t.contains("15 tokens"))
            .unwrap();
        let second_text = collapsed
            .iter()
            .position(|t| t.contains("Second user text"))
            .unwrap();
        assert!(
            p1 < first_text && first_text < p2 && p2 < second_text,
            "{collapsed:?}"
        );
        // No overlapping stats: block 1 has MCP, block 2 has bash.
        assert!(!collapsed[p1].contains("1 command"));
        assert!(!collapsed[p2].contains("1 MCP request"));
        assert!(!all.contains("think one"));
        assert!(!all.contains("mcp output one"));
        assert!(!all.contains("think two"));
        // Both summary rows are mapped to distinct fold blocks and clickable.
        assert_eq!(built.fold_lines.get(&p1), Some(&0));
        assert_eq!(built.fold_lines.get(&p2), Some(&1));
        assert_eq!(built.fold_lines.len(), 2);

        // Expanding only block 0 shows its private details, block 1 stays collapsed.
        let mut overrides = HashMap::new();
        overrides.insert(0usize, true);
        let built_one = build_transcript_expanded_tools(&entries, 120, false, &overrides, false);
        let one_text = built_one
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(one_text.contains("think one"));
        assert!(one_text.contains("mcp output one"));
        assert!(!one_text.contains("think two"));
        assert!(!one_text.contains("echo hi"));
        assert!(one_text.contains("▾"));
        assert!(one_text.contains("▸"));

        // Global expanded with per-block override collapses only block 1.
        let mut overrides = HashMap::new();
        overrides.insert(1usize, false);
        let built_two = build_transcript_expanded_tools(&entries, 120, true, &overrides, false);
        let two_text = built_two
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(two_text.contains("think one"));
        assert!(!two_text.contains("think two"));
        assert!(!two_text.contains("echo hi"));
        assert!(two_text.contains("mcp output one"));
    }

    #[test]
    fn collapsed_streaming_fold_does_not_show_bare_ellipsis_line() {
        let entries = vec![
            Entry::User {
                text: "hi".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::thinking("thinking...")],
                stop_reason: StopReason::Pending,
                error_message: None,
                streaming: true,
                tokens: 0,
            },
        ];
        let built = build_transcript(&entries, 100, false, &HashMap::new(), false);
        let text = built
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!text.contains("files modified"), "{text}");
        assert!(text.contains("◌ 1 thinking block"), "{text}");
        assert!(!text.lines().any(|l| l.trim() == "…"));
        assert_eq!(built.activity_status, Some(ActivityKind::Thinking));
        assert!(!text.contains("Thinking") || text.contains("▸ ◌ Thinking"));
        let expanded = build_transcript(&entries, 100, true, &HashMap::new(), false);
        assert_eq!(expanded.activity_status, Some(ActivityKind::Thinking));
        let expanded_text = expanded
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            expanded_text.contains("  ▸ ◌ Thinking …"),
            "{expanded_text}"
        );
        assert!(!expanded_text.contains("thinking..."), "{expanded_text}");
    }

    #[test]
    fn prompt_delivery_maps_enter_to_steer_and_alt_enter_to_queue() {
        assert_eq!(prompt_delivery_for(false, false), PromptDelivery::Normal);
        assert_eq!(prompt_delivery_for(false, true), PromptDelivery::Normal);
        assert_eq!(prompt_delivery_for(true, false), PromptDelivery::Steer);
        assert_eq!(prompt_delivery_for(true, true), PromptDelivery::Queue);
        assert_eq!(PromptDelivery::Normal.send_mode(), "auto");
        assert_eq!(PromptDelivery::Steer.send_mode(), "steer");
        assert_eq!(PromptDelivery::Queue.send_mode(), "follow_up");

        let steer = prompt_request_payload(
            "change course".into(),
            Vec::new(),
            PromptDelivery::Steer.send_mode(),
        );
        assert_eq!(steer["mode"], "steer");
        assert!(steer.get("streamingBehavior").is_none());
        let queue = prompt_request_payload(
            "later".into(),
            Vec::new(),
            PromptDelivery::Queue.send_mode(),
        );
        assert_eq!(queue["mode"], "follow_up");
        let normal = prompt_request_payload(
            "hello".into(),
            Vec::new(),
            PromptDelivery::Normal.send_mode(),
        );
        assert_eq!(normal["mode"], "auto");
        assert!(normal.get("streamingBehavior").is_none());
    }

    #[test]
    fn footer_stays_stable_after_block_actions() {
        let idle = footer_text(false);
        let streaming = footer_text(true);
        assert!(idle.contains("Enter send"));
        assert!(idle.contains("Ctrl+J newline"));
        assert!(streaming.contains("Ctrl+J newline"));
        assert!(idle.contains("Ctrl+O details"));
        assert!(idle.contains("Ctrl+Q quit"));
        assert!(!idle.contains("Esc abort"));
        assert!(streaming.contains("Enter steer"));
        assert!(streaming.contains("Ctrl+E queue"));
        assert!(!streaming.contains("Ctrl+Enter queue"));
        assert!(!streaming.contains("Alt+Enter"));
        assert!(streaming.contains("Esc abort"));
        assert!(streaming.contains("Ctrl+C abort"));
        assert!(!streaming.contains("follow-up"));
        assert!(!idle.contains("follow-up"));
        assert!(!idle.contains("Fold block"));
        assert!(!streaming.contains("Fold block"));
        assert!(!idle.contains("Session renamed"));
    }

    #[test]
    fn blank_lines_pad_fold_thinking_text_and_generated_marker() {
        let entries = vec![
            Entry::User {
                text: "question".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![
                    ContentBlock::thinking("purple thought"),
                    ContentBlock::text("answer body"),
                ],
                stop_reason: StopReason::Pending,
                error_message: None,
                streaming: true,
                tokens: 12,
            },
        ];
        let collapsed = build_transcript(&entries, 120, false, &HashMap::new(), false).lines;
        let c: Vec<String> = collapsed.iter().map(|l| l.plain_text()).collect();
        let sum = c
            .iter()
            .position(|t| t.contains("1 thinking block"))
            .unwrap();
        let ans = c.iter().position(|t| t.contains("answer body")).unwrap();
        assert!(
            c[sum + 1].trim().is_empty(),
            "blank after fold block: {c:?}"
        );
        assert!(ans > sum + 1);
        assert!(c[ans + 1].trim().is_empty(), "blank after phase: {c:?}");
        // Activity state is reported separately for the fixed footer, never a
        // scrollable transcript line.
        assert_eq!(
            build_transcript(&entries, 120, false, &HashMap::new(), false).activity_status,
            Some(ActivityKind::GeneratingResponse)
        );
        assert!(!c.iter().any(|line| line.contains("Generating response")));

        let mut overrides = HashMap::new();
        overrides.insert(0usize, true);
        let mut thinking_overrides = HashMap::new();
        thinking_overrides.insert(0usize, true);
        let expanded = build_transcript_with_tool_overrides(
            &entries,
            120,
            false,
            &overrides,
            &HashMap::new(),
            &thinking_overrides,
            false,
        )
        .lines;
        let e: Vec<String> = expanded.iter().map(|l| l.plain_text()).collect();
        let sum = e
            .iter()
            .position(|t| t.contains("1 thinking block"))
            .unwrap();
        let think = e.iter().position(|t| t.contains("purple thought")).unwrap();
        let think_summary = e.iter().position(|t| t.contains("▾ ◌ Thinking")).unwrap();
        let ans = e.iter().position(|t| t.contains("answer body")).unwrap();
        assert!(
            e[think_summary - 1].trim().is_empty(),
            "blank before thinking fold: {e:?}"
        );
        assert!(
            e[think - 1].contains("▾ ◌ Thinking"),
            "thinking body directly under summary: {e:?}"
        );
        assert!(
            e[think + 1].trim().is_empty(),
            "blank after thinking: {e:?}"
        );
        assert!(e[sum + 1].trim().is_empty());
        assert!(ans > think + 1);
    }

    #[test]
    fn waiting_for_model_placeholder_at_submit_and_empty_stream() {
        let user_entry = vec![Entry::User {
            text: "hello".into(),
            image_count: 0,
        }];
        let waiting = build_transcript(&user_entry, 100, false, &HashMap::new(), true);
        let waiting_text: String = waiting
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(waiting.activity_status, Some(ActivityKind::WaitingForModel));
        assert!(!waiting_text.contains("Waiting for model"));
        assert!(waiting_text.contains("> hello"));
        // Not shown when idle (e.g. old historical session ending with a user message).
        let idle = build_transcript(&user_entry, 100, false, &HashMap::new(), false);
        assert_eq!(idle.activity_status, None);

        // Empty streaming assistant message (HTTP response arrived, no token yet).
        let entries = vec![
            Entry::User {
                text: "hello".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![],
                stop_reason: StopReason::Pending,
                error_message: None,
                streaming: true,
                tokens: 0,
            },
        ];
        let built = build_transcript(&entries, 100, false, &HashMap::new(), true);
        let text: String = built
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(built.activity_status, Some(ActivityKind::WaitingForModel));
        assert!(!text.contains("Waiting for model"));
        assert!(!text.contains("Generating response"));
        // Once content starts streaming the placeholder switches to the specific stage.
        let entries2 = vec![
            Entry::User {
                text: "hello".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::thinking("hmm")],
                stop_reason: StopReason::Pending,
                error_message: None,
                streaming: true,
                tokens: 0,
            },
        ];
        let built2 = build_transcript(&entries2, 100, false, &HashMap::new(), true);
        assert_eq!(built2.activity_status, Some(ActivityKind::Thinking));
    }

    #[test]
    fn expanded_details_follow_timeline_order_across_thinking_and_tools() {
        let entries = vec![
            Entry::User {
                text: "go".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![
                    ContentBlock::thinking("first thought"),
                    ContentBlock::tool_call(
                        "c1",
                        "bash",
                        serde_json::json!({"command": "echo one"}),
                    ),
                ],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 10,
            },
            Entry::Tool {
                id: "c1".into(),
                name: "bash".into(),
                args: serde_json::json!({"command": "echo one"}),
                status: "done".into(),
                output: "one".into(),
                duration_ms: Some(1),
            },
            Entry::Assistant {
                blocks: vec![
                    ContentBlock::thinking("second thought"),
                    ContentBlock::tool_call("c2", "mcp__srv__call", serde_json::json!({})),
                ],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 10,
            },
            Entry::Tool {
                id: "c2".into(),
                name: "mcp__srv__call".into(),
                args: serde_json::json!({}),
                status: "done".into(),
                output: "two".into(),
                duration_ms: Some(1),
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::text("final answer")],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 10,
            },
        ];
        let built = build_transcript_expanded_tools(&entries, 160, true, &HashMap::new(), false);
        let lines: Vec<String> = built.lines.iter().map(|l| l.plain_text()).collect();
        let find = |needle: &str| {
            lines
                .iter()
                .position(|l| l.contains(needle))
                .unwrap_or_else(|| panic!("missing {needle} in {lines:?}"))
        };
        let p_thinking1 = find("first thought");
        let p_exec1 = find("echo one");
        let p_thinking2 = find("second thought");
        let p_exec2 = find("mcp__srv__call");
        let p_text = find("final answer");
        assert!(p_thinking1 < p_exec1, "{lines:?}");
        assert!(p_exec1 < p_thinking2, "{lines:?}");
        assert!(p_thinking2 < p_exec2, "{lines:?}");
        assert!(p_exec2 < p_text, "{lines:?}");
    }

    #[test]
    fn historical_parallel_tool_calls_pair_with_results_by_tool_call_id() {
        let entries = vec![
            Entry::User {
                text: "go".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![
                    ContentBlock::tool_call(
                        "id1",
                        "mcp__gateway__call_tool",
                        serde_json::json!({"tag": "CALL_ONE"}),
                    ),
                    ContentBlock::tool_call(
                        "id2",
                        "mcp__gateway__call_tool",
                        serde_json::json!({"tag": "CALL_TWO"}),
                    ),
                    ContentBlock::tool_call(
                        "id3",
                        "mcp__gateway__call_tool",
                        serde_json::json!({"tag": "CALL_THREE"}),
                    ),
                ],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 20,
            },
            Entry::ToolResult {
                tool_call_id: "id1".into(),
                name: "mcp__gateway__call_tool".into(),
                content: "ONE_RESULT".into(),
                is_error: false,
            },
            Entry::ToolResult {
                tool_call_id: "id2".into(),
                name: "mcp__gateway__call_tool".into(),
                content: "TWO_RESULT".into(),
                is_error: false,
            },
            Entry::ToolResult {
                tool_call_id: "id3".into(),
                name: "mcp__gateway__call_tool".into(),
                content: "THREE_RESULT".into(),
                is_error: false,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::text("final answer")],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 10,
            },
        ];
        let built = build_transcript_expanded_tools(&entries, 140, true, &HashMap::new(), false);
        let lines: Vec<String> = built.lines.iter().map(|l| l.plain_text()).collect();
        let find = |needle: &str| {
            lines
                .iter()
                .position(|l| l.contains(needle))
                .unwrap_or_else(|| panic!("missing {needle} in {lines:?}"))
        };
        let order = [
            find("CALL_ONE"),
            find("ONE_RESULT"),
            find("CALL_TWO"),
            find("TWO_RESULT"),
            find("CALL_THREE"),
            find("THREE_RESULT"),
            find("final answer"),
        ];
        for pair in order.windows(2) {
            assert!(pair[0] < pair[1], "out of order: {lines:?}");
        }
        // Each historical call is shown once, immediately paired with its result.
        let call_lines = lines
            .iter()
            .filter(|l| l.contains("mcp__gateway__call_tool(") && l.contains("[called]"))
            .count();
        assert_eq!(call_lines, 3, "{lines:?}");
        assert_eq!(lines.iter().filter(|l| l.contains("[called]")).count(), 3);
        let paired_result_order = lines.iter().filter(|l| l.contains("result:")).count();
        assert_eq!(paired_result_order, 3, "{lines:?}");
    }

    #[test]
    fn expanded_long_fold_pins_summary_and_keeps_top_padding() {
        let output = (0..40)
            .map(|i| format!("output line {i:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        let entries = vec![
            Entry::User {
                text: "go".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![
                    ContentBlock::thinking("sticky thought"),
                    ContentBlock::tool_call("c1", "bash", serde_json::json!({"command": "seq"})),
                ],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 10,
            },
            Entry::Tool {
                id: "c1".into(),
                name: "bash".into(),
                args: serde_json::json!({"command": "seq"}),
                status: "done".into(),
                output,
                duration_ms: Some(2),
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::text(
                    "all done\nsecond line\nthird line\nfourth line\nfifth line",
                )],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
        ];
        let built = build_transcript_expanded_tools(&entries, 80, true, &HashMap::new(), false);
        assert_eq!(built.fold_blocks.len(), 1);
        assert!(built.fold_blocks[0].expanded);
        assert!(built.lines.len() > 40);
        let transcript_h = 20;
        // At the bottom of a long expanded phase, both the outer summary and the
        // expanded child command header have scrolled above the viewport.
        let (view_start, view_end, sticky_headers) = layout_viewport(
            built.lines.len(),
            &built.fold_blocks,
            &built.child_folds,
            transcript_h,
            0,
        );
        let outer_sticky = sticky_headers
            .iter()
            .find(|header| header.kind == StickyKind::Fold(0))
            .expect("long expanded fold should pin its summary");
        assert!(outer_sticky.summary_len >= 1);
        assert!(
            sticky_headers
                .iter()
                .any(|header| matches!(header.kind, StickyKind::Tool(_))),
            "expanded child command header should pin too: {sticky_headers:?}"
        );
        // Each pinned header reserves one blank padding row plus its summary rows.
        let reserved: usize = sticky_headers.iter().map(|h| 1 + h.summary_len).sum();
        assert_eq!(view_end - view_start, transcript_h - reserved);
        assert!(view_start > built.fold_blocks[0].summary_start + built.fold_blocks[0].summary_len);
        // Scrolled to the top, the original summaries are visible, so no pin needed.
        let (top_start, _, top_sticky) = layout_viewport(
            built.lines.len(),
            &built.fold_blocks,
            &built.child_folds,
            transcript_h,
            built.lines.len(),
        );
        assert_eq!(top_start, 0);
        assert!(top_sticky.is_empty());
        // Once the fold details bottom has scrolled above the viewport, the title
        // unpins even though later phase text is still on screen.
        let content_end = built.fold_blocks[0].content_end;
        let tail = built.lines.len().saturating_sub(content_end);
        assert!(
            tail >= 4,
            "expected phase text after fold details, tail={tail}"
        );
        let short_h = 4usize;
        let scroll_at_content_end = built.lines.len() - (content_end + short_h);
        let (at_end_start, _, sticky_at_end) = layout_viewport(
            built.lines.len(),
            &built.fold_blocks,
            &built.child_folds,
            short_h,
            scroll_at_content_end,
        );
        assert_eq!(at_end_start, content_end);
        assert!(
            sticky_at_end.is_empty(),
            "fold title must unpin once its content bottom is above the viewport"
        );
        let scroll_before_end = built.lines.len() - (content_end - 1 + short_h);
        let (before_end_start, _, sticky_before_end) = layout_viewport(
            built.lines.len(),
            &built.fold_blocks,
            &built.child_folds,
            short_h,
            scroll_before_end,
        );
        let _ = before_end_start;
        assert!(
            !sticky_before_end.is_empty(),
            "fold title should remain pinned while the last content line is visible"
        );
        // Collapsed folds never pin.
        let collapsed = build_transcript(&entries, 80, false, &HashMap::new(), false);
        let (_, _, collapsed_sticky) = layout_viewport(
            collapsed.lines.len(),
            &collapsed.fold_blocks,
            &collapsed.child_folds,
            transcript_h,
            0,
        );
        assert!(collapsed_sticky.is_empty());
    }

    #[test]
    fn tool_output_block_is_indented_below_call_with_bar_prefix() {
        let entries = vec![
            Entry::User {
                text: "go".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![
                    ContentBlock::thinking("think first"),
                    ContentBlock::tool_call("c1", "bash", serde_json::json!({"command": "ls"})),
                ],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 10,
            },
            Entry::Tool {
                id: "c1".into(),
                name: "bash".into(),
                args: serde_json::json!({"command": "ls"}),
                status: "done".into(),
                output: "out line".into(),
                duration_ms: Some(1),
            },
            Entry::Assistant {
                blocks: vec![
                    ContentBlock::thinking("think second"),
                    ContentBlock::tool_call("c2", "mcp__srv__call", serde_json::json!({})),
                ],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 10,
            },
            Entry::Tool {
                id: "c2".into(),
                name: "mcp__srv__call".into(),
                args: serde_json::json!({}),
                status: "done".into(),
                output: "mcp out".into(),
                duration_ms: Some(1),
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::text("done")],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
        ];
        let built = build_transcript_expanded_tools(&entries, 100, true, &HashMap::new(), false);
        let lines: Vec<String> = built.lines.iter().map(|l| l.plain_text()).collect();
        let find = |needle: &str| {
            lines
                .iter()
                .find(|l| l.contains(needle))
                .unwrap_or_else(|| panic!("missing {needle} in {lines:?}"))
        };
        // Thinking body has a same-color dot only on its first rendered line,
        // aligned under the child fold icon; text aligns with the Thinking/bash label.
        let think_first = find("think first");
        let summary_line = find("Thinking");
        assert!(
            think_first.starts_with(&format!("{NESTED_THINKING_PREFIX}think first")),
            "{think_first:?}"
        );
        let column_of = |line: &str, needle: char| {
            line.chars()
                .take_while(|c| *c != needle)
                .map(char_display_width)
                .sum::<usize>()
        };
        assert_eq!(
            column_of(summary_line, '◌'),
            column_of(think_first, '·'),
            "thinking dot should align with the ◌ icon: summary={summary_line:?} body={think_first:?}"
        );
        assert_eq!(
            column_of(summary_line, 'T'),
            column_of(think_first, 't'),
            "thinking body text should align with Thinking label: summary={summary_line:?} body={think_first:?}"
        );
        let bash_line = find("bash(");
        assert!(
            bash_line.starts_with("      ⌘ bash("),
            "{bash_line:?}\n{lines:?}"
        );
        let mcp_line_summary = find("mcp__srv__call(");
        assert!(
            mcp_line_summary.starts_with("      ◎ mcp__srv__call("),
            "{mcp_line_summary:?}\n{lines:?}"
        );
        // Expanded command/MCP summary row is hidden.
        assert!(
            lines
                .iter()
                .all(|l| !l.contains("✓ bash(") && !l.contains("✓ mcp__srv__call(")),
            "{lines:?}"
        );
        let out_line = find("out line");
        assert!(
            out_line.starts_with(&format!("{OUTPUT_PREFIX}out line")),
            "{out_line:?}"
        );
        let mcp_line = find("mcp out");
        assert!(
            mcp_line.starts_with(&format!("{OUTPUT_PREFIX}mcp out")),
            "{mcp_line:?}"
        );
        // Historical ToolResult titles use the same icon column and body indentation.
        let result_entry = Entry::ToolResult {
            tool_call_id: String::new(),
            name: "mcp__srv__call".into(),
            content: "history result".into(),
            is_error: false,
        };
        let mut result_lines = Vec::new();
        render_entry(&result_entry, 100, true, &mut result_lines);
        let result_text: Vec<String> = result_lines.iter().map(|l| l.plain_text()).collect();
        assert!(
            result_text
                .iter()
                .any(|l| l.starts_with("      ↳ mcp__srv__call result:")),
            "{result_text:?}"
        );
        assert!(
            result_text
                .iter()
                .any(|l| l.starts_with(&format!("{OUTPUT_PREFIX}history result"))),
            "{result_text:?}"
        );
    }

    #[test]
    fn expanded_tool_and_mcp_calls_and_results_wrap_without_truncation() {
        let long_arg = format!("echo {}ARG_END", "a".repeat(90));
        let long_output = format!("OUT_START {} OUT_END", "b".repeat(110));
        let mcp_name = "mcp__very_long_server__very_long_tool_name";
        let long_mcp_output = format!("MCP_OUT_START {} MCP_OUT_END", "d".repeat(110));
        let entries = vec![
            Entry::User {
                text: "go".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::tool_call(
                    "c1",
                    "bash",
                    serde_json::json!({"command": long_arg}),
                )],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 10,
            },
            Entry::Tool {
                id: "c1".into(),
                name: "bash".into(),
                args: serde_json::json!({"command": long_arg}),
                status: "done".into(),
                output: long_output.clone(),
                duration_ms: Some(1),
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::tool_call(
                    "c2",
                    mcp_name,
                    serde_json::json!({"query": format!("{}MCP_END", "c".repeat(90))}),
                )],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 10,
            },
            Entry::Tool {
                id: "c2".into(),
                name: mcp_name.into(),
                args: serde_json::json!({"query": format!("{}MCP_END", "c".repeat(90))}),
                status: "done".into(),
                output: long_mcp_output.clone(),
                duration_ms: Some(1),
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::text("done")],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
        ];
        let width = 56;
        let built = build_transcript_expanded_tools(&entries, width, true, &HashMap::new(), false);
        for line in &built.lines {
            let text = line.plain_text();
            assert!(
                display_width(&text) <= width,
                "line overflows width {width}: {text:?}"
            );
        }
        let joined: String = built.lines.iter().map(|l| l.plain_text()).collect();
        let normalized: String = built
            .lines
            .iter()
            .map(|l| l.plain_text().trim_start().to_string())
            .collect();
        assert!(normalized.contains("ARG_END"), "{normalized}");
        assert!(normalized.contains("OUT_START"), "{normalized}");
        assert!(normalized.contains("OUT_END"), "{normalized}");
        assert!(normalized.contains("MCP_END"), "{normalized}");
        assert!(normalized.contains("MCP_OUT_START"), "{normalized}");
        assert!(normalized.contains("MCP_OUT_END"), "{normalized}");
        let non_summary: String = built
            .lines
            .iter()
            .map(|l| l.plain_text())
            .filter(|l| !l.contains("▸") && !l.contains("▾"))
            .collect();
        assert!(
            !non_summary.contains('…'),
            "expanded content should wrap, not truncate: {non_summary}"
        );
        let output_rows = built
            .lines
            .iter()
            .filter(|l| l.plain_text().starts_with(OUTPUT_PREFIX))
            .count();
        assert!(
            output_rows > 4,
            "long outputs should span multiple wrapped rows, got {output_rows}: {joined}"
        );

        // ToolResult history entries also wrap long MCP results.
        let result_entry = Entry::ToolResult {
            tool_call_id: String::new(),
            name: mcp_name.into(),
            content: format!("RESULT_START {} RESULT_END", "中文结果".repeat(30)),
            is_error: false,
        };
        let mut result_lines = Vec::new();
        render_entry(&result_entry, width, true, &mut result_lines);
        for line in &result_lines {
            let text = line.plain_text();
            assert!(display_width(&text) <= width, "result overflows: {text:?}");
        }
        let result_joined: String = result_lines
            .iter()
            .map(|l| l.plain_text().trim_start().to_string())
            .collect();
        assert!(result_joined.contains("RESULT_START"), "{result_joined:?}");
        assert!(result_joined.contains("RESULT_END"), "{result_joined:?}");
        assert!(!result_joined.contains('…'));
        assert!(!result_joined.contains('…'));
        assert!(result_lines.len() > 3);
    }

    #[test]
    fn markdown_wrap_and_tool_result_text() {
        let text = "# Heading\n\n- item\n```\ncode line\n```";
        let rendered = render_markdown_lines(text, 30, "");
        assert!(rendered.iter().any(|line| {
            line.plain_text().contains("Heading")
                && line.segments.iter().any(|(_, style)| style.contains(BOLD))
        }));
        assert!(
            rendered
                .iter()
                .any(|line| line.plain_text().contains("│ code line"))
        );
        let wrapped = wrap_text("你好世界abcdef", 8);
        assert_eq!(wrapped, vec!["你好世界", "abcdef"]);
        assert_eq!(display_width("中文输入"), 8);
        assert_eq!(clip_display("中文输入abc", 7), "中文输");
        assert_eq!(truncate_chars("中文abc", 5), "中 …");
        assert_eq!(truncate_chars("abcdef", 5), "abc …");
        assert_eq!(
            result_content_text(&serde_json::json!({"content":[{"type":"text","text":"hi"}]})),
            "hi"
        );
        assert!(
            result_content_text(&serde_json::json!({"structuredContent":{"a":1}}))
                .contains("\"a\"")
        );
    }
    #[test]
    fn sidebar_layout_helpers() {
        assert_eq!(sidebar_width_for(50), 0);
        assert_eq!(sidebar_width_for(70), 20);
        assert_eq!(sidebar_width_for(80), 24);
        assert_eq!(sidebar_width_for(120), 28);
        let viewport = build_transcript(&[], 40, false, &HashMap::new(), false);
        assert!(viewport.lines.is_empty());
    }

    #[test]
    fn layout_widths_caps_content_and_reserves_right_space() {
        let (sidebar, main) = layout_widths(180);
        assert_eq!(sidebar, 28);
        assert_eq!(main, 119);
        // Default right region (including its border column) is 32 columns.
        assert_eq!(180 - (sidebar + 1) - main, 32);

        let (sidebar, main) = layout_widths(160);
        assert_eq!(main, 99);
        assert_eq!(160 - (sidebar + 1) - main, 32);

        let (sidebar, main) = layout_widths(140);
        assert_eq!(main, 79);
        assert_eq!(140 - (sidebar + 1) - main, 32);

        let (sidebar, main) = layout_widths(120);
        assert_eq!(main, 64);
        assert_eq!(120 - (sidebar + 1) - main, 27);

        let (sidebar, main) = layout_widths(80);
        assert_eq!(sidebar, 24);
        assert_eq!(main, 54);
        assert_eq!(80 - (sidebar + 1) - main, 1);

        let (sidebar, main) = layout_widths(50);
        assert_eq!(sidebar, 0);
        assert_eq!(main, 49);
        assert_eq!(50 - main, 1);
    }
    #[test]
    fn attachment_loader_handles_images_text_and_binary() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-tui-attach-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("pic.png");
        std::fs::write(&img, [0x89u8, b'P', b'N', b'G', 0]).unwrap();
        match load_attachment(&img).unwrap() {
            LoadedAttachment::Image(image) => {
                assert_eq!(image.name, "pic.png");
                assert_eq!(image.mime_type, "image/png");
                assert!(!image.data.is_empty());
            }
            _ => panic!("expected image attachment"),
        }
        let txt = dir.join("note.txt");
        std::fs::write(&txt, "hello attachment\n").unwrap();
        match load_attachment(&txt).unwrap() {
            LoadedAttachment::Text(file) => {
                assert_eq!(file.name, "note.txt");
                assert_eq!(file.content, "hello attachment\n");
                assert!(!file.truncated);
            }
            _ => panic!("expected text attachment"),
        }
        let bin = dir.join("data.bin");
        std::fs::write(&bin, [0u8, 1, 2, 3]).unwrap();
        assert!(load_attachment(&bin).is_err());
        assert!(load_attachment(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn apply_commands_data_labels_skills_with_tag_and_skips_duplicate_template() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.apply_commands_data(&serde_json::json!({
            "commands": [
                {"name": "ponytail-audit", "description": "Skill desc", "source": "skill"},
                {"name": "ponytail-audit", "description": "Template desc", "source": "prompt"},
            ]
        }));
        let items: Vec<_> = app
            .command_items
            .iter()
            .filter(|item| item.value == "ponytail-audit")
            .collect();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "ponytail-audit [skill]");
        assert_eq!(items[0].description, "Skill desc");
    }

    #[test]
    fn autocomplete_filters_commands_and_files() {
        let commands = builtin_commands();
        let matches = filter_command_items(&commands, "mod");
        let names: Vec<&str> = matches.iter().map(|i| i.value.as_str()).collect();
        assert!(names.contains(&"model"), "{names:?}");
        assert!(names.contains(&"models"), "{names:?}");
        assert_eq!(filter_command_items(&commands, "help")[0].value, "help");
        let dirs = vec!["src".to_string(), "src/nested".to_string()];
        let files = vec!["src/main.rs".to_string(), "README.md".to_string()];
        let found = filter_file_items(&dirs, &files, "main", true);
        assert_eq!(found[0].value, "src/main.rs");
        let path_matches = filter_file_items(&dirs, &files, "src/", false);
        assert!(
            path_matches.iter().any(|i| i.value == "src/main.rs"),
            "{:?}",
            path_matches.iter().map(|i| &i.value).collect::<Vec<_>>()
        );
        let dir_matches = filter_file_items(&dirs, &files, "nested", true);
        assert_eq!(dir_matches[0].value, "src/nested/");
        assert!(dir_matches[0].is_dir);
    }
    #[test]
    fn phase_status_icons_follow_activity() {
        assert_eq!(tool_activity_kind("bash"), ActivityKind::CallingCommand);
        assert_eq!(ActivityKind::CallingCommand.icon(), "💻");
        assert_eq!(ActivityKind::CallingCommand.label(), "Calling command");
        assert_eq!(
            tool_activity_kind("mcp__github__search"),
            ActivityKind::CallingMcpRequest
        );
        assert_eq!(ActivityKind::CallingMcpRequest.icon(), "🔌");
        assert_eq!(tool_activity_kind("edit"), ActivityKind::CallingFileEdit);
        assert_eq!(ActivityKind::CallingFileEdit.icon(), "📝");
        assert_eq!(ActivityKind::CallingFileEdit.label(), "Calling file edit");
        assert_eq!(tool_activity_kind("read"), ActivityKind::CallingTool);
        assert_eq!(ActivityKind::CallingTool.icon(), "⚙");
        assert_eq!(ActivityKind::CallingTool.label(), "Calling tool");
        assert_eq!(ActivityKind::WaitingForModel.icon(), "⏳");
        assert_eq!(ActivityKind::WaitingForModel.label(), "Waiting for model");
        assert_eq!(ActivityKind::Thinking.icon(), "🤔");
        assert_eq!(ActivityKind::Thinking.label(), "Thinking");
        assert_eq!(ActivityKind::GeneratingResponse.icon(), "💬");
        assert_eq!(
            ActivityKind::GeneratingResponse.label(),
            "Generating response"
        );
        assert_eq!(ActivityKind::Idle.icon(), "💤");
        assert_eq!(ActivityKind::Idle.label(), "Idle");
        assert!(!ActivityKind::Idle.is_active());
        assert!(ActivityKind::Thinking.is_active());
    }

    #[test]
    fn command_and_mcp_outputs_fold_by_default_and_long_command_folds_with_output() {
        let long_cmd = format!("echo start {} end-marker", "x".repeat(120));
        let entries = vec![
            Entry::User {
                text: "run it".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![
                    ContentBlock::tool_call("c1", "bash", json!({"command": long_cmd})),
                    ContentBlock::tool_call("c2", "mcp__srv__search", json!({"query": "abc"})),
                ],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 20,
            },
            Entry::Tool {
                id: "c1".into(),
                name: "bash".into(),
                args: json!({"command": long_cmd}),
                status: "done".into(),
                output: "secret-command-output".into(),
                duration_ms: Some(12),
            },
            Entry::ToolResult {
                tool_call_id: "c1".into(),
                name: "bash".into(),
                content: "secret-command-output".into(),
                is_error: false,
            },
            Entry::Tool {
                id: "c2".into(),
                name: "mcp__srv__search".into(),
                args: json!({"query": "abc"}),
                status: "done".into(),
                output: "secret-mcp-output".into(),
                duration_ms: Some(5),
            },
        ];
        let built = build_transcript_with_tool_overrides(
            &entries,
            80,
            true,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            false,
        );
        let text: String = built
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("  ▸ ✓ bash("), "{text}");
        assert!(text.contains("  ▸ ✓ mcp__srv__search("), "{text}");
        assert!(text.contains("1 line output"), "{text}");
        assert!(!text.contains("secret-command-output"), "{text}");
        assert!(!text.contains("secret-mcp-output"), "{text}");
        assert!(
            !text.contains("end-marker"),
            "long command should be folded: {text}"
        );
        let bash_key = built
            .tool_fold_lines
            .iter()
            .find_map(|(line_idx, key)| {
                built
                    .lines
                    .get(*line_idx)
                    .filter(|line| line.plain_text().contains("bash"))
                    .map(|_| *key)
            })
            .expect("bash fold line");
        let mut overrides = HashMap::new();
        overrides.insert(bash_key, true);
        let expanded = build_transcript_with_tool_overrides(
            &entries,
            80,
            true,
            &HashMap::new(),
            &overrides,
            &HashMap::new(),
            false,
        );
        let expanded_text: String = expanded
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            expanded_text.contains("secret-command-output"),
            "{expanded_text}"
        );
        let compact: String = expanded_text
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        assert!(compact.contains("end-marker"), "{expanded_text}");
    }

    #[test]
    fn context_usage_formats_header_and_detail() {
        let stats = json!({
            "contextUsage": {"tokens": 12345, "contextWindow": 128000, "percent": 10.0}
        });
        let usage = ContextUsage::from_stats(&stats).unwrap();
        assert_eq!(usage.header_label().as_deref(), Some("ctx 10% 12.3k/128k"));
        assert_eq!(usage.compact_label().as_deref(), Some("ctx 10%"));
        let detail = usage.detail_text();
        assert!(detail.contains("12.3k / 128k tokens (10%)"), "{detail}");
        assert!(detail.contains("Remaining: ~115.7k tokens"), "{detail}");

        let unknown_window = ContextUsage::from_stats(&json!({
            "contextUsage": {"tokens": 900, "contextWindow": 0, "percent": 0.0}
        }))
        .unwrap();
        assert_eq!(
            unknown_window.header_label().as_deref(),
            Some("ctx 900 tokens")
        );
        assert_eq!(
            unknown_window.compact_label().as_deref(),
            Some("ctx 900 tokens")
        );
        assert!(ContextUsage::from_stats(&json!({})).is_none());
        assert_eq!(ContextUsage::default().header_label(), None);
    }

    #[test]
    fn text_selection_extracts_plain_text_and_handles_cjk() {
        let frame = vec![
            "\x1b[7m  dipi 0.1.0 header\x1b[0m".to_string(),
            "  \x1b[1m●\x1b[0m hello 世界 world   ".to_string(),
            "  second line".to_string(),
            "  footer".to_string(),
        ];
        let selection = TextSelection {
            anchor: ScreenPos { row: 2, col: 5 },
            focus: ScreenPos { row: 3, col: 13 },
            finished: false,
            min_col: 1,
            max_col: 100,
        };
        let (start, end) = selection.normalized();
        assert_eq!(start, ScreenPos { row: 2, col: 5 });
        assert_eq!(end, ScreenPos { row: 3, col: 13 });
        let text = extract_selected_text(&frame, &selection);
        assert_eq!(text, "hello 世界 world\n  second line");
        let reverse = TextSelection {
            anchor: ScreenPos { row: 3, col: 13 },
            focus: ScreenPos { row: 2, col: 5 },
            finished: true,
            min_col: 1,
            max_col: 100,
        };
        assert_eq!(extract_selected_text(&frame, &reverse), text);
        // Partial selection of a double-width CJK character includes it whole.
        let cjk = TextSelection {
            anchor: ScreenPos { row: 2, col: 11 },
            focus: ScreenPos { row: 2, col: 11 },
            finished: false,
            min_col: 1,
            max_col: 100,
        };
        assert_eq!(extract_selected_text(&frame, &cjk), "世");
    }

    #[test]
    fn restored_live_phase_shows_summary_and_activity_status() {
        let entries = vec![
            Entry::User {
                text: "run".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::tool_call(
                    "c1",
                    "bash",
                    serde_json::json!({"command": "sleep 2"}),
                )],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: true,
                tokens: 0,
            },
        ];
        let built = build_transcript_with_tool_overrides(
            &entries,
            100,
            false,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            true,
        );
        let text: String = built
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!text.contains("files modified"), "{text}");
        assert!(text.contains("⌘ 1 command"), "{text}");
        assert_eq!(built.activity_status, Some(ActivityKind::CallingCommand));
        assert!(!text.contains("Calling command"));

        let mut with_running_tool = entries;
        with_running_tool[1] = Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "c1",
                "bash",
                serde_json::json!({"command": "sleep 2"}),
            )],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 17,
        };
        with_running_tool.push(Entry::Tool {
            id: "c1".into(),
            name: "bash".into(),
            args: serde_json::json!({"command": "sleep 2"}),
            status: "running".into(),
            output: String::new(),
            duration_ms: None,
        });
        let built = build_transcript_with_tool_overrides(
            &with_running_tool,
            100,
            false,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            true,
        );
        let text: String = built
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!text.contains("files modified"), "{text}");
        assert_eq!(built.activity_status, Some(ActivityKind::CallingCommand));
        assert!(!text.contains("Executing command"));
    }

    #[test]
    fn cwd_display_shortens_home_and_keeps_other_paths() {
        assert_eq!(
            shorten_cwd_with_home("/home/u/proj", Some("/home/u")),
            "~/proj"
        );
        assert_eq!(shorten_cwd_with_home("/home/u", Some("/home/u/")), "~");
        assert_eq!(
            shorten_cwd_with_home("/tmp/proj", Some("/home/u")),
            "/tmp/proj"
        );
        assert_eq!(
            shorten_cwd_with_home("/home/other", Some("/home/u")),
            "/home/other"
        );
        assert_eq!(shorten_cwd_with_home("/tmp/proj", None), "/tmp/proj");
    }

    #[test]
    fn editor_history_cycles_and_restores_draft() {
        let mut ed = Editor::new();
        ed.set_text("first");
        assert_eq!(ed.take(), "first");
        ed.set_text("second");
        assert_eq!(ed.take(), "second");
        assert!(ed.is_empty());
        // Up starts at the newest entry and wraps at the oldest.
        ed.history_prev();
        assert_eq!(ed.text(), "second");
        ed.history_prev();
        assert_eq!(ed.text(), "first");
        ed.history_prev();
        assert_eq!(ed.text(), "second");
        // Down past newest restores the empty draft, then becomes a no-op.
        ed.history_next();
        assert_eq!(ed.text(), "");
        assert!(ed.is_empty());
        ed.history_next();
        assert_eq!(ed.text(), "");
        // Non-empty draft is restored when moving down past newest.
        ed.set_text("draft prompt");
        ed.history_prev();
        assert_eq!(ed.text(), "second");
        ed.history_prev();
        assert_eq!(ed.text(), "first");
        ed.history_next();
        assert_eq!(ed.text(), "second");
        ed.history_next();
        assert_eq!(ed.text(), "draft prompt");
        assert_eq!(ed.history_pos, None);
        // Multiline input moves vertically first; history only at the top line.
        ed.clear();
        ed.set_text("line1\nline2");
        assert_eq!(ed.row, 1);
        ed.arrow_up();
        assert_eq!((ed.row, ed.text()), (0, "line1\nline2".to_string()));
        ed.arrow_up();
        assert_eq!(ed.text(), "second");
        ed.arrow_down();
        assert_eq!(ed.text(), "line1\nline2");
        ed.set_text("third");
        assert_eq!(ed.take(), "third");
        assert_eq!(ed.history.len(), 3);
        assert_eq!(ed.history_pos, None);
    }

    #[test]
    fn selection_is_confined_to_sidebar_or_main_pane() {
        assert_eq!(selection_pane_bounds(5, 120), (1, 28));
        assert_eq!(selection_pane_bounds(29, 120), (30, 92));
        assert_eq!(selection_pane_bounds(35, 120), (30, 92));
        assert_eq!(selection_pane_bounds(5, 50), (1, 48));
        let sidebar = format!("{:<28}", "  session one");
        let frame = vec![
            format!("{sidebar}│main text here 中文"),
            format!("{:<28}│main second line", "  session two"),
        ];
        let sidebar_sel = TextSelection {
            anchor: ScreenPos { row: 1, col: 3 },
            focus: ScreenPos { row: 2, col: 27 },
            finished: false,
            min_col: 1,
            max_col: 28,
        };
        let sidebar_text = extract_selected_text(&frame, &sidebar_sel);
        assert_eq!(sidebar_text, "session one\n  session two");
        assert!(!sidebar_text.contains('│'));
        assert!(!sidebar_text.contains("main"));
        let main_sel = TextSelection {
            anchor: ScreenPos { row: 1, col: 30 },
            focus: ScreenPos { row: 2, col: 33 },
            finished: false,
            min_col: 30,
            max_col: 80,
        };
        let main_text = extract_selected_text(&frame, &main_sel);
        assert_eq!(main_text, "main text here 中文\nmain");
        assert!(!main_text.contains('│'));
        assert!(!main_text.contains("session"));
    }

    #[test]
    fn autocomplete_overlay_geometry_does_not_shrink_transcript() {
        let (visible, offset) = autocomplete_overlay_geometry(20, 30);
        assert_eq!(visible, AUTOCOMPLETE_MAX_ROWS);
        assert_eq!(offset + visible, 20);
        assert_eq!(autocomplete_overlay_geometry(20, 3), (3, 17));
        assert_eq!(autocomplete_overlay_geometry(5, 30), (5, 0));
        assert_eq!(autocomplete_overlay_geometry(20, 0), (0, 20));
    }

    #[test]
    fn selection_highlight_preserves_plain_text_and_restores_style() {
        let line = "\x1b[31mred\x1b[0m plain \x1b[1mbold\x1b[0m";
        let highlighted = highlight_ansi_range(line, 2, 8);
        assert_eq!(strip_ansi_sequences(&highlighted), "red plain bold");
        assert!(highlighted.contains(SELECT_STYLE), "{highlighted}");
        assert!(highlighted.contains("\x1b[31m"), "{highlighted}");
        assert!(highlighted.contains("\x1b[1m"), "{highlighted}");
        let unselected = highlight_ansi_range(line, 100, 110);
        assert_eq!(unselected, line);
    }

    #[test]
    fn right_panel_rows_group_collapse_and_scroll() {
        let skills = vec![
            ActiveSkillInfo {
                name: "alpha".into(),
                description: "first".into(),
            },
            ActiveSkillInfo {
                name: "中文技能".into(),
                description: "second".into(),
            },
        ];
        let mcp = vec![ActiveMcpInfo {
            name: "server".into(),
            tool_count: 2,
        }];
        let expanded = build_right_panel_rows(&skills, &mcp, false, false);
        let texts: Vec<&str> = expanded.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(texts[0], "▾ Skills (2)");
        assert!(texts.contains(&"  • alpha"));
        assert!(texts.contains(&"  • 中文技能"));
        assert!(texts.contains(&"▾ MCP (1)"));
        assert!(texts.contains(&"  • server (2 tools)"));
        let collapsed = build_right_panel_rows(&skills, &mcp, true, true);
        let texts: Vec<&str> = collapsed.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(texts, vec!["▸ Skills (2)", "", "▸ MCP (1)"]);
        let empty = build_right_panel_rows(&[], &[], false, false);
        let texts: Vec<&str> = empty.iter().map(|row| row.text.as_str()).collect();
        assert!(texts.contains(&"  (none)"));
    }

    #[test]
    fn right_panel_lines_truncate_scroll_and_keep_hit_columns() {
        let skills = vec![
            ActiveSkillInfo {
                name: "active-skill".into(),
                description: "desc".into(),
            },
            ActiveSkillInfo {
                name: "中文技能".into(),
                description: "desc".into(),
            },
        ];
        let mcp = vec![ActiveMcpInfo {
            name: "mcp-server".into(),
            tool_count: 3,
        }];
        let mut scroll = 0;
        let (lines, hits) = render_right_panel_lines(
            &skills,
            &mcp,
            false,
            false,
            &mut scroll,
            None,
            31,
            12,
            71,
            2,
        );
        assert_eq!(lines.len(), 12);
        for line in &lines {
            assert_eq!(display_width(&strip_ansi_sequences(line)), 31);
        }
        let text = lines
            .iter()
            .map(|line| strip_ansi_sequences(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("▾ Skills (2)"), "{text}");
        assert!(text.contains("• active-skill"), "{text}");
        assert!(text.contains("• 中文技能"), "{text}");
        assert!(text.contains("▾ MCP (1)"), "{text}");
        assert!(text.contains("• mcp-server (3 tools)"), "{text}");
        let (_, (group, start, end)) = hits
            .iter()
            .find(|(_, (group, _, _))| *group == RightPanelGroup::Skills)
            .unwrap();
        assert_eq!(*group, RightPanelGroup::Skills);
        assert!(*start > 71 && *end > *start);

        let (narrow, _) =
            render_right_panel_lines(&skills, &mcp, false, false, &mut scroll, None, 10, 8, 71, 2);
        for line in &narrow {
            assert_eq!(display_width(&strip_ansi_sequences(line)), 10);
        }
        let narrow_text = narrow
            .iter()
            .map(|line| strip_ansi_sequences(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(narrow_text.contains('…'), "{narrow_text}");

        let many: Vec<ActiveSkillInfo> = (1..=30)
            .map(|i| ActiveSkillInfo {
                name: format!("s{i}"),
                description: String::new(),
            })
            .collect();
        let mut scroll = 0;
        let (_, _) =
            render_right_panel_lines(&many, &[], false, false, &mut scroll, None, 20, 5, 71, 2);
        assert_eq!(scroll, 0);
        scroll = 10;
        let (scrolled, _) =
            render_right_panel_lines(&many, &[], false, false, &mut scroll, None, 20, 5, 71, 2);
        let scrolled_text = scrolled
            .iter()
            .map(|line| strip_ansi_sequences(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            scrolled_text.contains("s10") || scrolled_text.contains("s9"),
            "{scrolled_text}"
        );
        assert!(!scrolled_text.contains("Skills (30)"), "{scrolled_text}");
    }

    #[test]
    fn right_panel_renders_toggles_hovers_and_scrolls() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.current_session_id = "s1".into();
        // Fit a right panel on the default 80-col test terminal while keeping
        // the main content floor: narrow sidebar 8, right reserve 7 (panel 6).
        app.layout_prefs.sidebar_width = Some(8);
        app.layout_prefs.right_width = Some(7);
        app.active_skills = vec![ActiveSkillInfo {
            name: "active-skill".into(),
            description: "desc".into(),
        }];
        app.active_mcp = vec![ActiveMcpInfo {
            name: "mcp-server".into(),
            tool_count: 3,
        }];
        let mut out = String::new();
        app.render(&mut out);
        let (cols, rows) = terminal_size();
        let cols = cols.max(20);
        let rows = rows.max(1);
        for row in app.prev_frame.iter().skip(1).take(rows.saturating_sub(2)) {
            assert_eq!(
                display_width(&strip_ansi_sequences(row)),
                cols,
                "row width mismatch: {:?}",
                strip_ansi_sequences(row)
            );
        }
        let skills_hit = app
            .right_panel_hit_rows
            .iter()
            .find(|(_, (group, _, _))| *group == RightPanelGroup::Skills)
            .map(|(row, (_, start, end))| (*row, *start, *end))
            .expect("skills header hit");
        let (hit_y, hit_start, _hit_end) = skills_hit;
        app.update_hover(hit_start, hit_y);
        assert_eq!(app.hover_right_panel_row, Some(hit_y));
        let mut out = String::new();
        app.render(&mut out);
        assert!(
            app.prev_frame
                .get(hit_y.saturating_sub(1))
                .is_some_and(|line| line.contains("48;5;238")),
            "{:?}",
            app.prev_frame.get(hit_y.saturating_sub(1))
        );
        app.handle_key(Key::MouseDown {
            x: hit_start,
            y: hit_y,
        });
        assert!(app.right_panel_skills_collapsed);
        let mut out = String::new();
        app.render(&mut out);
        let collapsed = app
            .prev_frame
            .iter()
            .map(|line| strip_ansi_sequences(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(collapsed.contains('▸'), "{collapsed}");
        app.toggle_right_panel_group(RightPanelGroup::Skills);
        app.active_skills = (1..=40)
            .map(|i| ActiveSkillInfo {
                name: format!("skill-{i}"),
                description: String::new(),
            })
            .collect();
        app.right_panel_scroll = 0;
        app.dirty = true;
        let mut out = String::new();
        app.render(&mut out);
        let before = app.right_panel_scroll;
        app.handle_key(Key::WheelDown { x: cols, y: 3 });
        assert!(app.right_panel_scroll > before);
        app.handle_key(Key::WheelUp { x: cols, y: 3 });
        assert_eq!(app.right_panel_scroll, before);
        let (sidebar_w, main_w) = app.layout_widths(cols);
        let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
        let right_border = main_x + main_w + 1;
        for (_, start, _) in app.right_panel_hit_rows.values() {
            assert!(
                *start > right_border + 2,
                "hit start {start} vs border {right_border}"
            );
        }
    }

    #[test]
    fn code_block_copy_skips_decorations_and_joins_wrapped_lines() {
        let lines = render_markdown_lines("```rust\nlet value = 1234567890abcdef;\n```", 18, GREEN);
        assert!(lines.first().unwrap().copy_skip);
        assert!(lines.last().unwrap().copy_skip);
        let body: Vec<_> = lines.iter().filter(|line| !line.copy_skip).collect();
        assert!(body.len() >= 2, "long code line should wrap: {lines:?}");
        assert_eq!(body[0].copy_prefix_width, 4);
        assert!(body[1].copy_join_previous);
        assert!(!lines[0].plain_text().contains("let value"));
    }

    #[test]
    fn raw_selection_copy_returns_original_markdown_and_normal_copy_strips_code_decor() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.current_session_id = "s1".into();
        app.entries.push(Entry::Assistant {
            blocks: vec![ContentBlock::text(
                "**bold** paragraph\n\n```rust\nlet x = 1;\n```",
            )],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 12,
        });
        let mut out = String::new();
        app.render(&mut out);
        let (start_row, end_row) = app.transcript_screen_rows;
        let cols = 80usize;
        app.selection = Some(TextSelection {
            anchor: ScreenPos {
                row: start_row,
                col: 1,
            },
            focus: ScreenPos {
                row: end_row,
                col: cols,
            },
            finished: false,
            min_col: 1,
            max_col: cols,
        });
        let normal = app.selection_as_text().expect("normal selection");
        assert!(normal.contains("bold paragraph"), "{normal}");
        assert!(normal.contains("let x = 1;"), "{normal}");
        assert!(!normal.contains("╰─"), "{normal}");
        assert!(!normal.contains("│ let x"), "{normal}");
        let raw = app.selection_as_raw_text().expect("raw selection");
        assert!(raw.contains("**bold** paragraph"), "{raw}");
        assert!(raw.contains("```rust"), "{raw}");
        assert!(raw.contains("let x = 1;"), "{raw}");
        assert!(!raw.contains("╰─"), "{raw}");
    }

    #[test]
    fn bottom_jump_arrow_is_in_transcript_corner_and_clickable() {
        assert_eq!(bottom_button_position(0, 20, 10), Some((10, 16, 18)));
        assert_eq!(bottom_button_position(24, 40, 10), Some((10, 61, 63)));
        assert_eq!(bottom_button_position(24, 40, 0), None);
        assert_eq!(bottom_button_position(24, 40, 1), None);
        assert_eq!(bottom_button_position(0, 4, 10), None);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.current_session_id = "s1".into();
        let long_text = (1..=200)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        app.entries.push(Entry::Info {
            text: long_text,
            level: "info",
        });
        app.follow_bottom = false;
        app.scroll_pin_top = Some(0);
        let mut out = String::new();
        app.render(&mut out);
        let (cols, rows) = terminal_size();
        let (sidebar_w, main_w) = app.layout_widths(cols.max(20));
        let transcript_h = app.transcript_view_height_now(main_w, rows.max(1));
        let expected = bottom_button_position(sidebar_w, main_w, transcript_h).unwrap();
        assert_eq!(app.bottom_button_hit, Some(expected));
        assert!(out.contains('↓'), "jump arrow should render: {out:?}");
        assert!(!out.contains("Bottom (Ctrl+G)"), "{out:?}");
        // The button is a floating 3-column square inside the transcript area,
        // with padding from the right border and the bottom transcript row.
        let (jump_y, jump_start, jump_end) = expected;
        assert_eq!(jump_end - jump_start, 2);
        assert!(strip_ansi_sequences(&out).contains("[↓]"), "{out:?}");
        let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
        let scrollbar_x = main_x + main_w;
        assert!(
            app.scrollbar_hit_at(scrollbar_x, jump_y, cols.max(20), rows.max(1))
                .is_none()
                || app
                    .scrollbar_hit_at(scrollbar_x, jump_y, cols.max(20), rows.max(1))
                    .is_some()
        );
        assert!(
            app.scrollbar_hit_at(jump_end + 1, jump_y, cols.max(20), rows.max(1))
                .is_none()
        );
        app.handle_key(Key::MouseDown {
            x: jump_start + 1,
            y: jump_y,
        });
        assert!(app.follow_bottom, "clicking arrow should jump to bottom");
        let mut out2 = String::new();
        app.render(&mut out2);
        assert_eq!(app.bottom_button_hit, None);
        assert!(!out2.contains('↓'), "{out2:?}");
    }

    #[test]
    fn editor_supports_undo_redo_word_movement_line_edges_and_shift_selection() {
        let mut ed = Editor::new();
        ed.insert_str("hello world");
        assert_eq!(ed.text(), "hello world");
        ed.newline();
        ed.insert_str("你好 再见");
        assert_eq!(ed.text(), "hello world\n你好 再见");

        // Undo/redo the insertion (paste = one step), then newline, then initial text.
        assert!(ed.undo());
        assert_eq!(ed.text(), "hello world\n");
        assert!(ed.redo());
        assert_eq!(ed.text(), "hello world\n你好 再见");
        assert!(ed.undo());
        assert!(ed.undo());
        assert_eq!(ed.text(), "hello world");
        assert!(ed.undo());
        assert!(ed.is_empty());
        assert!(!ed.undo());
        assert!(ed.redo());
        assert_eq!(ed.text(), "hello world");

        // Word movement across spaces and CJK text.
        ed.set_text("alpha beta  gamma");
        ed.end();
        ed.word_left();
        assert_eq!(ed.col, 12);
        ed.word_left();
        assert_eq!(ed.col, 6);
        ed.word_right();
        assert_eq!(ed.col, 12);
        ed.home();
        assert_eq!(ed.col, 0);
        ed.end();
        assert_eq!(ed.col, ed.lines[0].len());

        ed.set_text("你好 世界 abc");
        ed.end();
        ed.word_left();
        assert_eq!(ed.col, ed.text().chars().count() - 3);
        ed.word_left();
        assert_eq!(ed.col, 3);

        // Shift selection, delete/replace, and undo restore.
        ed.set_text("abcdef");
        ed.end();
        ed.shift_left();
        ed.shift_left();
        assert_eq!(ed.selection_text().as_deref(), Some("ef"));
        ed.backspace();
        assert_eq!(ed.text(), "abcd");
        assert!(ed.undo());
        assert_eq!(ed.text(), "abcdef");
        ed.end();
        ed.shift_home();
        ed.shift_end();
        assert!(ed.selection_text().is_none());
        ed.shift_left();
        ed.shift_left();
        ed.shift_left();
        assert_eq!(ed.selection_text().as_deref(), Some("def"));
        ed.insert_char('X');
        assert_eq!(ed.text(), "abcX");
        assert!(ed.selection_range().is_none());
        assert!(ed.undo());
        assert_eq!(ed.text(), "abcdef");
    }

    #[test]
    fn terminal_capabilities_degrade_colors_sync_output_mouse_paste_and_osc52() {
        // Setup/teardown sequences only enable supported terminal modes.
        let full = TerminalCapabilities::full();
        let setup = terminal_setup_sequence(full);
        assert!(setup.contains("?2004h") && setup.contains("?1000h") && setup.contains("?1006h"));
        let reduced = TerminalCapabilities {
            color_depth: ColorDepth::Mono,
            synchronized_output: false,
            bracketed_paste: false,
            mouse: false,
            osc52: false,
            osc8: false,
        };
        let setup_reduced = terminal_setup_sequence(reduced);
        assert!(setup_reduced.contains("?1049h") && setup_reduced.contains("?25l"));
        assert!(!setup_reduced.contains("?2004h"));
        assert!(!setup_reduced.contains("?1000h"));
        let teardown = terminal_teardown_sequence(full);
        assert!(teardown.contains("?2004l") && teardown.contains("?1000l"));
        let teardown_reduced = terminal_teardown_sequence(reduced);
        assert!(!teardown_reduced.contains("?2004l"));
        assert!(!teardown_reduced.contains("?1000l"));

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.current_session_id = "s".into();
        let mut full_out = String::new();
        app.render(&mut full_out);
        assert!(
            full_out.contains("\x1b[?2026h"),
            "full caps should sync output"
        );
        assert!(
            app.prev_frame.iter().any(|line| line.contains(";5;")),
            "full caps should keep 256-color styles"
        );

        // Monochrome + no synchronized output: colors stripped, no sync escapes.
        app.terminal_caps = reduced;
        let mut mono_out = String::new();
        app.render(&mut mono_out);
        assert!(!mono_out.contains("?2026h") && !mono_out.contains("?2026l"));
        assert!(
            app.prev_frame.iter().all(|line| !line.contains(";5;")
                && !line.contains("\x1b[38;")
                && !line.contains("\x1b[48;")),
            "{:?}",
            app.prev_frame
        );
        assert!(
            app.prev_frame
                .iter()
                .any(|line| strip_ansi_sequences(line).contains("dipi ")),
            "{:?}",
            app.prev_frame
        );

        // ANSI16 maps 256/truecolor SGR to basic colors.
        app.terminal_caps = TerminalCapabilities {
            color_depth: ColorDepth::Ansi16,
            ..full
        };
        let mut ansi16_out = String::new();
        app.render(&mut ansi16_out);
        assert!(
            app.prev_frame.iter().all(|line| !line.contains(";5;")),
            "ansi16 should not emit 256-color parameters"
        );
        assert!(app.prev_frame.iter().any(|line| line.contains("\x1b[")));

        // OSC 8 disabled: links remain plain text with visible URL fallback.
        app.entries.push(Entry::Assistant {
            blocks: vec![ContentBlock::text("[site](https://example.com)")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 0,
        });
        app.transcript_dirty = true;
        app.terminal_caps = TerminalCapabilities {
            color_depth: ColorDepth::Ansi16,
            osc8: false,
            ..full
        };
        let mut no_osc8 = String::new();
        app.render(&mut no_osc8);
        assert!(
            !no_osc8.contains("\x1b]8;"),
            "OSC8 should be stripped when disabled"
        );
        let plain_all = app
            .prev_frame
            .iter()
            .map(|line| strip_ansi_sequences(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            plain_all.contains("site (https://example.com)"),
            "{plain_all}"
        );

        // OSC 52 disabled: copy reports availability instead of emitting escape.
        app.terminal_caps.osc52 = false;
        app.entries.push(Entry::Assistant {
            blocks: vec![ContentBlock::text("copy me")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 0,
        });
        app.notifications.clear();
        app.handle_slash_command("/copy message");
        assert!(app.pending_clipboard_escape.is_none());
        assert!(
            app.notifications.iter().any(|n| n
                .text
                .contains("Copy unavailable: terminal does not support OSC 52")),
            "{:?}",
            app.notifications
        );
    }

    #[cfg(unix)]
    #[test]
    fn clipboard_command_fallback_copies_when_osc52_disabled_and_reports_failures() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.current_session_id = "s".into();
        app.entries.push(Entry::Assistant {
            blocks: vec![ContentBlock::text("中文 fallback copy")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 0,
        });
        app.terminal_caps.osc52 = false;
        let out_file = dir.path().join("clipboard.txt");
        app.clipboard_command = Some(format!("cat > \"{}\"", out_file.display()));
        app.handle_slash_command("/copy message");
        assert!(app.pending_clipboard_escape.is_none());
        assert_eq!(
            std::fs::read_to_string(&out_file).unwrap(),
            "中文 fallback copy"
        );
        assert_eq!(app.notifications[0].key, NotificationKey::Copied);
        assert!(app.notifications[0].text.contains("Copied"));

        app.notifications.clear();
        app.clipboard_command = Some("exit 7".into());
        app.handle_slash_command("/copy message");
        assert!(
            app.notifications
                .iter()
                .any(|n| n.text.starts_with("Copy failed:")),
            "{:?}",
            app.notifications
        );
    }

    #[test]
    fn prompt_attachment_size_validation_rejects_oversized_payloads_and_keeps_input() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.current_session_id = "s".into();
        app.editor.set_text("keep this prompt");
        app.pending_images.push(PendingImage {
            name: "huge.png".into(),
            mime_type: "image/png".into(),
            data: String::new(),
            size: dipi_client::presentation::attachments::MAX_IMAGE_BYTES + 1,
        });
        app.submit_editor(false);
        assert_eq!(app.editor.text(), "keep this prompt");
        assert_eq!(app.pending_images.len(), 1);
        assert!(!app.streaming);
        let text = app.notifications[0].text.clone();
        assert!(text.contains("too large"), "{text}");
        assert!(text.contains("compress or remove"), "{text}");

        // Multiple valid images whose base64 payload exceeds the 32 MiB frame limit.
        app.pending_images.clear();
        let max_raw = dipi_client::presentation::attachments::MAX_IMAGE_BYTES;
        for idx in 0..3 {
            app.pending_images.push(PendingImage {
                name: format!("img{idx}.png"),
                mime_type: "image/png".into(),
                data: String::new(),
                size: max_raw,
            });
        }
        app.submit_editor(false);
        assert_eq!(app.editor.text(), "keep this prompt");
        assert_eq!(app.pending_images.len(), 3);
        assert!(!app.streaming);
        let text = app.notifications[0].text.clone();
        assert!(
            text.contains("Prompt too large after base64 encoding"),
            "{text}"
        );
        assert!(text.contains("compress or remove attachments"), "{text}");
        let estimated = app.prompt_payload_estimated_bytes("keep this prompt");
        assert!(
            estimated > dipi_client::presentation::attachments::MAX_PROMPT_FRAME_BYTES,
            "{estimated}"
        );

        // A small payload validates successfully.
        app.pending_images.clear();
        app.pending_images.push(PendingImage {
            name: "ok.png".into(),
            mime_type: "image/png".into(),
            data: "QUJD".into(),
            size: 3,
        });
        assert!(app.validate_prompt_payload_size("hello").is_ok());
    }

    #[test]
    fn attachment_preview_list_remove_and_replace_show_clear_state() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.current_session_id = "s".into();
        app.pending_images.push(PendingImage {
            name: "shot.png".into(),
            mime_type: "image/png".into(),
            data: "QUJD".into(),
            size: 1234,
        });
        app.pending_text_files.push(PendingTextFile {
            name: "note.txt".into(),
            content: "first".into(),
            size: 5,
            truncated: false,
        });

        let preview = app.attachment_preview_block(120);
        assert_eq!(preview.len(), 1);
        let plain = strip_ansi_sequences(&preview[0]);
        assert!(plain.contains("Attachments:"), "{plain}");
        assert!(plain.contains("[image] shot.png (image/png"), "{plain}");
        assert!(plain.contains("[file] note.txt"), "{plain}");
        assert!(preview[0].contains(ATTACHMENT_PREVIEW_STYLE));
        let narrow = app.attachment_preview_block(40);
        assert!(narrow.len() >= 2, "narrow preview should wrap: {narrow:?}");
        for line in &narrow {
            assert_eq!(display_width(&strip_ansi_sequences(line)), 40);
        }

        let mut out = String::new();
        app.render(&mut out);
        let frame_plain: String = app
            .prev_frame
            .iter()
            .map(|line| strip_ansi_sequences(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(frame_plain.contains("Attachments:"), "{frame_plain}");
        assert!(frame_plain.contains("shot.png"), "{frame_plain}");
        assert!(frame_plain.contains("note.txt"), "{frame_plain}");

        // The command list gives a numbered preview and the same details.
        app.handle_slash_command("/attach");
        let info_text = app
            .entries
            .iter()
            .rev()
            .find_map(|entry| match entry {
                Entry::Info { text, .. } => Some(text.clone()),
                _ => None,
            })
            .expect("attachment list info");
        assert!(info_text.contains("Attachments (2):"), "{info_text}");
        assert!(info_text.contains("1. [image] shot.png"), "{info_text}");
        assert!(info_text.contains("2. [file] note.txt"), "{info_text}");

        // Removing one updates state and reports the remaining count.
        app.handle_slash_command("/detach 1");
        assert_eq!(app.attachment_count(), 1);
        assert_eq!(app.pending_images.len(), 0);
        assert_eq!(app.pending_text_files.len(), 1);
        assert!(
            app.notifications
                .iter()
                .any(|n| n.text.contains("Removed attachment shot.png (1 remaining)")),
            "{:?}",
            app.notifications
        );
        app.handle_slash_command("/detach");
        assert_eq!(app.attachment_count(), 0);
        assert!(app.attachment_preview_block(60).is_empty());
        assert!(
            app.notifications
                .iter()
                .any(|n| n.text == "Cleared attachments")
        );

        // Attaching a file with the same name replaces the pending attachment.
        let work = tempfile::tempdir().unwrap();
        std::fs::write(work.path().join("note.txt"), "first body").unwrap();
        app.workspace_cwd = work.path().to_string_lossy().to_string();
        app.handle_slash_command("/attach note.txt");
        assert_eq!(app.pending_text_files.len(), 1);
        assert_eq!(app.pending_text_files[0].content, "first body");
        std::fs::write(work.path().join("note.txt"), "updated body").unwrap();
        app.handle_slash_command("/attach note.txt");
        assert_eq!(app.pending_text_files.len(), 1);
        assert_eq!(app.pending_text_files[0].content, "updated body");
        assert!(
            app.notifications
                .iter()
                .any(|n| n.text.contains("Replaced attachment [file] note.txt")),
            "{:?}",
            app.notifications
        );
        std::fs::write(work.path().join("other.txt"), "other").unwrap();
        app.handle_slash_command("/attach other.txt");
        assert_eq!(app.pending_text_files.len(), 2);
        assert!(
            app.notifications
                .iter()
                .any(|n| n.text.contains("Attached [file] other.txt")),
            "{:?}",
            app.notifications
        );
    }

    #[test]
    fn session_drafts_attachments_and_history_navigation_restore_consistently() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.current_session_id = "a".into();
        app.current_session_file = "/tmp/a.jsonl".into();
        app.editor.history = vec!["first prompt".into(), "second prompt".into()];
        app.editor.history_pos = Some(0);
        app.editor.history_draft = Some("unsaved history draft".into());
        app.editor.set_text("draft line1\nline two");
        app.editor.row = 1;
        app.editor.col = 4;
        app.pending_text_files.push(PendingTextFile {
            name: "note.txt".into(),
            content: "file body".into(),
            size: 9,
            truncated: false,
        });
        app.save_current_session_draft();

        // Session B starts blank and has its own independent draft.
        app.current_session_id = "b".into();
        app.current_session_file = "/tmp/b.jsonl".into();
        app.restore_current_session_draft();
        assert!(app.editor.is_empty());
        assert!(app.pending_text_files.is_empty());
        assert_eq!(app.editor.history.len(), 2);
        assert!(app.editor.history_pos.is_none());
        app.editor.set_text("session B draft");
        app.pending_images.push(PendingImage {
            name: "shot.png".into(),
            mime_type: "image/png".into(),
            data: "QUJD".into(),
            size: 3,
        });
        app.save_current_session_draft();

        // Switching back restores A's draft, cursor, attachments, and resets
        // history navigation while preserving prompt history entries.
        app.current_session_id = "a".into();
        app.current_session_file = "/tmp/a.jsonl".into();
        app.restore_current_session_draft();
        assert_eq!(app.editor.text(), "draft line1\nline two");
        assert_eq!((app.editor.row, app.editor.col), (1, 4));
        assert_eq!(app.pending_text_files.len(), 1);
        assert_eq!(app.pending_text_files[0].name, "note.txt");
        assert!(app.pending_images.is_empty());
        assert_eq!(app.editor.history.len(), 2);
        assert!(app.editor.history_pos.is_none());
        assert!(app.editor.history_draft.is_none());

        app.current_session_id = "b".into();
        app.current_session_file = "/tmp/b.jsonl".into();
        app.restore_current_session_draft();
        assert_eq!(app.editor.text(), "session B draft");
        assert_eq!(app.pending_images.len(), 1);
        assert!(app.pending_text_files.is_empty());
    }

    #[test]
    fn load_history_restores_pending_steer_and_queue_from_live_snapshot() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, server) = tokio::io::duplex(4096);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let server_task = rt.spawn(async move {
            let (read_half, mut write_half) = tokio::io::split(server);
            let mut reader = tokio::io::BufReader::new(read_half);
            let mut line = String::new();
            let _ = tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line).await;
            let request: serde_json::Value = serde_json::from_str(&line).unwrap();
            let id = request["id"].clone();
            let response = serde_json::json!({
                "type": "response",
                "id": id,
                "success": true,
                "data": {
                    "messages": [],
                    "liveState": {
                        "streaming": true,
                        "tools": [],
                        "steeringItems": [{"id": "s1", "text": "queued steer"}],
                        "followUpItems": [{"id": "q1", "text": "queued queue"}]
                    },
                    "isStreaming": true
                }
            });
            let line = serde_json::to_string(&response).unwrap() + "\n";
            let _ = tokio::io::AsyncWriteExt::write_all(&mut write_half, line.as_bytes()).await;
            let _ = tokio::io::AsyncWriteExt::flush(&mut write_half).await;
        });
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.current_session_id = "s".into();
        rt.block_on(app.load_history());
        rt.block_on(server_task).unwrap();
        assert_eq!(
            app.pending_prompts,
            vec![
                PendingPrompt {
                    id: "s1".into(),
                    kind: QueueKind::Steer,
                    text: "queued steer".into()
                },
                PendingPrompt {
                    id: "q1".into(),
                    kind: QueueKind::Queue,
                    text: "queued queue".into()
                }
            ]
        );
        assert!(app.streaming);

        // A later reconnect-equivalent reload supplies updated empty queues.
        let (client2, server2) = tokio::io::duplex(4096);
        let remote2 = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client2)
        };
        let server_task2 = rt.spawn(async move {
            let (read_half, mut write_half) = tokio::io::split(server2);
            let mut reader = tokio::io::BufReader::new(read_half);
            let mut line = String::new();
            let _ = tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line).await;
            let request: serde_json::Value = serde_json::from_str(&line).unwrap();
            let id = request["id"].clone();
            let response = serde_json::json!({
                "type": "response",
                "id": id,
                "success": true,
                "data": {"messages": [], "liveState": {"streaming": false, "tools": []}}
            });
            let line = serde_json::to_string(&response).unwrap() + "\n";
            let _ = tokio::io::AsyncWriteExt::write_all(&mut write_half, line.as_bytes()).await;
            let _ = tokio::io::AsyncWriteExt::flush(&mut write_half).await;
        });
        app.backend = SessionBackend::Remote(remote2);
        rt.block_on(app.load_history());
        rt.block_on(server_task2).unwrap();
        assert!(app.pending_prompts.is_empty());
    }

    #[test]
    fn multiline_paste_cjk_emoji_wrap_and_newline_regression() {
        let mut ed = Editor::new();
        let pasted = "第一行\r\n第二行 😀👍🏽\n第三行 e\u{301}\x1b\x07";
        ed.insert_str(pasted);
        assert_eq!(ed.lines.len(), 3);
        assert_eq!(ed.row, 2);
        assert_eq!(ed.text(), "第一行\n第二行 😀👍🏽\n第三行 e\u{301}");
        assert!(!ed.text().chars().any(|c| c != '\n' && c.is_control()));

        // Wrapping CJK, wide emoji, skin-tone modifier, and combining marks
        // must terminate, preserve characters, and respect display width.
        for width in [3usize, 5, 7] {
            let visuals = wrap_editor_lines(&ed.lines, width);
            let mut rebuilt: Vec<String> = vec![String::new(); ed.lines.len()];
            for visual in &visuals {
                let text = editor_visual_text(&ed.lines[visual.line_idx], visual);
                assert!(
                    display_width(&text) <= width,
                    "width {width}: {text:?} width {}",
                    display_width(&text)
                );
                rebuilt[visual.line_idx].push_str(&text);
            }
            let expected: Vec<String> = ed.lines.iter().map(|l| l.iter().collect()).collect();
            assert_eq!(rebuilt, expected);
        }

        // Newline at a CJK/emoji boundary and undo/redo keep exact content.
        ed.set_text("中文😀\n下一行");
        ed.row = 0;
        ed.col = 0;
        ed.shift_right();
        ed.shift_right();
        assert_eq!(ed.selection_text().as_deref(), Some("中文"));
        ed.newline();
        assert_eq!(ed.text(), "\n😀\n下一行");
        assert!(ed.undo());
        assert_eq!(ed.text(), "中文😀\n下一行");
        assert!(ed.redo());
        assert_eq!(ed.text(), "\n😀\n下一行");

        // Backspace joins lines and cursor lands at the join boundary.
        ed.set_text("😀a\n中文");
        ed.row = 1;
        ed.col = 0;
        ed.backspace();
        assert_eq!(ed.text(), "😀a中文");
        assert_eq!((ed.row, ed.col), (0, 2)); // emoji(1 char) + a, cursor at char index 2
    }

    #[test]
    fn app_paste_cjk_emoji_and_shift_enter_newline_regression() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.current_session_id = "s".into();
        app.handle_key(Key::Paste(
            "第一段\r\n第二段 😀\n第三段 👨\u{200d}👩\u{200d}👧\u{200d}👦".into(),
        ));
        assert_eq!(app.editor.lines.len(), 3);
        assert!(app.editor.text().contains("第一段\n第二段 😀\n第三段"));
        // Shift+Enter arrives as Key::Newline and inserts another line.
        app.handle_key(Key::Newline);
        app.handle_key(Key::Char('结'));
        app.handle_key(Key::Char('尾'));
        assert_eq!(app.editor.lines.len(), 4);
        assert_eq!(app.editor.lines[3].iter().collect::<String>(), "结尾");
        app.handle_key(Key::Backspace);
        app.handle_key(Key::Backspace);
        assert_eq!(app.editor.lines[3].len(), 0);
        app.handle_key(Key::Backspace);
        assert_eq!(app.editor.lines.len(), 3);
        // Render wraps without panicking or overflowing row geometry.
        let mut out = String::new();
        app.render(&mut out);
        assert!(!out.is_empty());
    }

    #[test]
    fn terminal_key_compatibility_matrix_parses_csi_ss3_and_variants() {
        // Ctrl+Enter: kitty/CSI-u, keypad, xterm modifyOtherKeys, and CSV variant.
        for seq in ["13;5u", "57414;5u", "27;5;13~", "13;5~"] {
            assert!(
                matches!(parse_csi_sequence(seq), Some(Key::CtrlEnter)),
                "Ctrl+Enter form {seq}"
            );
        }
        // Shift+Enter variants.
        for seq in ["13;2u", "57414;2u", "27;2;13~", "13;2~"] {
            assert!(
                matches!(parse_csi_sequence(seq), Some(Key::Newline)),
                "Shift+Enter form {seq}"
            );
        }
        // Ctrl+arrow: xterm/tmux/Windows Terminal CSI with modifiers, rxvt bare modifier.
        for seq in ["1;5C", "5C"] {
            assert!(
                matches!(parse_csi_sequence(seq), Some(Key::CtrlRight)),
                "{seq}"
            );
        }
        for seq in ["1;5D", "5D"] {
            assert!(
                matches!(parse_csi_sequence(seq), Some(Key::CtrlLeft)),
                "{seq}"
            );
        }
        // Shift+arrow variants.
        for (seq, expected) in [
            ("1;2A", "up"),
            ("1;2B", "down"),
            ("1;2C", "right"),
            ("1;2D", "left"),
            ("2A", "up"),
            ("2C", "right"),
        ] {
            let key = parse_csi_sequence(seq).expect(seq);
            let tag = match key {
                Key::ShiftUp => "up",
                Key::ShiftDown => "down",
                Key::ShiftRight => "right",
                Key::ShiftLeft => "left",
                _ => "other",
            };
            assert_eq!(tag, expected, "{seq}");
        }
        // Home/End: xterm, VT100 (SS3), Linux console, rxvt forms.
        for seq in ["H", "1~", "7~"] {
            assert!(matches!(parse_csi_sequence(seq), Some(Key::Home)), "{seq}");
        }
        for seq in ["F", "4~", "8~"] {
            assert!(matches!(parse_csi_sequence(seq), Some(Key::End)), "{seq}");
        }
        assert!(matches!(parse_ss3_sequence('H'), Some(Key::Home)));
        assert!(matches!(parse_ss3_sequence('F'), Some(Key::End)));
        assert!(matches!(parse_ss3_sequence('A'), Some(Key::Up)));
        assert!(matches!(parse_ss3_sequence('D'), Some(Key::Left)));
        // PgUp/PgDn and Shift+Home/End.
        assert!(matches!(parse_csi_sequence("5~"), Some(Key::PageUp)));
        assert!(matches!(parse_csi_sequence("6~"), Some(Key::PageDown)));
        assert!(matches!(parse_csi_sequence("1;2H"), Some(Key::ShiftHome)));
        assert!(matches!(parse_csi_sequence("1;2F"), Some(Key::ShiftEnd)));
    }

    #[test]
    fn editor_shift_selection_highlights_and_copies_clean_text() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.current_session_id = "s".into();
        app.editor.set_text("你好abc");
        app.handle_key(Key::ShiftLeft);
        app.handle_key(Key::ShiftLeft);
        assert_eq!(app.editor.selection_text().as_deref(), Some("bc"));

        let mut out = String::new();
        app.render(&mut out);
        assert!(
            app.prev_frame
                .iter()
                .any(|line| line.contains(SELECT_STYLE)),
            "editor keyboard selection should render the selection highlight"
        );
        let plain = strip_ansi_sequences(&app.prev_frame.join("\n"));
        assert!(plain.contains("你好abc"), "{plain}");

        app.handle_slash_command("/copy selection");
        assert_eq!(
            app.pending_clipboard_escape.take(),
            Some(osc52_clipboard_sequence("bc"))
        );
        assert_eq!(app.notifications[0].text, COPIED_NOTICE);

        // Shift+arrow sequences override editor movement and extend selection.
        app.handle_key(Key::Esc);
        assert_eq!(app.editor.text(), "你好abc");
        app.editor.set_text("abc");
        app.editor.shift_left();
        assert_eq!(app.editor.selection_text().as_deref(), Some("c"));
        assert!(matches!(parse_csi_sequence("1;2D"), Some(Key::ShiftLeft)));
        assert!(matches!(parse_csi_sequence("1;5C"), Some(Key::CtrlRight)));
        assert!(matches!(parse_csi_sequence("1;5D"), Some(Key::CtrlLeft)));
    }

    #[test]
    fn keyboard_selection_extends_copies_and_cancels() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.current_session_id = "s".into();
        let (cols, _) = terminal_size();
        let cols = cols.max(20);
        let (sidebar_w, _) = app.layout_widths(cols);
        let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
        let (min_col, max_col) = selection_pane_bounds_with(main_x + 2, cols, &app.layout_prefs);
        let make_line = |text: &str| {
            let used = min_col - 1 + display_width(text);
            format!(
                "{}{text}{}",
                " ".repeat(min_col - 1),
                " ".repeat(cols.saturating_sub(used))
            )
        };
        app.transcript_screen_rows = (2, 3);
        app.prev_frame = vec![
            " ".repeat(cols),
            make_line("第一行 abc"),
            make_line("第二行 xyz"),
            " ".repeat(cols),
            " ".repeat(cols),
        ];
        app.last_copy_prefix_ends = vec![0; 5];
        app.last_copy_content_ends = vec![0; 5];
        app.last_copy_join_previous = vec![false; 5];

        app.handle_key(Key::CtrlT);
        assert!(app.keyboard_selecting);
        app.handle_key(Key::Down);
        app.handle_key(Key::End);
        let selection = app.selection.as_ref().expect("selection");
        assert_eq!(selection.anchor.row, 2);
        assert_eq!(selection.focus.row, 3);
        assert_eq!(selection.focus.col, max_col);
        app.handle_key(Key::Enter);
        assert!(!app.keyboard_selecting);
        assert_eq!(
            app.pending_clipboard_escape.take(),
            Some(osc52_clipboard_sequence("第一行 abc\n第二行 xyz"))
        );
        assert_eq!(app.notifications[0].text, COPIED_NOTICE);

        // Esc cancels a keyboard selection without copying.
        app.handle_key(Key::CtrlT);
        app.handle_key(Key::Right);
        app.handle_key(Key::Esc);
        assert!(!app.keyboard_selecting);
        assert!(app.selection.is_none());
        assert!(app.pending_clipboard_escape.is_none());
        let _ = min_col;
    }

    #[test]
    fn cross_fold_selection_copy_handles_thinking_commands_mcp_wrap_and_cjk() {
        let thinking =
            "这是一段很长的中文思考内容，用来验证跨软换行复制时能够正确拼接而不插入多余换行。";
        let entries = vec![
            Entry::User {
                text: "用户请求".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![
                    ContentBlock::thinking(thinking),
                    ContentBlock::tool_call(
                        "c1",
                        "bash",
                        serde_json::json!({"command": "echo hi"}),
                    ),
                    ContentBlock::tool_call(
                        "c2",
                        "mcp__srv__call",
                        serde_json::json!({"q": "中文"}),
                    ),
                ],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 10,
            },
            Entry::Tool {
                id: "c1".into(),
                name: "bash".into(),
                args: serde_json::json!({"command": "echo hi"}),
                status: "done".into(),
                output: "hello output".into(),
                duration_ms: Some(1),
            },
            Entry::Tool {
                id: "c2".into(),
                name: "mcp__srv__call".into(),
                args: serde_json::json!({"q": "中文"}),
                status: "done".into(),
                output: "中文结果".into(),
                duration_ms: Some(1),
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::text("最终回答 final reply")],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
        ];
        let width = 48;
        let built = build_transcript_expanded_tools(&entries, width, true, &HashMap::new(), false);
        let frame: Vec<String> = built
            .lines
            .iter()
            .map(|line| line.to_ansi_with_frame(width, 0, true))
            .collect();
        let mut prefix_ends = vec![0usize; frame.len()];
        let mut content_ends = vec![0usize; frame.len()];
        let mut join_previous = vec![false; frame.len()];
        for (i, line) in built.lines.iter().enumerate() {
            if line.copy_prefix_width > 0 {
                let content_start = 1 + line.copy_prefix_width;
                prefix_ends[i] = content_start;
                let content_width = line.text_width().saturating_sub(line.copy_prefix_width);
                if content_width > 0 {
                    content_ends[i] = content_start + content_width - 1;
                }
            }
            join_previous[i] = line.copy_join_previous;
        }
        let selection = TextSelection {
            anchor: ScreenPos { row: 1, col: 1 },
            focus: ScreenPos {
                row: frame.len(),
                col: width,
            },
            finished: true,
            min_col: 1,
            max_col: width,
        };
        let copied = extract_selected_text_with_metadata(
            &frame,
            &selection,
            &prefix_ends,
            &content_ends,
            &join_previous,
            &[],
            &[],
        );
        assert!(
            copied.contains(thinking),
            "soft-wrapped thinking should be rejoined without newlines: {copied:?}"
        );
        assert!(copied.contains("echo hi"), "{copied:?}");
        assert!(copied.contains("hello output"), "{copied:?}");
        assert!(copied.contains("mcp__srv__call"), "{copied:?}");
        assert!(copied.contains("中文结果"), "{copied:?}");
        assert!(copied.contains("最终回答 final reply"), "{copied:?}");
        assert!(
            copied.lines().any(|line| line == thinking),
            "thinking content prefix should be stripped and wraps rejoined: {copied:?}"
        );
        assert!(
            copied.lines().any(|line| line == "hello output"),
            "command output prefix should be stripped: {copied:?}"
        );
        assert!(
            copied.lines().any(|line| line == "中文结果"),
            "MCP output prefix should be stripped: {copied:?}"
        );
        assert!(
            copied.contains("\n"),
            "distinct blocks keep line breaks: {copied:?}"
        );
    }

    #[test]
    fn copy_commands_copy_message_prompt_code_tool_and_selection() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.entries = vec![
            Entry::User {
                text: "first question".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::text("Hello **world**")],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 0,
            },
            Entry::Tool {
                id: "t1".into(),
                name: "bash".into(),
                args: serde_json::json!({"command": "echo"}),
                status: "done".into(),
                output: "stdout-42".into(),
                duration_ms: Some(1),
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::text(
                    "Latest answer\n\n```rust\nlet x = 1;\n```\n\n```sh\necho hi\n```",
                )],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 0,
            },
        ];

        app.handle_slash_command("/copy");
        assert_eq!(
            app.pending_clipboard_escape.take(),
            Some(osc52_clipboard_sequence(
                "Latest answer\n\n```rust\nlet x = 1;\n```\n\n```sh\necho hi\n```"
            ))
        );
        assert_eq!(app.notifications[0].key, NotificationKey::Copied);

        app.handle_slash_command("/copy message 2");
        assert_eq!(
            app.pending_clipboard_escape.take(),
            Some(osc52_clipboard_sequence("Hello **world**"))
        );

        app.handle_slash_command("/copy prompt");
        assert_eq!(
            app.pending_clipboard_escape.take(),
            Some(osc52_clipboard_sequence("first question"))
        );

        app.handle_slash_command("/copy code");
        assert_eq!(
            app.pending_clipboard_escape.take(),
            Some(osc52_clipboard_sequence("echo hi"))
        );
        app.handle_slash_command("/copy code 2");
        assert_eq!(
            app.pending_clipboard_escape.take(),
            Some(osc52_clipboard_sequence("let x = 1;"))
        );

        app.handle_slash_command("/copy tool");
        assert_eq!(
            app.pending_clipboard_escape.take(),
            Some(osc52_clipboard_sequence("stdout-42"))
        );

        // Selection copy uses the same extraction/metadata path and canvas.
        app.prev_frame = vec!["\x1b[36mHello world\x1b[0m".into()];
        app.last_copy_prefix_ends = vec![0];
        app.last_copy_content_ends = vec![10];
        app.last_copy_join_previous = vec![false];
        app.selection = Some(TextSelection {
            anchor: ScreenPos { row: 1, col: 1 },
            focus: ScreenPos { row: 1, col: 5 },
            min_col: 1,
            max_col: 11,
            finished: true,
        });
        app.notifications.clear();
        app.handle_slash_command("/copy selection");
        assert_eq!(
            app.pending_clipboard_escape.take(),
            Some(osc52_clipboard_sequence("Hello"))
        );
        assert_eq!(app.notifications[0].text, COPIED_NOTICE);

        app.handle_slash_command("/copy nonsense");
        assert!(app.pending_clipboard_escape.is_none());
        assert!(
            app.notifications[0].text.contains("Unknown copy target"),
            "{:?}",
            app.notifications
        );
    }

    #[test]
    fn transcript_search_computes_cjk_columns_for_display_widths() {
        let lines = vec![RenderedLine::plain("中文中文", "")];
        let matches = compute_search_matches(&lines, "中文", false);
        assert_eq!(
            matches,
            vec![
                SearchMatch {
                    line: 0,
                    start_col: 0,
                    end_col: 4
                },
                SearchMatch {
                    line: 0,
                    start_col: 4,
                    end_col: 8
                }
            ]
        );
        assert!(compute_search_matches(&lines, "ABC", true).is_empty());
    }

    #[test]
    fn transcript_search_highlights_navigates_and_supports_case_option() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.current_session_id = "s".into();
        app.current_session_file = "/tmp/s.jsonl".into();
        app.entries = vec![Entry::Assistant {
            blocks: vec![ContentBlock::text("Hello world\nhello again")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 0,
        }];
        app.transcript_dirty = true;

        // Ctrl+F prefills the search prompt.
        app.handle_key(Key::CtrlF);
        assert_eq!(app.editor.text(), "/find ");

        app.handle_slash_command("/find hello");
        assert_eq!(app.search_matches.len(), 2);
        assert_eq!(app.search_current, Some(0));
        assert!(
            app.notifications
                .iter()
                .any(|n| n.text.contains("Match 1/2 for hello")),
            "{:?}",
            app.notifications
        );
        let mut out = String::new();
        app.render(&mut out);
        assert!(
            out.contains(SEARCH_CURRENT_STYLE),
            "expected current highlight"
        );
        assert!(out.contains(SEARCH_MATCH_STYLE), "expected other highlight");

        app.handle_slash_command("/find-next");
        assert_eq!(app.search_current, Some(1));
        app.handle_slash_command("/find-prev");
        assert_eq!(app.search_current, Some(0));

        app.handle_slash_command("/find --case hello");
        assert_eq!(app.search_matches.len(), 1);
        app.handle_slash_command("/find --case HELLO");
        assert_eq!(app.search_matches.len(), 0);
        assert!(
            app.notifications
                .iter()
                .any(|n| n.text.contains("No matches for HELLO")),
            "{:?}",
            app.notifications
        );

        app.handle_slash_command("/find");
        assert!(app.search_query.is_empty());
        assert!(app.search_matches.is_empty());
    }

    #[test]
    fn sidebar_operations_rename_delete_and_new_are_keyboard_reachable() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        let make = |id: &str, path: &str| SessionChoice {
            path: PathBuf::from(path),
            id: id.into(),
            cwd: "/tmp".into(),
            name: Some(id.into()),
            workspace_name: None,
            message_count: 1,
            first_message: String::new(),
            created: String::new(),
            streaming: false,
        };
        app.current_session_id = "a".into();
        app.current_session_file = "/tmp/a.jsonl".into();
        app.sidebar_sessions = vec![make("a", "/tmp/a.jsonl"), make("b", "/tmp/b.jsonl")];

        // Ctrl+N is reachable while the sidebar is focused.
        app.handle_key(Key::CtrlB);
        app.handle_key(Key::CtrlN);
        assert!(matches!(
            app.pending_action.take(),
            Some(SidebarAction::NewSession)
        ));

        // Ctrl+R on the selected non-current session targets its path.
        app.handle_key(Key::CtrlB);
        app.handle_key(Key::Down);
        app.handle_key(Key::CtrlR);
        assert!(!app.sidebar_focused);
        assert_eq!(app.rename_target, Some(PathBuf::from("/tmp/b.jsonl")));
        assert_eq!(app.editor.text(), "/name ");

        // Delete opens a confirmation modal for the selected session; cancel by default.
        app.handle_key(Key::CtrlB);
        app.handle_key(Key::Down);
        app.handle_key(Key::Delete);
        let modal = app
            .delete_confirm_modal
            .as_ref()
            .expect("delete confirm modal");
        assert_eq!(modal.path, PathBuf::from("/tmp/b.jsonl"));
        assert_eq!(modal.selected, 0);
        app.handle_key(Key::Enter);
        assert!(app.delete_confirm_modal.is_none());
        assert!(app.pending_delete_session.is_none());

        // Confirming with 'y' queues deletion only after explicit confirmation.
        app.handle_key(Key::CtrlB);
        app.handle_key(Key::Down);
        app.handle_key(Key::Delete);
        app.handle_key(Key::Char('y'));
        assert_eq!(
            app.pending_delete_session,
            Some(PathBuf::from("/tmp/b.jsonl"))
        );
    }

    #[test]
    fn next_attention_shortcut_cycles_unread_and_streaming_sessions() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        let make = |id: &str, path: &str, streaming: bool| SessionChoice {
            path: PathBuf::from(path),
            id: id.into(),
            cwd: "/tmp".into(),
            name: Some(id.into()),
            workspace_name: None,
            message_count: 1,
            first_message: String::new(),
            created: String::new(),
            streaming,
        };
        app.current_session_id = "a".into();
        app.current_session_file = "/tmp/a.jsonl".into();
        app.sidebar_sessions = vec![
            make("a", "/tmp/a.jsonl", true),
            make("b", "/tmp/b.jsonl", false),
            make("c", "/tmp/c.jsonl", true),
            make("d", "/tmp/d.jsonl", false),
        ];
        app.unread_sessions.insert("id:b".into());
        app.handle_key(Key::CtrlU);
        match app.pending_action.take() {
            Some(SidebarAction::SwitchSession(path)) => {
                assert_eq!(path, PathBuf::from("/tmp/b.jsonl"));
            }
            other => panic!("expected unread b, got {other:?}"),
        }
        // From b, next is streaming c (skipping current a at wrap).
        app.current_session_id = "b".into();
        app.current_session_file = "/tmp/b.jsonl".into();
        app.handle_key(Key::CtrlU);
        match app.pending_action.take() {
            Some(SidebarAction::SwitchSession(path)) => {
                assert_eq!(path, PathBuf::from("/tmp/c.jsonl"));
            }
            other => panic!("expected streaming c, got {other:?}"),
        }
        // Only the current streaming session remains: no target.
        app.current_session_id = "c".into();
        app.current_session_file = "/tmp/c.jsonl".into();
        app.unread_sessions.clear();
        app.sidebar_sessions[0].streaming = false;
        app.handle_key(Key::CtrlU);
        assert!(app.pending_action.is_none());
        assert!(
            app.notifications
                .iter()
                .any(|n| n.text.contains("No unread or streaming sessions"))
        );
    }

    #[test]
    fn sidebar_filter_matches_name_cwd_path_and_navigates() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.sidebar_sessions = vec![
            SessionChoice {
                path: PathBuf::from("/tmp/sessions/work/a.jsonl"),
                id: "a".into(),
                cwd: "/tmp/project-alpha".into(),
                name: Some("Alpha".into()),
                workspace_name: Some("WS-One".into()),
                message_count: 2,
                first_message: String::new(),
                created: String::new(),
                streaming: false,
            },
            SessionChoice {
                path: PathBuf::from("/tmp/sessions/other/b.jsonl"),
                id: "b".into(),
                cwd: "/work/beta".into(),
                name: Some("Beta".into()),
                workspace_name: None,
                message_count: 3,
                first_message: String::new(),
                created: String::new(),
                streaming: false,
            },
        ];
        assert!(session_matches_filter(&app.sidebar_sessions[0], "alpha"));
        assert!(session_matches_filter(&app.sidebar_sessions[0], "ws-one"));
        assert!(session_matches_filter(
            &app.sidebar_sessions[0],
            "project-alpha"
        ));
        assert!(session_matches_filter(&app.sidebar_sessions[1], "other"));
        assert!(!session_matches_filter(&app.sidebar_sessions[1], "alpha"));
        app.handle_key(Key::CtrlB);
        for c in "beta".chars() {
            app.handle_key(Key::Char(c));
        }
        assert_eq!(app.sidebar_filter, "beta");
        assert_eq!(app.sidebar_filtered().len(), 1);
        app.handle_key(Key::Enter);
        match app.pending_action.take() {
            Some(SidebarAction::SwitchSession(path)) => {
                assert_eq!(path, PathBuf::from("/tmp/sessions/other/b.jsonl"));
            }
            other => panic!("expected switch action, got {other:?}"),
        }
        assert!(!app.sidebar_focused);
        assert!(app.sidebar_filter.is_empty());
        app.handle_key(Key::CtrlB);
        app.handle_key(Key::Char('a'));
        app.handle_key(Key::Char('l'));
        app.handle_key(Key::Char('p'));
        assert_eq!(app.sidebar_filtered().len(), 1);
        app.handle_key(Key::Esc);
        assert!(app.sidebar_focused);
        assert!(app.sidebar_filter.is_empty());
        app.handle_key(Key::Esc);
        assert!(!app.sidebar_focused);
    }

    #[test]
    fn sidebar_keyboard_navigation_focuses_selects_opens_and_returns() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.sidebar_sessions = vec![
            SessionChoice {
                path: PathBuf::from("/tmp/a.jsonl"),
                id: "a".into(),
                cwd: "/tmp".into(),
                name: Some("Alpha".into()),
                workspace_name: None,
                message_count: 0,
                first_message: String::new(),
                created: String::new(),
                streaming: false,
            },
            SessionChoice {
                path: PathBuf::from("/tmp/b.jsonl"),
                id: "b".into(),
                cwd: "/tmp".into(),
                name: Some("Beta".into()),
                workspace_name: None,
                message_count: 0,
                first_message: String::new(),
                created: String::new(),
                streaming: false,
            },
        ];
        // Unattached TUI: keyboard sidebar navigation must not require a session.
        assert!(!app.has_session());
        app.handle_key(Key::CtrlB);
        assert!(app.sidebar_focused);
        assert_eq!(app.sidebar_keyboard_index, 0);
        app.handle_key(Key::Up);
        assert_eq!(app.sidebar_keyboard_index, 0);
        app.handle_key(Key::Down);
        assert_eq!(app.sidebar_keyboard_index, 1);
        app.handle_key(Key::Down);
        assert_eq!(app.sidebar_keyboard_index, 1);
        app.handle_key(Key::Enter);
        assert!(!app.sidebar_focused);
        match app.pending_action.take() {
            Some(SidebarAction::SwitchSession(path)) => {
                assert_eq!(path, PathBuf::from("/tmp/b.jsonl"));
            }
            other => panic!("expected switch action, got {other:?}"),
        }
        app.handle_key(Key::CtrlB);
        assert!(app.sidebar_focused);
        app.handle_key(Key::Esc);
        assert!(!app.sidebar_focused);
    }

    #[test]
    fn reconnect_command_sets_pending_and_reports_unavailable_without_config() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.handle_slash_command("/help");
        let help = format!("{:?}", app.entries);
        assert!(help.contains("/reconnect"), "{help}");
        assert!(
            dipi_client::presentation::command_list::builtin_commands()
                .iter()
                .any(|c| c.value == "reconnect"),
            "command list missing reconnect"
        );
        app.handle_slash_command("/reconnect");
        assert!(app.pending_reconnect);
        assert!(
            app.notifications
                .iter()
                .any(|n| n.text.contains("Reconnecting")),
            "{:?}",
            app.notifications
        );
    }

    #[test]
    fn action_feedback_uses_notification_center_not_transcript_info() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.notify_action("Session named: work", "success");
        assert!(
            app.entries.is_empty(),
            "action feedback must not enter transcript"
        );
        assert_eq!(app.notifications.len(), 1);
        assert_eq!(app.notifications[0].key, NotificationKey::Action);
        assert_eq!(app.notifications[0].text, "Session named: work");
        assert_eq!(app.notifications[0].level, NotificationLevel::Success);
        let notification_count = app.notifications.len();
        app.apply_compaction_status(&CompactionStatus {
            id: "c1".into(),
            reason: "manual".into(),
            status: "running".into(),
            tokens_before: None,
            tokens_after: None,
            error_message: None,
        });
        app.apply_compaction_status(&CompactionStatus {
            id: "c1".into(),
            reason: "manual".into(),
            status: "done".into(),
            tokens_before: Some(100),
            tokens_after: Some(20),
            error_message: None,
        });
        assert_eq!(
            app.notifications.len(),
            notification_count,
            "compaction status must not use notifications"
        );
        assert!(app.entries.is_empty());
        app.notify_keyed(NotificationKey::Retry, "Retrying", "warning");
        assert_eq!(app.notifications[0].key, NotificationKey::Retry);
        assert_eq!(app.notifications[0].level, NotificationLevel::Warning);
        app.handle_connection_closed("dipi serve connection closed".into());
        assert!(app.connection_lost);
        assert!(
            app.notifications.iter().any(|n| n
                .text
                .contains("Connection lost: dipi serve connection closed")
                && n.level == NotificationLevel::Error),
            "{:?}",
            app.notifications
        );
        // Historical Entry::Info still renders in the transcript for compatibility.
        let mut lines = Vec::new();
        render_entry(
            &Entry::Info {
                text: "historical info".into(),
                level: "info",
            },
            60,
            true,
            &mut lines,
        );
        assert!(
            lines
                .iter()
                .any(|line| line.plain_text().contains("historical info"))
        );
    }

    #[test]
    fn copied_notice_is_english_and_overlay_renders_right_aligned() {
        assert_eq!(COPIED_NOTICE, "Copied selected content");
        let now = std::time::Instant::now();
        let mut list = Vec::new();
        upsert_notification_item(
            &mut list,
            Notification {
                key: NotificationKey::Status,
                text: "Layout saved: sidebar 28".into(),
                level: NotificationLevel::Info,
                expires_at: Some(now + INFO_NOTIFICATION_TTL),
            },
        );
        upsert_notification_item(
            &mut list,
            Notification {
                key: NotificationKey::Copied,
                text: COPIED_NOTICE.into(),
                level: NotificationLevel::Success,
                expires_at: Some(now + COPIED_NOTIFICATION_TTL),
            },
        );
        // Newest is first.
        assert_eq!(list[0].key, NotificationKey::Copied);
        assert_eq!(list[1].key, NotificationKey::Status);
        let cols = 80usize;
        let rows_h = 12usize;
        let mut frame = vec!["x".repeat(cols); rows_h];
        draw_notification_overlay(&mut frame, &list, cols, rows_h);
        let copied_line = strip_ansi_sequences(&frame[1]);
        let gap_plain = strip_ansi_sequences(&frame[2]);
        let status_line = strip_ansi_sequences(&frame[3]);
        assert!(
            copied_line.contains("▌ Copied selected content ▐"),
            "{copied_line:?}"
        );
        assert!(
            status_line.contains("▌ Layout saved: sidebar 28 ▐"),
            "{status_line:?}"
        );
        let (rect_width, _) = build_notification_overlay_rows(&list, cols, 10);
        let start_col = cols - NOTIFICATION_MARGIN_RIGHT - rect_width;
        assert_eq!(display_width(&gap_plain), cols - NOTIFICATION_MARGIN_RIGHT);
        assert!(gap_plain.chars().skip(start_col).all(|c| c == ' '));
        // Both notifications end at the same right-aligned edge, 2 cols from the right.
        let last_pill_col = cols - NOTIFICATION_MARGIN_RIGHT;
        for line in [&copied_line, &status_line] {
            let before_right = line.chars().take_while(|c| *c != '▐').collect::<String>();
            assert_eq!(display_width(&before_right) + 1, last_pill_col, "{line:?}");
        }
        // Background band, colored accent rectangles and right margin.
        assert!(frame[1].contains(NOTIFICATION_BG), "{:?}", frame[1]);
        assert!(
            frame[1].contains(NOTIFICATION_SUCCESS_STYLE),
            "{:?}",
            frame[1]
        );
        assert!(frame[3].contains(NOTIFICATION_INFO_STYLE), "{:?}", frame[3]);
        assert_eq!(
            display_width(&strip_ansi_sequences(&frame[1])),
            cols - NOTIFICATION_MARGIN_RIGHT
        );

        // Pruning the newest (top) shifts the older notification up.
        let removed = prune_notification_items(
            &mut list,
            now + COPIED_NOTIFICATION_TTL + std::time::Duration::from_millis(1),
        );
        assert_eq!(removed, vec![NotificationKey::Copied]);
        let mut frame2 = vec!["x".repeat(cols); rows_h];
        draw_notification_overlay(&mut frame2, &list, cols, rows_h);
        let shifted = strip_ansi_sequences(&frame2[1]);
        assert!(shifted.contains("Layout saved: sidebar 28"), "{shifted:?}");

        let osc = osc52_clipboard_sequence("复制 me");
        assert!(osc.starts_with("\x1b]52;c;"));
        assert!(osc.ends_with('\x07'));
        let encoded = osc
            .trim_start_matches("\x1b]52;c;")
            .trim_end_matches('\x07');
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        assert_eq!(String::from_utf8(decoded).unwrap(), "复制 me");
    }

    #[test]
    fn pending_prompts_merge_newest_bottom_and_cancel_hits() {
        use dipi_core::agent::PendingPromptInfo;
        let info = |id: &str, text: &str| PendingPromptInfo {
            id: id.into(),
            text: text.into(),
            origin: None,
        };
        let old: Vec<PendingPrompt> = vec![PendingPrompt {
            id: "old".into(),
            kind: QueueKind::Queue,
            text: "old".into(),
        }];
        let merged = merge_pending_prompts(
            &old,
            &[info("s2", "second steer"), info("s3", "third steer")],
            &[info("q1", "first queue"), info("q4", "fourth queue")],
        );
        assert_eq!(
            merged,
            vec![
                PendingPrompt {
                    id: "s2".into(),
                    kind: QueueKind::Steer,
                    text: "second steer".into()
                },
                PendingPrompt {
                    id: "s3".into(),
                    kind: QueueKind::Steer,
                    text: "third steer".into()
                },
                PendingPrompt {
                    id: "q1".into(),
                    kind: QueueKind::Queue,
                    text: "first queue".into()
                },
                PendingPrompt {
                    id: "q4".into(),
                    kind: QueueKind::Queue,
                    text: "fourth queue".into()
                },
            ]
        );
        let trimmed = merge_pending_prompts(
            &merged,
            &[info("s3", "third steer")],
            &[info("q4", "fourth queue")],
        );
        assert_eq!(
            trimmed,
            vec![
                PendingPrompt {
                    id: "s3".into(),
                    kind: QueueKind::Steer,
                    text: "third steer".into()
                },
                PendingPrompt {
                    id: "q4".into(),
                    kind: QueueKind::Queue,
                    text: "fourth queue".into()
                },
            ]
        );

        let prompts = vec![
            PendingPrompt {
                id: String::new(),
                kind: QueueKind::Steer,
                text: "short steer".into(),
            },
            PendingPrompt {
                id: String::new(),
                kind: QueueKind::Queue,
                text: "a much longer queued prompt that will wrap across several rows in a narrow main pane".into(),
            },
        ];
        let main_w = 48usize;
        let block = build_pending_prompt_block(&prompts, main_w);
        assert_eq!(
            block.rows.len(),
            pending_prompt_block_height(&prompts, main_w)
        );
        let first = block.rows[0].as_deref().unwrap();
        assert!(first.starts_with(PROMPT_STYLE), "{first:?}");
        let first_plain = strip_ansi_sequences(first);
        assert_eq!(display_width(&first_plain), main_w);
        assert!(first_plain.starts_with("steer "), "{first_plain:?}");
        assert!(first_plain.ends_with(" [✕]"), "{first_plain:?}");
        assert!(block.rows[1].is_none(), "blank gap between pending prompts");
        let hit = block.cancel_hits[0];
        assert_eq!(hit.row_offset, 0);
        assert_eq!(hit.prompt_index, 0);
        assert_eq!(hit.button_start_col, main_w - 2);
        // Long prompt wraps with continuation prefix and no per-row cancel hit.
        let long_lines: Vec<&String> = block.rows[2..]
            .iter()
            .filter_map(|row| row.as_ref())
            .collect();
        assert!(long_lines.len() > 1, "{long_lines:?}");
        assert!(
            strip_ansi_sequences(long_lines[0]).starts_with("queue "),
            "{:?}",
            long_lines[0]
        );
        assert!(
            strip_ansi_sequences(long_lines[1]).starts_with("      "),
            "{:?}",
            long_lines[1]
        );
        assert_eq!(block.cancel_hits.len(), 2);

        // Only the first 5 pending prompts are rendered.
        let six: Vec<PendingPrompt> = (0..6)
            .map(|idx| PendingPrompt {
                id: String::new(),
                kind: QueueKind::Steer,
                text: format!("prompt {idx}"),
            })
            .collect();
        let block = build_pending_prompt_block(&six, 48);
        assert_eq!(block.rows.len(), 9); // 5 rows + 4 gap rows
        assert_eq!(block.cancel_hits.len(), 5);
        assert!(
            strip_ansi_sequences(block.rows.last().unwrap().as_ref().unwrap()).contains("prompt 4")
        );
    }

    #[test]
    fn notification_states_stack_colors_and_classification() {
        let now = std::time::Instant::now();
        let mut list = Vec::new();
        upsert_notification_item(
            &mut list,
            Notification {
                key: NotificationKey::Copied,
                text: "Copied selected content".into(),
                level: NotificationLevel::Success,
                expires_at: Some(now + COPIED_NOTIFICATION_TTL),
            },
        );
        upsert_notification_item(
            &mut list,
            Notification {
                key: NotificationKey::Status,
                text: "Layout saved".into(),
                level: NotificationLevel::Info,
                expires_at: Some(now + INFO_NOTIFICATION_TTL),
            },
        );
        assert_eq!(
            list.iter().map(|n| n.key).collect::<Vec<_>>(),
            vec![NotificationKey::Status, NotificationKey::Copied]
        );
        // copied/status expire at their TTLs.
        let removed = prune_notification_items(&mut list, now + COPIED_NOTIFICATION_TTL);
        assert_eq!(removed, vec![NotificationKey::Copied]);
        assert_eq!(list.len(), 1);

        let (level, ttl) = classify_status_notification("Layout saved: sidebar 28");
        assert_eq!(level, NotificationLevel::Info);
        assert_eq!(ttl, INFO_NOTIFICATION_TTL);
        let (level, ttl) = classify_status_notification("Pending: 1 steer · 0 queue");
        assert_eq!(level, NotificationLevel::Warning);
        assert_eq!(ttl, INFO_NOTIFICATION_TTL);
        let (level, ttl) = classify_status_notification("Layout save failed: denied");
        assert_eq!(level, NotificationLevel::Error);
        assert_eq!(ttl, ERROR_NOTIFICATION_TTL);
        for (source, level, ttl) in [
            (
                "success",
                NotificationLevel::Success,
                SUCCESS_NOTIFICATION_TTL,
            ),
            ("info", NotificationLevel::Info, INFO_NOTIFICATION_TTL),
            ("warning", NotificationLevel::Warning, INFO_NOTIFICATION_TTL),
            ("error", NotificationLevel::Error, ERROR_NOTIFICATION_TTL),
        ] {
            let (got_level, got_ttl) = notification_level_for_info(source);
            assert_eq!(got_level, level, "{source}");
            assert_eq!(got_ttl, ttl, "{source}");
        }

        assert_eq!(
            NotificationLevel::Success.style(),
            NOTIFICATION_SUCCESS_STYLE
        );
        assert_eq!(NotificationLevel::Info.style(), NOTIFICATION_INFO_STYLE);
        assert_eq!(
            NotificationLevel::Warning.style(),
            NOTIFICATION_WARNING_STYLE
        );
        assert_eq!(NotificationLevel::Error.style(), NOTIFICATION_ERROR_STYLE);

        let header = render_header_line(" dipi 0.1.0", 30);
        let plain = strip_ansi_sequences(&header);
        assert!(plain.starts_with(" dipi 0.1.0"), "{plain:?}");
        assert!(!plain.contains("attachment"), "{plain:?}");
        assert!(!plain.contains("Session"), "{plain:?}");
        assert!(!plain.contains(COPIED_NOTICE), "{plain:?}");
    }
    #[test]
    fn phase_activity_status_follows_current_assistant_block_not_old_tool_calls() {
        // Prior turn in the same phase emitted a bash tool call.
        let old_call = ContentBlock::tool_call("c1", "bash", serde_json::json!({"command": "ls"}));
        let mut phase = Phase::default();
        phase.add_assistant(&Entry::Assistant {
            blocks: vec![old_call],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 10,
        });
        // New assistant response is currently streaming thinking blocks.
        phase.add_assistant(&Entry::Assistant {
            blocks: vec![ContentBlock::thinking("分析当前问题")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: true,
            tokens: 0,
        });
        assert_eq!(
            phase_activity_status(&phase, &[]),
            Some(ActivityKind::Thinking)
        );

        // Once output text appears after thinking, show generating response.
        phase.add_assistant(&Entry::Assistant {
            blocks: vec![
                ContentBlock::thinking("分析当前问题"),
                ContentBlock::text("答案"),
            ],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: true,
            tokens: 0,
        });
        assert_eq!(
            phase_activity_status(&phase, &[]),
            Some(ActivityKind::GeneratingResponse)
        );

        // Streaming MCP tool-call arguments show the MCP calling status.
        phase.add_assistant(&Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "m1",
                "mcp__srv__search",
                serde_json::json!({"query": "x"}),
            )],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: true,
            tokens: 0,
        });
        assert_eq!(
            phase_activity_status(&phase, &[]),
            Some(ActivityKind::CallingMcpRequest)
        );

        // An actually running tool overrides the assistant streaming status.
        let entries = vec![
            Entry::Assistant {
                blocks: vec![ContentBlock::tool_call(
                    "c1",
                    "bash",
                    serde_json::json!({"command": "sleep 1"}),
                )],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 10,
            },
            Entry::Tool {
                id: "c1".into(),
                name: "bash".into(),
                args: serde_json::json!({"command": "sleep 1"}),
                status: "running".into(),
                output: String::new(),
                duration_ms: None,
            },
        ];
        let mut running_phase = Phase {
            streaming: false,
            ..Default::default()
        };
        running_phase.tool_entry_indices.push(1);
        assert_eq!(
            phase_activity_status(&running_phase, &entries),
            Some(ActivityKind::CallingCommand)
        );
        // Settled phases do not render an activity status.
        let idle_phase = Phase::default();
        assert_eq!(phase_activity_status(&idle_phase, &[]), None);
    }

    #[test]
    fn waiting_uses_hourglass_and_thinking_uses_circle() {
        let mut phase = Phase {
            streaming: true,
            waiting_for_token: true,
            ..Default::default()
        };
        assert_eq!(
            phase_activity_status(&phase, &[]),
            Some(ActivityKind::WaitingForModel)
        );
        phase.waiting_for_token = false;
        phase.stats.thinking_blocks = 1;
        assert_eq!(
            phase_activity_status(&phase, &[]),
            Some(ActivityKind::Thinking)
        );
    }

    #[test]
    fn layout_prefs_resize_both_dividers_and_persist_roundtrip() {
        let mut prefs = TuiLayoutPrefs::default();
        let defaults = layout_metrics(180, &prefs);
        assert_eq!(
            defaults,
            LayoutMetrics {
                sidebar_w: 28,
                main_w: 119,
                right_w: 32
            }
        );
        // Vertical divider hit zones expand only into the non-main side:
        // sidebar border (29) + 2 sidebar columns; right border (149) + 2 right
        // panel columns. Main columns right next to a border never resize.
        assert_eq!(
            divider_hit_at(29, 10, 180, 40, 2, 0, 0, &prefs),
            Some(ResizeHandle::Sidebar)
        );
        assert_eq!(
            divider_hit_at(27, 10, 180, 40, 2, 0, 0, &prefs),
            Some(ResizeHandle::Sidebar)
        );
        assert_eq!(divider_hit_at(31, 10, 180, 40, 2, 0, 0, &prefs), None);
        assert_eq!(divider_hit_at(25, 10, 180, 40, 2, 0, 0, &prefs), None);
        assert_eq!(
            divider_hit_at(149, 10, 180, 40, 2, 0, 0, &prefs),
            Some(ResizeHandle::Right)
        );
        assert_eq!(divider_hit_at(147, 10, 180, 40, 2, 0, 0, &prefs), None);
        assert_eq!(
            divider_hit_at(151, 10, 180, 40, 2, 0, 0, &prefs),
            Some(ResizeHandle::Right)
        );
        assert_eq!(divider_hit_at(50, 10, 180, 40, 2, 0, 0, &prefs), None);
        // Horizontal input separator is hittable only on its exact visual row so
        // adjacent editor lines / pending-prompt rows remain clickable/copyable.
        let sep_y = transcript_height_for(40, 3, 0, 0) + 2;
        assert_eq!(
            divider_hit_at(100, sep_y, 180, 40, 3, 0, 0, &prefs),
            Some(ResizeHandle::Input)
        );
        let sep_y_with_pending = transcript_height_for(40, 3, 0, 2) + 2 + 2;
        assert_eq!(
            divider_hit_at(100, sep_y_with_pending, 180, 40, 3, 0, 2, &prefs),
            Some(ResizeHandle::Input)
        );
        assert_eq!(
            divider_hit_at(100, sep_y_with_pending - 1, 180, 40, 3, 0, 2, &prefs),
            None
        );
        assert_eq!(
            divider_hit_at(100, sep_y - 1, 180, 40, 3, 0, 0, &prefs),
            None
        );
        assert_eq!(
            divider_hit_at(100, sep_y + 1, 180, 40, 3, 0, 0, &prefs),
            None
        );

        prefs.sidebar_width = Some(40);
        prefs.right_width = Some(20);
        let metrics = layout_metrics(180, &prefs);
        assert_eq!(metrics.sidebar_w, 40);
        assert_eq!(metrics.right_w, 20);
        assert_eq!(metrics.main_w, 180 - 41 - 20);
        assert_eq!(
            divider_hit_at(41, 10, 180, 40, 2, 0, 0, &prefs),
            Some(ResizeHandle::Sidebar)
        );
        assert_eq!(
            divider_hit_at(161, 10, 180, 40, 2, 0, 0, &prefs),
            Some(ResizeHandle::Right)
        );

        // Sidebar still clamps, but the right panel may now grow beyond default 32
        // while keeping the 64-column main content floor when space allows.
        prefs.sidebar_width = Some(999);
        prefs.right_width = Some(999);
        let clamped = layout_metrics(180, &prefs);
        assert_eq!(clamped.sidebar_w, SIDEBAR_MAX_WIDTH);
        assert_eq!(clamped.right_w, 55);
        assert_eq!(clamped.main_w, 64);
        prefs.sidebar_width = Some(1);
        prefs.right_width = Some(0);
        let clamped = layout_metrics(180, &prefs);
        assert_eq!(clamped.sidebar_w, SIDEBAR_MIN_WIDTH);
        assert_eq!(clamped.right_w, 1);
        prefs.sidebar_width = None;
        prefs.right_width = Some(80);
        let wide_right = layout_metrics(200, &prefs);
        assert_eq!(wide_right.right_w, 80);
        assert_eq!(wide_right.sidebar_w, 28);
        assert_eq!(wide_right.main_w, 200 - 29 - 80);

        let dir = std::env::temp_dir().join(format!(
            "dipi-tui-prefs-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("tui-state.json");
        let saved = TuiLayoutPrefs {
            sidebar_width: Some(36),
            right_width: Some(64),
            input_rows: Some(5),
        };
        let state = TuiState {
            layout: saved.clone(),
            ..Default::default()
        };
        save_tui_state_to(&path, &state).unwrap();
        let loaded = load_tui_state_from(&path).layout;
        assert_eq!(loaded.sidebar_width, Some(36));
        assert_eq!(loaded.right_width, Some(64));
        assert_eq!(loaded.input_rows, Some(5));
        // Selection bounds follow the resized panes and exclude both borders
        // plus the rightmost transcript scrollbar gutter column.
        let metrics = layout_metrics(180, &loaded);
        let main_start = metrics.sidebar_w + 2;
        let main_end = metrics.sidebar_w + metrics.main_w;
        assert_eq!(
            selection_pane_bounds_with(main_start, 180, &loaded),
            (main_start, main_end)
        );
        assert_eq!(
            selection_pane_bounds_with(5, 180, &loaded),
            (1, metrics.sidebar_w)
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn scrollbar_geometry_and_drag_mapping() {
        assert_eq!(scrollbar_geometry(10, 20, 0), None);
        let top = scrollbar_geometry(100, 20, 0).unwrap();
        assert_eq!(top.max_top, 80);
        assert_eq!(top.thumb_height, 4);
        assert_eq!(top.thumb_top, 0);
        let middle = scrollbar_geometry(100, 20, 40).unwrap();
        assert_eq!(middle.thumb_top, 8);
        let bottom = scrollbar_geometry(100, 20, 80).unwrap();
        assert_eq!(bottom.thumb_top, 16);
        // Short thumb floor and non-divisible rounding.
        let small = scrollbar_geometry(21, 20, 1).unwrap();
        assert_eq!(small.thumb_height, 19);
        assert_eq!(small.thumb_top, 1);
        // Pointer mapping round-trips thumb positions and clamps at both ends.
        let middle = scrollbar_geometry(100, 20, 40).unwrap();
        assert_eq!(scrollbar_top_for_pointer(&middle, 0, 0), 0);
        assert_eq!(scrollbar_top_for_pointer(&middle, 16, 0), 80);
        assert_eq!(scrollbar_top_for_pointer(&middle, 8, 0), 40);
        assert_eq!(scrollbar_top_for_pointer(&middle, 99, 0), 80);
        assert_eq!(scrollbar_top_for_pointer(&middle, 8, 2), 30);
        // Track cells always reserve the gutter; thumb uses block glyph, track
        // uses a thin vertical line, and active hover/drag recolors the thumb.
        let cells = scrollbar_track_cells(Some(middle), 20, false);
        assert_eq!(cells.len(), 20);
        assert_eq!(cells[7], Some(('│', SCROLLBAR_TRACK_STYLE)));
        assert_eq!(cells[8], Some(('█', SCROLLBAR_THUMB_STYLE)));
        assert_eq!(cells[11], Some(('█', SCROLLBAR_THUMB_STYLE)));
        assert_eq!(cells[12], Some(('│', SCROLLBAR_TRACK_STYLE)));
        let active = scrollbar_track_cells(Some(middle), 20, true);
        assert_eq!(active[8], Some(('█', BOLD_CYAN)));
        assert!(
            scrollbar_track_cells(None, 5, false)
                .iter()
                .all(Option::is_none)
        );
        assert_eq!(transcript_content_width(119), 118);
        assert_eq!(transcript_content_width(1), 1);
    }

    #[test]
    fn later_thinking_phase_does_not_emit_spurious_zero_modified_summary() {
        let entries = vec![
            Entry::User {
                text: "write".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![
                    ContentBlock::text("writing"),
                    ContentBlock::tool_call("c1", "write", json!({"path": "a.txt"})),
                ],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 4,
            },
            Entry::Tool {
                id: "c1".into(),
                name: "write".into(),
                args: json!({"path": "a.txt"}),
                status: "done".into(),
                output: "ok".into(),
                duration_ms: Some(1),
            },
            Entry::Assistant {
                blocks: vec![
                    ContentBlock::thinking("finish thought"),
                    ContentBlock::text("final answer"),
                ],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 3,
            },
        ];
        let built = build_transcript(&entries, 120, false, &HashMap::new(), false);
        let text: String = built
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("✎ 1 file modified"), "{text}");
        assert!(!text.contains("0 files modified"), "{text}");
        assert!(text.contains("◌ 1 thinking block"), "{text}");
        assert!(text.contains("final answer"), "{text}");
    }

    #[test]
    fn pure_text_phase_does_not_emit_misleading_zero_modified_summary() {
        let entries = vec![
            Entry::User {
                text: "hello".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::text("plain answer")],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 42,
            },
        ];
        let built = build_transcript(&entries, 100, false, &HashMap::new(), false);
        let text: String = built
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("plain answer"), "{text}");
        assert!(!text.contains("files modified"), "{text}");
        assert!(built.fold_blocks.is_empty());

        // A process phase still reports modified files and tokens.
        let entries = vec![
            Entry::User {
                text: "write".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![
                    ContentBlock::text("working"),
                    ContentBlock::tool_call("c1", "write", json!({"path": "a/../b.txt"})),
                ],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 10,
            },
            Entry::Tool {
                id: "c1".into(),
                name: "write".into(),
                args: json!({"path": "b.txt"}),
                status: "done".into(),
                output: "ok".into(),
                duration_ms: Some(1),
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::text("final")],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
        ];
        let built = build_transcript(&entries, 120, false, &HashMap::new(), false);
        let text: String = built
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("✎ 1 file modified"), "{text}");
        assert!(text.contains("∑ 10 tokens"), "{text}");
        assert!(!text.contains("0 files modified"), "{text}");
        assert_eq!(
            normalize_modified_path("./a//b/../c.txt").as_deref(),
            Some("a/c.txt")
        );
        assert_eq!(
            normalize_modified_path("a/./b.txt").as_deref(),
            Some("a/b.txt")
        );
        assert_eq!(
            normalize_modified_path("\\tmp\\x\\..\\y.txt").as_deref(),
            Some("/tmp/y.txt")
        );
    }

    #[test]
    fn pinned_scroll_stays_fixed_when_new_output_arrives_and_jump_bottom_resumes_follow() {
        let transcript_h = 20;
        let len = 100usize;
        let pinned_top = 50usize;
        let scroll = scroll_offset_for_pinned_top(len, transcript_h, pinned_top);
        let (view_start, view_end, _) = layout_viewport(len, &[], &[], transcript_h, scroll);
        assert_eq!(view_start, pinned_top);
        assert_eq!(view_end - view_start, transcript_h);

        // New streamed output grows the transcript, but the viewport stays anchored.
        let grown = 130usize;
        let scroll_after = scroll_offset_for_pinned_top(grown, transcript_h, pinned_top);
        let (view_start2, _, _) = layout_viewport(grown, &[], &[], transcript_h, scroll_after);
        assert_eq!(view_start2, pinned_top);

        // Explicit jump-to-bottom uses zero offset and follows new lines.
        let (bottom_start, bottom_end, _) = layout_viewport(grown, &[], &[], transcript_h, 0);
        assert_eq!(bottom_start, grown - transcript_h);
        assert_eq!(bottom_end, grown);
        assert_eq!(transcript_height_for(40, 1, 0, 0), 36);
        assert_eq!(transcript_height_for(40, 1, 0, 3), 33);
        assert!(matches!(parse_csi_sequence("1;5F"), Some(Key::JumpBottom)));
        assert!(matches!(
            parse_csi_sequence("<35;10;5M"),
            Some(Key::MouseMove { x: 10, y: 5 })
        ));
    }

    #[test]
    fn question_modal_rows_always_end_with_custom_input_option() {
        let mut modal = QuestionModal {
            question_id: "q1".into(),
            question: "Which option should I use?".into(),
            options: vec!["Option A".into(), "Option B".into()],
            selected: 0,
            input_mode: false,
            input: String::new(),
        };
        let rows = build_question_modal_rows(&modal, 80);
        let text: Vec<String> = rows.iter().map(|(t, _, _)| t.clone()).collect();
        assert!(
            text.iter()
                .any(|t| t.contains("Which option should I use?"))
        );
        assert!(text.iter().any(|t| t.contains("Option A")));
        assert!(text.iter().any(|t| t.contains("Option B")));
        assert!(
            text.iter()
                .any(|t| t.contains("✎ Other (type your own answer)"))
        );
        // Option rows are clickable; last clickable row is the custom option.
        let clickable: Vec<usize> = rows.iter().filter_map(|(_, _, hit)| *hit).collect();
        assert_eq!(clickable, vec![0, 1, 2]);
        assert_eq!(
            rows.iter()
                .find(|(t, _, _)| t.contains("✎ Other"))
                .and_then(|(_, _, hit)| *hit),
            Some(2)
        );
        // Selecting the custom row and entering input shows the typed answer.
        modal.selected = 2;
        modal.input_mode = true;
        modal.input = "我的答案".into();
        let rows = build_question_modal_rows(&modal, 80);
        let text: Vec<String> = rows.iter().map(|(t, _, _)| t.clone()).collect();
        assert!(text.iter().any(|t| t.contains("✎ Other: 我的答案")));
        assert!(text.iter().any(|t| t.contains("✎ > 我的答案█")));
        // Narrow widths still render without overflow.
        for (line, _, _) in build_question_modal_rows(&modal, 24) {
            assert!(display_width(&line) <= 24, "{line:?}");
        }
    }

    #[test]
    fn short_command_and_one_line_output_are_folded_by_default_too() {
        let entries = vec![
            Entry::User {
                text: "run".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::tool_call(
                    "c1",
                    "bash",
                    json!({"command": "echo hi"}),
                )],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
            Entry::Tool {
                id: "c1".into(),
                name: "bash".into(),
                args: json!({"command": "echo hi"}),
                status: "done".into(),
                output: "hi".into(),
                duration_ms: Some(1),
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::text("done")],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
        ];
        let built = build_transcript_with_tool_overrides(
            &entries,
            80,
            true,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            false,
        );
        let text: String = built
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("  ▸ ✓ bash("), "{text}");
        assert!(text.contains("1 line output"), "{text}");
        assert!(
            !text.lines().any(|l| l.trim() == "hi"),
            "short output should stay folded: {text}"
        );
        let key = built
            .tool_fold_lines
            .iter()
            .find_map(|(idx, key)| {
                built
                    .lines
                    .get(*idx)
                    .filter(|l| l.plain_text().contains("bash"))
                    .map(|_| *key)
            })
            .expect("short bash fold line");
        let mut overrides = HashMap::new();
        overrides.insert(key, true);
        let expanded = build_transcript_with_tool_overrides(
            &entries,
            80,
            true,
            &HashMap::new(),
            &overrides,
            &HashMap::new(),
            false,
        );
        let expanded_text: String = expanded
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(expanded_text.contains("    ⌘ bash("), "{expanded_text}");
        assert!(
            expanded_text.contains(&format!("{OUTPUT_PREFIX}hi")),
            "{expanded_text}"
        );
    }

    #[test]
    fn editor_highlights_file_reference_tokens() {
        let line: Vec<char> = "@src/main.rs 中文 @未完成/路径 me@example.com @a @b"
            .chars()
            .collect();
        let ranges = file_reference_char_ranges(&line);
        let texts: Vec<String> = ranges
            .iter()
            .map(|(start, end)| line[*start..*end].iter().collect())
            .collect();
        assert_eq!(texts, vec!["@src/main.rs", "@未完成/路径", "@a", "@b"]);
        let visible: String = line.iter().collect();
        let ansi =
            render_editor_line_ansi("> ", &line, 0, &visible, CYAN, EDITOR_FILE_REF_STYLE, 80);
        assert_eq!(strip_ansi_sequences(&ansi), format!("> {visible}"));
        assert!(ansi.contains(EDITOR_FILE_REF_STYLE), "{ansi:?}");
        assert!(ansi.contains(CYAN), "{ansi:?}");
        // Highlighting wraps by logical char offset and leaves the raw text/copy clean.
        let prefix_text = "@verylongpath/with/中文";
        let wrapped_line: Vec<char> = prefix_text.chars().collect();
        let visuals = wrap_editor_lines(std::slice::from_ref(&wrapped_line), 6);
        let first_visible = editor_visual_text(&wrapped_line, &visuals[0]);
        let first_ansi = render_editor_line_ansi(
            "> ",
            &wrapped_line,
            visuals[0].start,
            &first_visible,
            CYAN,
            EDITOR_FILE_REF_STYLE,
            20,
        );
        let second_visible = editor_visual_text(&wrapped_line, &visuals[1]);
        let second_ansi = render_editor_line_ansi(
            "  ",
            &wrapped_line,
            visuals[1].start,
            &second_visible,
            CYAN,
            EDITOR_FILE_REF_STYLE,
            20,
        );
        assert!(first_ansi.contains(EDITOR_FILE_REF_STYLE));
        assert!(second_ansi.contains(EDITOR_FILE_REF_STYLE));
        assert_eq!(
            strip_ansi_sequences(&first_ansi),
            format!("> {first_visible}")
        );
        assert_eq!(
            strip_ansi_sequences(&second_ansi),
            format!("  {second_visible}")
        );
        // Email-like @ is not highlighted; editor raw lines are unchanged.
        let email: Vec<char> = "mail me@example.com".chars().collect();
        assert!(file_reference_char_ranges(&email).is_empty());
        assert_eq!(line.iter().collect::<String>(), visible);
    }

    #[test]
    fn editor_wraps_by_display_width_and_maps_cursor_visual_rows() {
        let lines = vec![
            "你好世界abcd".chars().collect::<Vec<char>>(),
            "second".chars().collect::<Vec<char>>(),
        ];
        // content width 6: "你好世" (6 cells), "界abcd" (6), then logical line 2.
        let visuals = wrap_editor_lines(&lines, 6);
        assert_eq!(visuals.len(), 3);
        assert_eq!(editor_visual_text(&lines[0], &visuals[0]), "你好世");
        assert_eq!(editor_visual_text(&lines[0], &visuals[1]), "界abcd");
        assert_eq!(visuals[1].line_idx, 0);
        assert!(!visuals[1].is_first);
        assert_eq!(editor_visual_text(&lines[1], &visuals[2]), "second");
        assert_eq!(visuals[2].line_idx, 1);
        // Cursor at char boundary 3 is at start of second visual row.
        let (idx, cells) = editor_cursor_visual(&visuals, &lines, 0, 3);
        assert_eq!(idx, 1);
        assert_eq!(cells, 0);
        let (idx, cells) = editor_cursor_visual(&visuals, &lines, 0, 2);
        assert_eq!(idx, 0);
        assert_eq!(cells, 4);
        let (idx, cells) = editor_cursor_visual(&visuals, &lines, 0, 7);
        assert_eq!(idx, 1);
        assert_eq!(cells, 5);
        // Auto height grows with wrapped rows but capped, while manual override wins.
        assert_eq!(editor_visible_rows(1, None, 40), 1);
        assert_eq!(editor_visible_rows(5, None, 40), 5);
        assert_eq!(editor_visible_rows(20, None, 40), AUTO_EDITOR_MAX_ROWS);
        assert_eq!(editor_visible_rows(5, Some(3), 40), 3);
        assert_eq!(editor_visible_rows(5, Some(999), 40), 36);
        assert_eq!(input_rows_from_drag_y(35, 40, 1, 0), 3);
        assert_eq!(input_rows_from_drag_y(39, 40, 1, 0), 1);
        assert_eq!(input_rows_from_drag_y(34, 40, 2, 0), 3);
        assert_eq!(input_rows_from_drag_y(38, 40, 2, 0), 1);
    }

    #[test]
    fn user_prompt_renders_light_orange_box_with_triple_arrow_prefix() {
        let entries = vec![Entry::User {
            text: "hello prompt world".into(),
            image_count: 0,
        }];
        let built = build_transcript(&entries, 30, false, &HashMap::new(), false);
        let text: Vec<String> = built.lines.iter().map(|l| l.plain_text()).collect();
        // Padding rows + wrapped content rows are all full width and styled.
        assert!(text.iter().any(|l| l.starts_with(">>> hello prompt")));
        for line in &built.lines {
            let t = line.plain_text();
            if t.is_empty() {
                continue;
            }
            assert_eq!(
                display_width(&t),
                30,
                "prompt block should fill width: {t:?}"
            );
            assert!(
                line.segments.iter().all(|(_, style)| style == PROMPT_STYLE),
                "prompt line should use prompt background style: {line:?}"
            );
        }
        let ansi = built
            .lines
            .iter()
            .map(|l| l.to_ansi_with_frame(30, 0, true))
            .collect::<String>();
        assert!(ansi.contains("48;5;215"), "light orange background missing");
        assert!(ansi.contains(">>> hello prompt"));
        // The box has a background padding row before/after the wrapped text.
        assert!(
            built
                .lines
                .iter()
                .filter(|l| l.plain_text().trim().is_empty())
                .count()
                >= 2
        );
        // Divider hover indicator helper.
        let sep = divider_line_ansi(5, Some(2));
        assert!(strip_ansi_sequences(&sep).contains("↕"));
        assert_eq!(display_width(&strip_ansi_sequences(&sep)), 5);
    }

    #[test]
    fn long_user_prompts_fold_to_six_lines_and_expand() {
        let long = (1..=20)
            .map(|i| format!("prompt line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let entries = vec![Entry::User {
            text: long.clone(),
            image_count: 0,
        }];
        let collapsed = build_transcript_with_all_overrides(
            &entries,
            80,
            false,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            false,
        );
        let text = collapsed
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains(">>> prompt line 1"), "{text}");
        assert!(text.contains("    prompt line 5"), "{text}");
        assert!(!text.contains("prompt line 6"), "{text}");
        assert!(text.contains("    ▸ … 15 more lines"), "{text}");
        // The six visible prompt content rows are the five lines + fold hint.
        let box_rows = collapsed
            .lines
            .iter()
            .filter(|line| {
                line.segments.iter().all(|(_, style)| style == PROMPT_STYLE)
                    && !line.plain_text().trim().is_empty()
            })
            .count();
        assert_eq!(box_rows, 6, "{text}");
        assert!(!collapsed.prompt_fold_lines.is_empty());
        assert!(
            collapsed
                .prompt_fold_lines
                .values()
                .all(|index| *index == 0)
        );

        let mut prompt_overrides = HashMap::new();
        prompt_overrides.insert(0usize, true);
        let expanded = build_transcript_with_all_overrides(
            &entries,
            80,
            false,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &prompt_overrides,
            false,
        );
        let expanded_text = expanded
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(expanded_text.contains("prompt line 20"), "{expanded_text}");
        assert!(!expanded_text.contains("more lines"), "{expanded_text}");

        // Short prompts never fold.
        let short = vec![Entry::User {
            text: "short\nprompt".into(),
            image_count: 0,
        }];
        let short_built = build_transcript(&short, 80, false, &HashMap::new(), false);
        assert!(short_built.prompt_fold_lines.is_empty());
        let short_text: String = short_built
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(short_text.contains("    prompt"), "{short_text}");
    }

    #[test]
    fn folded_prompt_keeps_cjk_width_and_image_count_status() {
        let long_cjk = "中文测试内容 ".repeat(80);
        let entries = vec![Entry::User {
            text: long_cjk,
            image_count: 2,
        }];
        let built = build_transcript(&entries, 32, false, &HashMap::new(), false);
        for line in &built.lines {
            let text = line.plain_text();
            if text.is_empty() {
                continue;
            }
            assert!(
                display_width(&text) <= 32,
                "prompt row overflow: {text:?} width {}",
                display_width(&text)
            );
        }
        let text = built
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("more"), "{text}");
        assert!(text.contains("[2 image(s)]"), "{text}");
        assert!(!built.prompt_fold_lines.is_empty());

        let mut prompt_overrides = HashMap::new();
        prompt_overrides.insert(0usize, true);
        let expanded = build_transcript_with_all_overrides(
            &entries,
            32,
            false,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &prompt_overrides,
            false,
        );
        let expanded_text = expanded
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            expanded_text.contains("    [2 image attachment(s)]"),
            "{expanded_text}"
        );
    }

    #[test]
    fn thinking_blocks_fold_individually_with_live_and_done_labels() {
        let streaming_entries = vec![
            Entry::User {
                text: "think".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::thinking("streamed thought")],
                stop_reason: StopReason::Pending,
                error_message: None,
                streaming: true,
                tokens: 0,
            },
        ];
        let live = build_transcript(&streaming_entries, 120, true, &HashMap::new(), false);
        let live_text: String = live
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(live_text.contains("  ▸ ◌ Thinking …"), "{live_text}");
        assert!(!live_text.contains("streamed thought"), "{live_text}");
        // The live activity status is reported as icon+label in the fixed footer,
        // never as a scrollable transcript text line.
        assert_eq!(live.activity_status, Some(ActivityKind::Thinking));
        assert_eq!(live_text.matches("Thinking …").count(), 1, "{live_text}");
        assert!(!live_text.contains("  ◌ Thinking"));
        let live_key = *live
            .thinking_fold_lines
            .values()
            .next()
            .expect("live thinking key");
        let mut thinking_overrides = HashMap::new();
        thinking_overrides.insert(live_key, true);
        let live_expanded = build_transcript_with_tool_overrides(
            &streaming_entries,
            120,
            true,
            &HashMap::new(),
            &HashMap::new(),
            &thinking_overrides,
            false,
        );
        let live_expanded_text: String = live_expanded
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            live_expanded_text.contains("  ▾ ◌ Thinking …"),
            "{live_expanded_text}"
        );
        assert!(
            live_expanded_text.contains(&format!("{NESTED_THINKING_PREFIX}streamed thought")),
            "{live_expanded_text}"
        );
        assert_eq!(
            live_expanded_text.matches("Thinking …").count(),
            1,
            "only the child fold summary keeps an ellipsis; footer is icon+label: {live_expanded_text}"
        );
        assert_eq!(live_expanded.activity_status, Some(ActivityKind::Thinking));
        let body_line = live_expanded
            .lines
            .iter()
            .find(|l| l.plain_text().contains("streamed thought"))
            .unwrap();
        assert_eq!(
            body_line.copy_prefix_width,
            display_width(NESTED_THINKING_PREFIX)
        );

        let done_entries = vec![
            Entry::User {
                text: "think".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::thinking("streamed thought")],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 10,
            },
        ];
        let done = build_transcript(&done_entries, 120, true, &HashMap::new(), false);
        let done_text: String = done
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(done_text.contains("  ▸ ◌ Thinking"), "{done_text}");
        assert!(!done_text.contains("streamed thought"), "{done_text}");
        // Same stable key expands the completed block after streaming finished.
        let done_expanded = build_transcript_with_tool_overrides(
            &done_entries,
            120,
            true,
            &HashMap::new(),
            &HashMap::new(),
            &thinking_overrides,
            false,
        );
        let done_expanded_text: String = done_expanded
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            done_expanded_text.contains("  ▾ ◌ Thinking"),
            "{done_expanded_text}"
        );
        assert!(
            done_expanded_text.contains(&format!("{NESTED_THINKING_PREFIX}streamed thought")),
            "{done_expanded_text}"
        );
    }

    #[test]
    fn selection_copy_strips_ui_prefix_without_destroying_content_indent() {
        let frame = vec![
            "        First line".to_string(),
            "        second line".to_string(),
            "            indented share".to_string(),
        ];
        let selection = TextSelection {
            anchor: ScreenPos { row: 1, col: 1 },
            focus: ScreenPos { row: 3, col: 40 },
            finished: false,
            min_col: 1,
            max_col: 40,
        };
        // Main content starts at screen column 1 in this fixture; UI prefix width 8
        // means columns 1..=8 are decoration and content starts at column 9.
        let prefixes = vec![9, 9, 9];
        let text = extract_selected_text_with_prefixes(&frame, &selection, &prefixes);
        assert_eq!(text, "First line\nsecond line\n    indented share");
        // Starting the selection inside the content does not eat its leading chars.
        let inner = TextSelection {
            anchor: ScreenPos { row: 1, col: 10 },
            focus: ScreenPos { row: 1, col: 19 },
            finished: false,
            min_col: 1,
            max_col: 40,
        };
        assert_eq!(
            extract_selected_text_with_prefixes(&frame, &inner, &prefixes),
            "irst line"
        );
    }

    #[test]
    fn thinking_copy_joins_soft_wraps_and_keeps_paragraph_breaks() {
        let frame = vec![
            "        alpha beta ".to_string(),
            "        gamma".to_string(),
            "        ".to_string(),
            "        second paragraph".to_string(),
        ];
        let selection = TextSelection {
            anchor: ScreenPos { row: 1, col: 1 },
            focus: ScreenPos { row: 4, col: 40 },
            finished: false,
            min_col: 1,
            max_col: 40,
        };
        let prefixes = vec![9, 9, 9, 9];
        let content_ends = vec![19, 13, 0, 24];
        let join_previous = vec![false, true, false, false];
        let text = extract_selected_text_with_metadata(
            &frame,
            &selection,
            &prefixes,
            &content_ends,
            &join_previous,
            &[],
            &[],
        );
        assert_eq!(text, "alpha beta gamma\n\nsecond paragraph");
        // Partial selection starting on a soft-wrapped row still joins forward
        // without leading/trailing newlines.
        let partial = TextSelection {
            anchor: ScreenPos { row: 2, col: 9 },
            focus: ScreenPos { row: 2, col: 14 },
            finished: false,
            min_col: 1,
            max_col: 40,
        };
        assert_eq!(
            extract_selected_text_with_metadata(
                &frame,
                &partial,
                &prefixes,
                &content_ends,
                &join_previous,
                &[],
                &[]
            ),
            "gamma"
        );
    }

    #[test]
    fn input_editor_copy_matches_thinking_clean_wrap_and_padding_behavior() {
        // main_x = 0 => editor content starts at screen column 3 after `> `/`  `.
        let frame = vec![
            "> abcd       ".to_string(),
            "   ef        ".to_string(),
            "> gh         ".to_string(),
        ];
        let selection = TextSelection {
            anchor: ScreenPos { row: 1, col: 1 },
            focus: ScreenPos { row: 3, col: 20 },
            finished: false,
            min_col: 1,
            max_col: 20,
        };
        // `abcd` + soft-wrapped ` ef` (real leading space preserved, no newline),
        // then logical newline + `gh ` (real trailing space preserved, padding
        // after the real content excluded).
        let prefixes = vec![3, 3, 3];
        let content_ends = vec![6, 5, 5];
        let join_previous = vec![false, true, false];
        let text = extract_selected_text_with_metadata(
            &frame,
            &selection,
            &prefixes,
            &content_ends,
            &join_previous,
            &[],
            &[],
        );
        assert_eq!(text, "abcd ef\ngh ");
    }

    #[test]
    fn editor_selection_maps_wrapped_rows_and_deletes_whole_selection() {
        let mut editor = Editor::new();
        editor.set_text("abcdef\nxy");
        let visuals = wrap_editor_lines(&editor.lines, 3);
        assert_eq!(visuals.len(), 3);
        let content_start = 31usize;
        let rows: Vec<EditorRowGeometry> = visuals
            .iter()
            .enumerate()
            .map(|(offset, visual)| {
                let visible = editor_visual_text(&editor.lines[visual.line_idx], visual);
                EditorRowGeometry {
                    screen_row: 10 + offset,
                    line_idx: visual.line_idx,
                    start: visual.start,
                    end: visual.end,
                    content_start_col: content_start,
                    content_width: display_width(&visible),
                }
            })
            .collect();
        // Select `b` through `e` across the soft wrap.
        let wrapped_sel = TextSelection {
            anchor: ScreenPos {
                row: 10,
                col: content_start + 1,
            },
            focus: ScreenPos {
                row: 11,
                col: content_start + 2,
            },
            finished: true,
            min_col: 1,
            max_col: 80,
        };
        let (start, end) = editor_selection_char_range(&wrapped_sel, &rows, &editor.lines)
            .expect("wrapped editor selection");
        assert_eq!(start, (0, 1));
        assert_eq!(end, (0, 6));
        editor.delete_range(start.0, start.1, end.0, end.1);
        assert_eq!(editor.text(), "a\nxy");

        // Select from `b` on line 0 through `y` on line 1; deleting removes the
        // logical newline as well, and places the cursor after `a`.
        let mut editor = Editor::new();
        editor.set_text("abcdef\nxy");
        let visuals = wrap_editor_lines(&editor.lines, 3);
        let rows: Vec<EditorRowGeometry> = visuals
            .iter()
            .enumerate()
            .map(|(offset, visual)| {
                let visible = editor_visual_text(&editor.lines[visual.line_idx], visual);
                EditorRowGeometry {
                    screen_row: 10 + offset,
                    line_idx: visual.line_idx,
                    start: visual.start,
                    end: visual.end,
                    content_start_col: content_start,
                    content_width: display_width(&visible),
                }
            })
            .collect();
        let multiline_sel = TextSelection {
            anchor: ScreenPos {
                row: 10,
                col: content_start + 1,
            },
            focus: ScreenPos {
                row: 12,
                col: content_start + 1,
            },
            finished: true,
            min_col: 1,
            max_col: 80,
        };
        let (start, end) = editor_selection_char_range(&multiline_sel, &rows, &editor.lines)
            .expect("multiline editor selection");
        assert_eq!(start, (0, 1));
        assert_eq!(end, (1, 2));
        editor.delete_range(start.0, start.1, end.0, end.1);
        assert_eq!(editor.text(), "a");
        assert_eq!((editor.row, editor.col), (0, 1));
    }

    #[test]
    fn editor_selection_includes_double_width_characters_whole() {
        let lines = vec![vec!['你', '好', 'x']];
        let rows = vec![EditorRowGeometry {
            screen_row: 1,
            line_idx: 0,
            start: 0,
            end: 3,
            content_start_col: 10,
            content_width: 5,
        }];
        let selection = TextSelection {
            anchor: ScreenPos { row: 1, col: 11 },
            focus: ScreenPos { row: 1, col: 11 },
            finished: true,
            min_col: 1,
            max_col: 40,
        };
        assert_eq!(
            editor_selection_char_range(&selection, &rows, &lines),
            Some(((0, 0), (0, 1)))
        );
        let selection = TextSelection {
            anchor: ScreenPos { row: 1, col: 12 },
            focus: ScreenPos { row: 1, col: 13 },
            finished: true,
            min_col: 1,
            max_col: 40,
        };
        assert_eq!(
            editor_selection_char_range(&selection, &rows, &lines),
            Some(((0, 1), (0, 2)))
        );
    }

    #[test]
    fn editor_click_maps_to_visible_character_cursor_position() {
        let lines = vec![vec!['a', 'b', 'c', 'd', 'e', 'f'], vec!['你', '好', 'x']];
        let rows = vec![
            EditorRowGeometry {
                screen_row: 20,
                line_idx: 0,
                start: 0,
                end: 3,
                content_start_col: 31,
                content_width: 3,
            },
            EditorRowGeometry {
                screen_row: 21,
                line_idx: 0,
                start: 3,
                end: 6,
                content_start_col: 31,
                content_width: 3,
            },
            EditorRowGeometry {
                screen_row: 22,
                line_idx: 1,
                start: 0,
                end: 3,
                content_start_col: 31,
                content_width: 5,
            },
        ];
        // Click outside the bordered main-content columns is ignored.
        assert_eq!(
            editor_cursor_at_screen_pos(29, 20, &rows, &lines, 30, 93),
            None
        );
        assert_eq!(
            editor_cursor_at_screen_pos(94, 20, &rows, &lines, 30, 93),
            None
        );
        // Main-content prefix/padding and character cells on the first visual row.
        assert_eq!(
            editor_cursor_at_screen_pos(30, 20, &rows, &lines, 30, 93),
            Some((0, 0))
        );
        assert_eq!(
            editor_cursor_at_screen_pos(31, 20, &rows, &lines, 30, 93),
            Some((0, 0))
        );
        assert_eq!(
            editor_cursor_at_screen_pos(33, 20, &rows, &lines, 30, 93),
            Some((0, 2))
        );
        assert_eq!(
            editor_cursor_at_screen_pos(90, 20, &rows, &lines, 30, 93),
            Some((0, 3))
        );
        // Continuation row maps into the same logical line at its wrap offset.
        assert_eq!(
            editor_cursor_at_screen_pos(31, 21, &rows, &lines, 30, 93),
            Some((0, 3))
        );
        assert_eq!(
            editor_cursor_at_screen_pos(34, 21, &rows, &lines, 30, 93),
            Some((0, 6))
        );
        // CJK: left cell is before the character, right cell is after it.
        assert_eq!(
            editor_cursor_at_screen_pos(31, 22, &rows, &lines, 30, 93),
            Some((1, 0))
        );
        assert_eq!(
            editor_cursor_at_screen_pos(32, 22, &rows, &lines, 30, 93),
            Some((1, 1))
        );
        assert_eq!(
            editor_cursor_at_screen_pos(35, 22, &rows, &lines, 30, 93),
            Some((1, 2))
        );
        assert_eq!(
            editor_cursor_at_screen_pos(36, 22, &rows, &lines, 30, 93),
            Some((1, 3))
        );
    }

    #[test]
    fn thinking_renderer_marks_only_soft_wrapped_rows_for_copy_join() {
        let mut lines = Vec::new();
        render_thinking_lines(
            &mut lines,
            "abcdefghijklmnopqrstuvwxyz\nsecond line",
            24,
            MAGENTA,
        );
        assert_eq!(lines.len(), 3);
        assert!(!lines[0].copy_join_previous);
        assert!(lines[1].copy_join_previous);
        assert!(!lines[2].copy_join_previous);
        assert_eq!(lines[0].plain_text().trim_end(), "      · abcdefghijklmnop");
        assert_eq!(lines[1].plain_text().trim_end(), "        qrstuvwxyz");
        assert_eq!(lines[2].plain_text().trim_end(), "        second line");
    }

    #[test]
    fn command_block_has_generating_running_done_headers_and_keeps_expanded_header() {
        let generating_entries = vec![
            Entry::User {
                text: "run".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::tool_call(
                    "g1",
                    "bash",
                    json!({"command": "echo hi"}),
                )],
                stop_reason: StopReason::Pending,
                error_message: None,
                streaming: true,
                tokens: 0,
            },
        ];
        let built = build_transcript(&generating_entries, 120, true, &HashMap::new(), false);
        let text: String = built
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("    ▸ ⌘ bash({\"command\":\"echo hi\"}) [generating]"),
            "{text}"
        );
        assert!(
            !text
                .lines()
                .any(|l| l.starts_with(&format!("{NESTED_CONTENT_INDENT}⌘ bash("))),
            "generating call must not auto-expand: {text}"
        );
        let key = *built
            .tool_fold_lines
            .values()
            .next()
            .expect("generating fold key");
        let mut overrides = HashMap::new();
        overrides.insert(key, true);
        let expanded = build_transcript_with_tool_overrides(
            &generating_entries,
            120,
            true,
            &HashMap::new(),
            &overrides,
            &HashMap::new(),
            false,
        );
        let expanded_text: String = expanded
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            expanded_text.contains("    ▾ ⌘ bash [generating]"),
            "{expanded_text}"
        );
        assert!(
            expanded_text
                .lines()
                .any(|l| l.starts_with("      ⌘ bash({\"command\":\"echo hi\"})")),
            "{expanded_text}"
        );

        let with_tool = |status: &str, duration_ms: Option<u64>, output: &str| {
            vec![
                Entry::User {
                    text: "run".into(),
                    image_count: 0,
                },
                Entry::Assistant {
                    blocks: vec![ContentBlock::tool_call(
                        "g1",
                        "bash",
                        json!({"command": "echo hi"}),
                    )],
                    stop_reason: StopReason::ToolUse,
                    error_message: None,
                    streaming: false,
                    tokens: 5,
                },
                Entry::Tool {
                    id: "g1".into(),
                    name: "bash".into(),
                    args: json!({"command": "echo hi"}),
                    status: status.into(),
                    output: output.into(),
                    duration_ms,
                },
            ]
        };
        let running_entries = with_tool("running", None, "");
        let running = build_transcript_with_tool_overrides(
            &running_entries,
            120,
            true,
            &HashMap::new(),
            &overrides,
            &HashMap::new(),
            false,
        );
        let running_text: String = running
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            running_text.contains("    ▾ ⌘ bash [running]"),
            "{running_text}"
        );
        assert_eq!(
            running
                .tool_fold_lines
                .values()
                .next()
                .copied()
                .expect("running key"),
            key,
            "generating/running keys should match"
        );

        let done_entries = with_tool("done", Some(82), "hi");
        let done = build_transcript_with_tool_overrides(
            &done_entries,
            120,
            true,
            &HashMap::new(),
            &overrides,
            &HashMap::new(),
            false,
        );
        let done_text: String = done
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            done_text.contains("    ▾ ✓ bash [done (82ms)]"),
            "{done_text}"
        );
        assert!(done_text.contains("      ↳ bash result:"), "{done_text}");
        assert!(
            done_text.contains(&format!("{OUTPUT_PREFIX}hi")),
            "{done_text}"
        );

        let collapsed = build_transcript(&done_entries, 120, true, &HashMap::new(), false);
        let collapsed_text: String = collapsed
            .lines
            .iter()
            .map(|l| l.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            collapsed_text
                .contains("    ▸ ✓ bash({\"command\":\"echo hi\"}) [done (82ms)] · 1 line output"),
            "{collapsed_text}"
        );
    }

    #[test]
    fn sidebar_sessions_show_streaming_and_unread_markers_within_width() {
        let session = SessionChoice {
            path: PathBuf::from("/tmp/sessions/session.jsonl"),
            id: "abcdef123456".into(),
            cwd: "/tmp".into(),
            name: Some("A very long session title".into()),
            workspace_name: None,
            message_count: 3,
            first_message: "hello".into(),
            created: String::new(),
            streaming: true,
        };
        let flags = "⠋ •";
        let (streaming_unread, _) = sidebar_session_text(&session, 28, false, true, "⠋", false);
        assert_eq!(display_width(&streaming_unread), 28, "{streaming_unread:?}");
        assert!(streaming_unread.starts_with(" ○ "), "{streaming_unread:?}");
        assert!(
            streaming_unread.ends_with(&format!("{flags}  ")),
            "{streaming_unread:?}"
        );
        assert!(
            !streaming_unread.contains("[streaming]"),
            "{streaming_unread:?}"
        );
        let spinner_col = display_width(&streaming_unread[..streaming_unread.find('⠋').unwrap()]);
        assert_eq!(spinner_col, 28 - 2 - display_width(flags));

        let short = SessionChoice {
            name: Some("Hi".into()),
            ..session.clone()
        };
        let (short_text, _) = sidebar_session_text(&short, 28, false, true, "⠋", false);
        assert!(short_text.starts_with(" ○ Hi "), "{short_text:?}");
        assert!(!short_text.contains("Hi⠋"), "{short_text:?}");
        assert!(
            short_text.ends_with(&format!("{flags}  ")),
            "{short_text:?}"
        );
        let short_spinner_col = display_width(&short_text[..short_text.find('⠋').unwrap()]);
        assert_eq!(short_spinner_col, 28 - 2 - display_width(flags));
        let labeled = SessionChoice {
            name: Some("Work".into()),
            workspace_name: Some("backend".into()),
            ..session.clone()
        };
        let (labeled_text, _) = sidebar_session_text(&labeled, 28, false, false, "⠋", false);
        assert!(
            labeled_text.starts_with(" ○ Work [backend] "),
            "{labeled_text:?}"
        );
        assert_eq!(display_width(&labeled_text), 28);
        let (unlabeled_text, _) = sidebar_session_text(&short, 28, false, false, "⠋", false);
        assert!(!unlabeled_text.contains('['), "{unlabeled_text:?}");

        let (stream_only, _) = sidebar_session_text(&session, 28, false, false, "⠋", false);
        assert!(stream_only.ends_with("⠋  "), "{stream_only:?}");
        assert_eq!(
            display_width(&stream_only[..stream_only.find('⠋').unwrap()]),
            28 - 2 - 1
        );
        let (unread_only, _) = sidebar_session_text(&session, 28, false, true, "⠋", false);
        assert!(unread_only.ends_with("•  "), "{unread_only:?}");
        assert_eq!(
            display_width(&unread_only[..unread_only.find('•').unwrap()]),
            28 - 2 - 1
        );

        let (narrow, _) = sidebar_session_text(&session, 8, false, true, "⠋", false);
        assert_eq!(display_width(&narrow), 8, "{narrow:?}");
        assert!(narrow.contains('⠋') && narrow.contains('•'), "{narrow:?}");

        let current = SessionChoice {
            streaming: false,
            ..session.clone()
        };
        let (current_text, _) = sidebar_session_text(&current, 28, true, false, "⠋", false);
        assert_eq!(display_width(&current_text), 28, "{current_text:?}");
        assert!(current_text.starts_with(" ● "), "{current_text:?}");
        assert!(!current_text.contains('⠋'), "{current_text:?}");
        assert!(!current_text.contains("[streaming]"), "{current_text:?}");
        assert!(!current_text.contains('•'), "{current_text:?}");
        let (_, hovered_style) = sidebar_session_text(&current, 28, false, false, "⠋", true);
        assert_eq!(hovered_style, SIDEBAR_HOVER_STYLE);
        let (_, current_hovered_style) = sidebar_session_text(&current, 28, true, false, "⠋", true);
        assert_eq!(current_hovered_style, SIDEBAR_CURRENT_HOVER_STYLE);
        let (_, unread_hovered_style) = sidebar_session_text(&session, 28, false, true, "⠋", true);
        assert_eq!(unread_hovered_style, SIDEBAR_UNREAD_HOVER_STYLE);

        let parsed: SessionChoice = serde_json::from_value(json!({
            "path": "/tmp/sessions/s.jsonl",
            "id": "s1",
            "isStreaming": true
        }))
        .unwrap();
        assert!(parsed.streaming);
        assert_eq!(SIDEBAR_SESSION_ITEM_HEIGHT, 2);
        assert_eq!(SIDEBAR_SESSIONS_TOP, 3);
        // A session title row plus its following blank separator row are both
        // clickable (terminal rows are 1-based + header offset 2).
        assert_eq!(sidebar_session_hit_rows(3, 20), vec![5, 6]);
        // The bottom edge clips the separator row if it falls outside the body.
        assert_eq!(sidebar_session_hit_rows(3, 4), vec![5]);
        // Heading has Sessions on the left and a precise right-aligned + button
        // kept clear of the draggable divider hit zone (last two columns).
        let (heading, hit) = render_sidebar_heading(28, false);
        assert_eq!(display_width(&strip_ansi_sequences(&heading)), 28);
        assert!(strip_ansi_sequences(&heading).starts_with(" Sessions"));
        assert!(strip_ansi_sequences(&heading).contains('+'));
        let (start, end) = hit.unwrap();
        assert!(start > 1 && end <= 26, "hit cols {start}..{end}");
        assert!(strip_ansi_sequences(&heading)[start - 1..end].contains('+'));
        let (hovered_heading, _) = render_sidebar_heading(28, true);
        assert!(hovered_heading.contains("48;5;238"));
        let (narrow, narrow_hit) = render_sidebar_heading(8, false);
        assert_eq!(display_width(&strip_ansi_sequences(&narrow)), 8);
        let (narrow_start, narrow_end) = narrow_hit.unwrap();
        assert!(
            narrow_end <= 6,
            "narrow hit cols {narrow_start}..{narrow_end}"
        );
    }

    #[test]
    fn unattached_center_lists_title_and_session_shortcuts() {
        let lines = unattached_center_lines("/home/jinchk/project");
        let text = lines
            .iter()
            .map(|(line, _)| line.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("No session selected"), "{text}");
        assert!(
            text.contains("Ctrl+N  New session (cwd ~/project)"),
            "{text}"
        );
        assert!(text.contains("Ctrl+R  Resume latest session"), "{text}");
        assert!(
            text.contains("Click a session in the sidebar to open it"),
            "{text}"
        );
    }

    #[test]
    fn empty_unnamed_session_title_uses_creation_time_not_id_prefix() {
        let session = SessionChoice {
            path: PathBuf::from("/tmp/sessions/session.jsonl"),
            id: "01a2adad-7a44-7301-9af8-ad73758ae6da".into(),
            cwd: "/tmp".into(),
            name: None,
            workspace_name: None,
            message_count: 0,
            first_message: "(no messages)".into(),
            created: "2026-12-25T14:17:52.429Z".into(),
            streaming: false,
        };
        let title = session_display_title(&session);
        assert!(title.starts_with("Session "), "{title}");
        assert!(!title.contains("01a2adad"), "{title}");
        let (text, _) = sidebar_session_text(&session, 40, true, false, "", false);
        assert!(text.contains("Session "), "{text:?}");
        assert!(!text.contains("01a2adad"), "{text:?}");
    }

    #[test]
    fn streaming_spinner_makes_full_braille_revolution() {
        let frames: Vec<&str> = (0..10).map(streaming_spinner).collect();
        assert_eq!(
            frames,
            vec!["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]
        );
        assert_eq!(streaming_spinner(10), "⠋");
    }

    #[test]
    fn sidebar_spinner_uses_footer_amber_without_changing_glyph_or_width() {
        let session = SessionChoice {
            path: PathBuf::from("/tmp/sessions/session.jsonl"),
            id: "abcdef123456".into(),
            cwd: "/tmp".into(),
            name: Some("Streaming session".into()),
            workspace_name: None,
            message_count: 2,
            first_message: "hello".into(),
            created: String::new(),
            streaming: true,
        };
        let spinner = "⠋";
        let (text, style) = sidebar_session_text(&session, 28, false, false, spinner, false);
        let styled = styled_sidebar_session_text(&text, style, spinner);
        assert_eq!(strip_ansi_sequences(&styled), text);
        assert!(
            styled.contains(&format!("{}{}", ACTIVITY_TRAIL_STYLES[0], spinner)),
            "{styled:?}"
        );
        assert_eq!(display_width(&strip_ansi_sequences(&styled)), 28);
        assert_eq!(SIDEBAR_SPINNER_TICK_FRAMES, 4);
        assert_eq!(
            SIDEBAR_SPINNER_TICK_FRAMES * ACTIVITY_FRAME_MS as usize,
            160
        );

        // Current rows use reverse video; the spinner must stay amber dots rather
        // than becoming a yellow cell with dark dots.
        let (current_text, current_style) =
            sidebar_session_text(&session, 28, true, false, spinner, false);
        assert_eq!(current_style, REVERSE);
        let current_styled = styled_sidebar_session_text(&current_text, current_style, spinner);
        assert_eq!(strip_ansi_sequences(&current_styled), current_text);
        assert!(
            current_styled.contains(&format!("\x1b[48;5;172m{spinner}")),
            "{current_styled:?}"
        );
        assert!(
            !current_styled.contains(&format!("{}{}", ACTIVITY_TRAIL_STYLES[0], spinner)),
            "{current_styled:?}"
        );
        let (hovered_current_text, hovered_current_style) =
            sidebar_session_text(&session, 28, true, false, spinner, true);
        assert_eq!(hovered_current_style, SIDEBAR_CURRENT_HOVER_STYLE);
        let hovered_current_styled =
            styled_sidebar_session_text(&hovered_current_text, hovered_current_style, spinner);
        assert!(
            hovered_current_styled.contains(&format!("\x1b[48;5;172m{spinner}")),
            "{hovered_current_styled:?}"
        );

        // Non-streaming rows never gain the spinner color escape.
        let idle = SessionChoice {
            streaming: false,
            ..session
        };
        let (idle_text, idle_style) = sidebar_session_text(&idle, 28, false, false, spinner, false);
        let idle_styled = if idle.streaming {
            styled_sidebar_session_text(&idle_text, idle_style, spinner)
        } else {
            fixed_style(idle_style, &idle_text, 28)
        };
        assert!(
            !idle_styled.contains(ACTIVITY_TRAIL_STYLES[0]),
            "{idle_styled:?}"
        );
    }

    #[test]
    fn unread_marks_other_sessions_on_new_messages_and_stream_finish() {
        let make = |id: &str, message_count: usize, streaming: bool| SessionChoice {
            path: PathBuf::from(format!("/tmp/sessions/{id}.jsonl")),
            id: id.into(),
            cwd: "/tmp".into(),
            name: None,
            workspace_name: None,
            message_count,
            first_message: "hello".into(),
            created: String::new(),
            streaming,
        };
        let mut unread = HashSet::new();
        let mut seen_counts = HashMap::new();
        let mut seen_streaming = HashMap::new();
        let initial = vec![make("a", 1, false), make("b", 2, false)];
        assert!(!observe_session_unread(
            &initial,
            "a",
            "",
            &mut unread,
            &mut seen_counts,
            &mut seen_streaming
        ));
        assert!(
            unread.is_empty(),
            "initial load must not mark sessions unread"
        );

        let b_new_message = vec![make("a", 1, false), make("b", 3, false)];
        assert!(observe_session_unread(
            &b_new_message,
            "a",
            "",
            &mut unread,
            &mut seen_counts,
            &mut seen_streaming
        ));
        assert!(unread.contains("id:b"), "unread={unread:?}");

        // Viewing the session clears its unread mark.
        assert!(observe_session_unread(
            &b_new_message,
            "b",
            "",
            &mut unread,
            &mut seen_counts,
            &mut seen_streaming
        ));
        assert!(!unread.contains("id:b"), "unread={unread:?}");

        // A session in the middle of streaming must not become unread when its
        // message count grows across internal state transitions.
        let b_streaming = vec![make("a", 1, false), make("b", 3, true)];
        assert!(!observe_session_unread(
            &b_streaming,
            "a",
            "",
            &mut unread,
            &mut seen_counts,
            &mut seen_streaming
        ));
        assert!(!unread.contains("id:b"));
        let b_streaming_more = vec![make("a", 1, false), make("b", 5, true)];
        assert!(!observe_session_unread(
            &b_streaming_more,
            "a",
            "",
            &mut unread,
            &mut seen_counts,
            &mut seen_streaming
        ));
        assert!(
            !unread.contains("id:b"),
            "streaming progress must not mark unread: {unread:?}"
        );
        let b_finished = vec![make("a", 1, false), make("b", 6, false)];
        assert!(observe_session_unread(
            &b_finished,
            "a",
            "",
            &mut unread,
            &mut seen_counts,
            &mut seen_streaming
        ));
        assert!(unread.contains("id:b"), "unread={unread:?}");
    }

    #[test]
    fn tui_state_file_roundtrip_and_defaults() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-tui-state-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("tui-state.json");
        let mut state = TuiState::default();
        state.sessions.insert(
            "id:a".into(),
            TuiSessionState {
                seen_messages: 4,
                unread: true,
            },
        );
        state.sessions.insert(
            "id:b".into(),
            TuiSessionState {
                seen_messages: 7,
                unread: false,
            },
        );
        state.layout = TuiLayoutPrefs {
            sidebar_width: Some(36),
            right_width: Some(64),
            input_rows: Some(5),
        };
        save_tui_state_to(&path, &state).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("\"version\": 1"), "{raw}");
        assert!(raw.contains("\"seenMessages\": 4"), "{raw}");
        assert!(raw.contains("\"unread\": true"), "{raw}");
        assert!(raw.contains("\"layout\""), "{raw}");
        assert!(raw.contains("\"sidebarWidth\": 36"), "{raw}");
        assert!(raw.contains("\"rightWidth\": 64"), "{raw}");
        assert!(raw.contains("\"inputRows\": 5"), "{raw}");
        assert_eq!(load_tui_state_from(&path), state);
        // Older state files without `layout` still load with default prefs.
        std::fs::write(&path, "{\"version\":1,\"sessions\":{}}").unwrap();
        let legacy_state = load_tui_state_from(&path);
        assert_eq!(legacy_state.sessions, BTreeMap::new());
        assert_eq!(legacy_state.layout, TuiLayoutPrefs::default());
        assert_eq!(
            load_tui_state_from(&dir.join("missing.json")),
            TuiState::default()
        );
        std::fs::write(&path, "not valid json").unwrap();
        assert_eq!(load_tui_state_from(&path), TuiState::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn persisted_tui_state_restores_unread_and_tracks_seen_cursor() {
        let make = |id: &str, message_count: usize, streaming: bool| SessionChoice {
            path: PathBuf::from(format!("/tmp/sessions/{id}.jsonl")),
            id: id.into(),
            cwd: "/tmp".into(),
            name: None,
            workspace_name: None,
            message_count,
            first_message: "hello".into(),
            created: String::new(),
            streaming,
        };
        let mut state = TuiState::default();
        state.sessions.insert(
            "id:a".into(),
            TuiSessionState {
                seen_messages: 1,
                unread: false,
            },
        );
        state.sessions.insert(
            "id:b".into(),
            TuiSessionState {
                seen_messages: 1,
                unread: false,
            },
        );
        let (mut unread, mut seen_counts) = sidebar_maps_from_state(&state);
        assert!(unread.is_empty());
        assert_eq!(seen_counts.get("id:b"), Some(&1));
        let mut seen_streaming = HashMap::new();
        let sessions = vec![make("a", 1, false), make("b", 3, false)];
        // Simulate restart: b grew from 1 to 3 messages while the TUI was closed.
        assert!(observe_session_unread(
            &sessions,
            "a",
            "",
            &mut unread,
            &mut seen_counts,
            &mut seen_streaming
        ));
        assert!(unread.contains("id:b"));
        assert!(sync_tui_state_with_sessions(
            &mut state, &sessions, "a", "", &unread
        ));
        assert_eq!(state.sessions["id:b"].seen_messages, 1);
        assert!(state.sessions["id:b"].unread);

        // Another restart must restore the persisted unread flag even before any
        // new message-count change is observed.
        let (mut restored_unread, mut restored_counts) = sidebar_maps_from_state(&state);
        assert!(restored_unread.contains("id:b"));
        assert_eq!(restored_counts["id:b"], 1);
        let mut restored_streaming = HashMap::new();
        assert!(!observe_session_unread(
            &sessions,
            "a",
            "",
            &mut restored_unread,
            &mut restored_counts,
            &mut restored_streaming
        ));
        assert!(restored_unread.contains("id:b"));

        // Viewing b clears unread and advances its persisted seen cursor.
        let mut viewing_unread = restored_unread;
        let mut viewing_counts = restored_counts;
        let mut viewing_streaming = HashMap::new();
        assert!(observe_session_unread(
            &sessions,
            "b",
            "",
            &mut viewing_unread,
            &mut viewing_counts,
            &mut viewing_streaming
        ));
        assert!(!viewing_unread.contains("id:b"));
        assert!(sync_tui_state_with_sessions(
            &mut state,
            &sessions,
            "b",
            "",
            &viewing_unread
        ));
        assert_eq!(state.sessions["id:b"].seen_messages, 3);
        assert!(!state.sessions["id:b"].unread);

        // A brand-new session with no persisted entry is baselined as read.
        let mut fresh = TuiState::default();
        let fresh_sessions = vec![make("c", 2, false)];
        let fresh_unread = HashSet::new();
        assert!(sync_tui_state_with_sessions(
            &mut fresh,
            &fresh_sessions,
            "",
            "",
            &fresh_unread
        ));
        assert_eq!(fresh.sessions["id:c"].seen_messages, 2);
        assert!(!fresh.sessions["id:c"].unread);
    }

    #[test]
    fn persisted_tui_state_marks_streaming_finish_after_restart() {
        let make = |id: &str, message_count: usize, streaming: bool| SessionChoice {
            path: PathBuf::from(format!("/tmp/sessions/{id}.jsonl")),
            id: id.into(),
            cwd: "/tmp".into(),
            name: None,
            workspace_name: None,
            message_count,
            first_message: "hello".into(),
            created: String::new(),
            streaming,
        };
        let mut state = TuiState::default();
        state.sessions.insert(
            "id:a".into(),
            TuiSessionState {
                seen_messages: 1,
                unread: false,
            },
        );
        state.sessions.insert(
            "id:b".into(),
            TuiSessionState {
                seen_messages: 2,
                unread: false,
            },
        );
        let (mut unread, mut seen_counts) = sidebar_maps_from_state(&state);
        let mut seen_streaming = HashMap::new();
        let streaming = vec![make("a", 1, false), make("b", 4, true)];
        assert!(!observe_session_unread(
            &streaming,
            "a",
            "",
            &mut unread,
            &mut seen_counts,
            &mut seen_streaming
        ));
        assert!(!unread.contains("id:b"));
        assert!(!sync_tui_state_with_sessions(
            &mut state, &streaming, "a", "", &unread
        ));
        assert_eq!(state.sessions["id:b"].seen_messages, 2);
        assert!(!state.sessions["id:b"].unread);

        let finished = vec![make("a", 1, false), make("b", 5, false)];
        assert!(observe_session_unread(
            &finished,
            "a",
            "",
            &mut unread,
            &mut seen_counts,
            &mut seen_streaming
        ));
        assert!(unread.contains("id:b"));
        assert!(sync_tui_state_with_sessions(
            &mut state, &finished, "a", "", &unread
        ));
        assert_eq!(state.sessions["id:b"].seen_messages, 2);
        assert!(state.sessions["id:b"].unread);
    }

    #[test]
    fn next_active_session_after_delete_picks_most_recent_other_session() {
        let make = |id: &str| SessionChoice {
            path: PathBuf::from(format!("/tmp/sessions/{id}.jsonl")),
            id: id.into(),
            cwd: "/tmp".into(),
            name: None,
            workspace_name: None,
            message_count: 1,
            first_message: "hello".into(),
            created: String::new(),
            streaming: false,
        };
        // list_sessions order is newest-first.
        let sessions = vec![make("c"), make("b"), make("a")];
        assert_eq!(
            next_active_session_after_delete(&sessions, "c", "").map(|s| s.id),
            Some("b".into())
        );
        assert_eq!(
            next_active_session_after_delete(&sessions, "a", "").map(|s| s.id),
            Some("c".into())
        );
        assert!(next_active_session_after_delete(&[make("a")], "a", "").is_none());
    }

    #[test]
    fn delete_confirm_modal_defaults_to_cancel_and_lists_both_choices() {
        let mut modal = DeleteConfirmModal {
            path: PathBuf::from("/tmp/sessions/example.jsonl"),
            label: "My session".into(),
            selected: 0,
        };
        let rows = build_delete_confirm_modal_rows(&modal, 80);
        let plain = rows
            .iter()
            .map(|(line, _, _)| strip_ansi_sequences(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(plain.contains("Delete current session?"), "{plain}");
        assert!(plain.contains("My session"), "{plain}");
        assert!(plain.contains("/tmp/sessions/example.jsonl"), "{plain}");
        assert!(plain.contains("[ Cancel ]"), "{plain}");
        assert!(plain.contains("[ Delete session ]"), "{plain}");
        let button_row = rows
            .iter()
            .find(|(_, _, hits)| !hits.is_empty())
            .expect("button row");
        assert_eq!(button_row.2.len(), 2);
        assert_eq!(button_row.2[0].2, 0);
        assert_eq!(button_row.2[1].2, 1);
        assert!(button_row.2[0].1 < button_row.2[1].0);
        assert!(
            button_row.0.contains("48;5;81"),
            "selected cancel: {:?}",
            button_row.0
        );
        assert!(
            button_row.0.contains("38;5;203"),
            "delete danger color: {:?}",
            button_row.0
        );

        modal.selected = 1;
        let rows = build_delete_confirm_modal_rows(&modal, 80);
        let button_row = rows
            .iter()
            .find(|(_, _, hits)| !hits.is_empty())
            .expect("button row");
        assert!(
            button_row.0.contains("48;5;203"),
            "selected delete: {:?}",
            button_row.0
        );
        assert!(
            button_row.0.contains("38;5;250"),
            "unselected cancel: {:?}",
            button_row.0
        );
        let plain = strip_ansi_sequences(&button_row.0);
        assert!(plain.contains("[ Cancel ]") && plain.contains("[ Delete session ]"));
        assert!(
            plain.contains("←→ select")
                || rows
                    .iter()
                    .any(|(line, _, _)| strip_ansi_sequences(line).contains("←→ select"))
        );
    }

    #[test]
    fn ctrl_o_toggle_only_affects_visible_fold_overrides() {
        let visible_blocks: HashSet<usize> = [0usize, 1].into_iter().collect();
        let visible_tools: HashSet<usize> = [10usize].into_iter().collect();
        let visible_thinking: HashSet<usize> = [20usize].into_iter().collect();
        let mut fold_overrides = HashMap::from([(2usize, true)]);
        let mut tool_overrides = HashMap::from([(11usize, true)]);
        let mut thinking_overrides = HashMap::from([(21usize, true)]);

        let target = toggle_visible_fold_overrides(
            &visible_blocks,
            &visible_tools,
            &visible_thinking,
            false,
            &mut fold_overrides,
            &mut tool_overrides,
            &mut thinking_overrides,
        );
        assert_eq!(target, Some(true));
        assert_eq!(fold_overrides.get(&0), Some(&true));
        assert_eq!(fold_overrides.get(&1), Some(&true));
        assert_eq!(tool_overrides.get(&10), Some(&true));
        assert_eq!(thinking_overrides.get(&20), Some(&true));
        // Off-screen overrides stay untouched.
        assert_eq!(fold_overrides.get(&2), Some(&true));
        assert_eq!(tool_overrides.get(&11), Some(&true));
        assert_eq!(thinking_overrides.get(&21), Some(&true));
        assert!(!fold_overrides.contains_key(&3));
        assert!(!tool_overrides.contains_key(&12));

        let target = toggle_visible_fold_overrides(
            &visible_blocks,
            &visible_tools,
            &visible_thinking,
            false,
            &mut fold_overrides,
            &mut tool_overrides,
            &mut thinking_overrides,
        );
        assert_eq!(target, Some(false));
        assert_eq!(fold_overrides.get(&0), Some(&false));
        assert_eq!(fold_overrides.get(&1), Some(&false));
        assert_eq!(tool_overrides.get(&10), Some(&false));
        assert_eq!(thinking_overrides.get(&20), Some(&false));
        assert_eq!(fold_overrides.get(&2), Some(&true));
        assert_eq!(tool_overrides.get(&11), Some(&true));
        assert_eq!(thinking_overrides.get(&21), Some(&true));

        // Mixed visible state expands the remaining collapsed visible blocks.
        fold_overrides.insert(0, true);
        fold_overrides.insert(1, false);
        let target = toggle_visible_fold_overrides(
            &visible_blocks,
            &HashSet::new(),
            &HashSet::new(),
            false,
            &mut fold_overrides,
            &mut tool_overrides,
            &mut thinking_overrides,
        );
        assert_eq!(target, Some(true));
        assert_eq!(fold_overrides.get(&1), Some(&true));

        let empty = HashSet::new();
        assert_eq!(
            toggle_visible_fold_overrides(
                &empty,
                &empty,
                &empty,
                false,
                &mut fold_overrides,
                &mut tool_overrides,
                &mut thinking_overrides
            ),
            None
        );
    }

    #[test]
    fn session_draft_restore_keeps_editor_lines_and_cursor() {
        let mut editor = Editor::new();
        editor.set_text("first line\nsecond line");
        editor.row = 1;
        editor.col = 6;
        let lines = editor.lines.clone();
        let row = editor.row;
        let col = editor.col;

        editor.set_text("temporary draft");
        restore_editor_state(&mut editor, lines, row, col);
        assert_eq!(editor.text(), "first line\nsecond line");
        assert_eq!((editor.row, editor.col), (1, 6));
        assert!(editor.history_pos.is_none());
        assert!(editor.history_draft.is_none());

        restore_editor_state(&mut editor, Vec::new(), 99, 99);
        assert_eq!(editor.text(), "");
        assert_eq!((editor.row, editor.col), (0, 0));
    }

    #[test]
    fn expanded_child_thinking_header_pins_while_its_content_visible() {
        let thought = (0..30)
            .map(|i| format!("thought line {i:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        let entries = vec![
            Entry::User {
                text: "think long".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::thinking(thought)],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
        ];
        let built = build_transcript_expanded_tools(&entries, 100, true, &HashMap::new(), false);
        let thinking_key = built
            .child_folds
            .iter()
            .find_map(|child| match child.kind {
                StickyKind::Thinking(key) => Some(key),
                _ => None,
            })
            .expect("expanded thinking child fold metadata");
        let transcript_h = 10;
        let (_, _, headers) = layout_viewport(
            built.lines.len(),
            &built.fold_blocks,
            &built.child_folds,
            transcript_h,
            0,
        );
        assert!(
            headers
                .iter()
                .any(|header| header.kind == StickyKind::Thinking(thinking_key)),
            "expanded thinking header should pin with its body visible: {headers:?}"
        );
        let (_, _, top_headers) = layout_viewport(
            built.lines.len(),
            &built.fold_blocks,
            &built.child_folds,
            transcript_h,
            built.lines.len(),
        );
        assert!(top_headers.is_empty(), "{top_headers:?}");
    }

    #[test]
    fn command_status_icons_colors_and_expanded_call_text_match_state() {
        let entries = vec![
            Entry::User {
                text: "run".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![
                    ContentBlock::tool_call("ok", "bash", serde_json::json!({"command": "true"})),
                    ContentBlock::tool_call("bad", "bash", serde_json::json!({"command": "false"})),
                    ContentBlock::tool_call(
                        "stop",
                        "bash",
                        serde_json::json!({"command": "sleep"}),
                    ),
                ],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 10,
            },
            Entry::Tool {
                id: "ok".into(),
                name: "bash".into(),
                args: serde_json::json!({"command": "true"}),
                status: "done".into(),
                output: "ok".into(),
                duration_ms: Some(3),
            },
            Entry::Tool {
                id: "bad".into(),
                name: "bash".into(),
                args: serde_json::json!({"command": "false"}),
                status: "error".into(),
                output: "command failed".into(),
                duration_ms: Some(4),
            },
            Entry::Tool {
                id: "stop".into(),
                name: "bash".into(),
                args: serde_json::json!({"command": "sleep"}),
                status: "error".into(),
                output: "Operation aborted".into(),
                duration_ms: Some(5),
            },
        ];
        let built = build_transcript_expanded_tools(&entries, 140, true, &HashMap::new(), false);
        let has_segment = |needle: &str, text: &str, style: &str| {
            built.lines.iter().any(|line| {
                line.plain_text().contains(needle)
                    && line
                        .segments
                        .iter()
                        .any(|(segment, segment_style)| segment == text && segment_style == style)
            })
        };
        assert!(has_segment("✓ bash", "✓", GREEN), "done icon missing green");
        assert!(
            has_segment("✗ bash", "✗", LIGHT_RED),
            "error icon missing light red"
        );
        assert!(
            has_segment("⊘ bash", "⊘", LIGHT_ORANGE),
            "cancelled icon missing light orange"
        );
        let call_color = |command: &str| {
            built
                .lines
                .iter()
                .find(|line| {
                    line.plain_text()
                        .starts_with(&format!("{NESTED_CONTENT_INDENT}⌘ bash("))
                        && line.plain_text().contains(command)
                })
                .unwrap_or_else(|| {
                    panic!(
                        "missing expanded call for {command}: {:?}",
                        built
                            .lines
                            .iter()
                            .map(|l| l.plain_text())
                            .collect::<Vec<_>>()
                    )
                })
                .segments
                .first()
                .map(|(_, style)| style.clone())
                .unwrap()
        };
        assert_eq!(call_color("\"true\""), GREEN);
        assert_eq!(call_color("\"false\""), LIGHT_RED);
        assert_eq!(call_color("\"sleep\""), LIGHT_ORANGE);
    }

    #[test]
    fn historical_command_results_use_status_icons_and_status_colors() {
        let entries = vec![
            Entry::User {
                text: "run".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![
                    ContentBlock::tool_call(
                        "h1",
                        "bash",
                        serde_json::json!({"command": "echo ok"}),
                    ),
                    ContentBlock::tool_call("h2", "bash", serde_json::json!({"command": "false"})),
                    ContentBlock::tool_call("h3", "bash", serde_json::json!({"command": "sleep"})),
                ],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 10,
            },
            Entry::ToolResult {
                tool_call_id: "h1".into(),
                name: "bash".into(),
                content: "ok".into(),
                is_error: false,
            },
            Entry::ToolResult {
                tool_call_id: "h2".into(),
                name: "bash".into(),
                content: "failed".into(),
                is_error: true,
            },
            Entry::ToolResult {
                tool_call_id: "h3".into(),
                name: "bash".into(),
                content: "Command aborted".into(),
                is_error: true,
            },
        ];
        let built = build_transcript_expanded_tools(&entries, 140, true, &HashMap::new(), false);
        let has_segment = |needle: &str, text: &str, style: &str| {
            built.lines.iter().any(|line| {
                line.plain_text().contains(needle)
                    && line
                        .segments
                        .iter()
                        .any(|(segment, segment_style)| segment == text && segment_style == style)
            })
        };
        assert!(has_segment("✓ bash", "✓", GREEN));
        assert!(has_segment("✗ bash", "✗", LIGHT_RED));
        assert!(has_segment("⊘ bash", "⊘", LIGHT_ORANGE));
        let call_color = |command: &str| {
            built
                .lines
                .iter()
                .find(|line| {
                    line.plain_text().contains("[called]") && line.plain_text().contains(command)
                })
                .unwrap_or_else(|| panic!("missing historical call {command}"))
                .segments
                .first()
                .map(|(_, style)| style.clone())
                .unwrap()
        };
        assert_eq!(call_color("echo ok"), GREEN);
        assert_eq!(call_color("false"), LIGHT_RED);
        assert_eq!(call_color("sleep"), LIGHT_ORANGE);
    }

    #[test]
    fn cancelled_thinking_uses_light_orange_and_cancelled_label() {
        let entries = vec![
            Entry::User {
                text: "think".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::thinking("partial thought")],
                stop_reason: StopReason::Aborted,
                error_message: Some("Request was aborted".into()),
                streaming: false,
                tokens: 0,
            },
        ];
        let mut thinking_overrides = HashMap::new();
        thinking_overrides.insert(0usize, true);
        let built = build_transcript_with_tool_overrides(
            &entries,
            120,
            true,
            &HashMap::new(),
            &HashMap::new(),
            &thinking_overrides,
            false,
        );
        let summary = built
            .lines
            .iter()
            .find(|line| line.plain_text().contains("Thinking [cancelled]"))
            .expect("cancelled thinking summary");
        assert!(
            summary
                .segments
                .iter()
                .any(|(segment, style)| segment.contains("Thinking [cancelled]")
                    && style == LIGHT_ORANGE),
            "{:?}",
            summary.segments
        );
        let body = built
            .lines
            .iter()
            .find(|line| line.plain_text().contains("partial thought"))
            .expect("cancelled thinking body");
        assert!(
            body.segments.iter().all(|(_, style)| style == LIGHT_ORANGE),
            "{:?}",
            body.segments
        );
    }

    #[test]
    fn thinking_dot_appears_only_on_first_line_with_aligned_continuations() {
        let entries = vec![
            Entry::User {
                text: "think".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::thinking(
                    "abcdefghijklmnopqrstuvwxyz\nsecond line",
                )],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
        ];
        let mut thinking_overrides = HashMap::new();
        thinking_overrides.insert(0usize, true);
        let built = build_transcript_with_tool_overrides(
            &entries,
            24,
            true,
            &HashMap::new(),
            &HashMap::new(),
            &thinking_overrides,
            false,
        );
        let body: Vec<&RenderedLine> = built
            .lines
            .iter()
            .filter(|line| {
                let text = line.plain_text();
                text.contains("abcdefghijklmnop")
                    || text.contains("qrstuvwxyz")
                    || text.contains("second line")
            })
            .collect();
        assert_eq!(body.len(), 3, "{body:?}");
        assert_eq!(body[0].plain_text().trim_end(), "      · abcdefghijklmnop");
        assert_eq!(body[1].plain_text().trim_end(), "        qrstuvwxyz");
        assert_eq!(body[2].plain_text().trim_end(), "        second line");
        assert!(
            body.iter()
                .all(|line| line.copy_prefix_width == display_width(NESTED_THINKING_PREFIX))
        );
        assert_eq!(
            built
                .lines
                .iter()
                .filter(|line| line.plain_text().starts_with("      · "))
                .count(),
            1
        );
    }

    #[test]
    fn unfinished_tool_call_detection_uses_completed_result_ids() {
        let blocks = vec![ContentBlock::tool_call(
            "call-1",
            "bash",
            serde_json::json!({"command": "echo hi"}),
        )];
        let mut completed = BTreeSet::new();
        assert!(has_unfinished_tool_call(&blocks, &completed));
        completed.insert("call-1".to_string());
        assert!(!has_unfinished_tool_call(&blocks, &completed));
    }

    #[test]
    fn waiting_for_model_does_not_duplicate_calling_command_after_restore() {
        let completed_turn_entries = vec![
            Entry::User {
                text: "run".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::tool_call(
                    "c1",
                    "bash",
                    serde_json::json!({"command": "echo hi"}),
                )],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
            Entry::ToolResult {
                tool_call_id: "c1".into(),
                name: "bash".into(),
                content: "hi".into(),
                is_error: false,
            },
        ];
        let built = build_transcript_with_tool_overrides(
            &completed_turn_entries,
            120,
            false,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            true,
        );
        let text: String = built
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(built.activity_status, Some(ActivityKind::WaitingForModel));
        assert!(!text.contains("Waiting for model"));
        assert!(!text.contains("Calling command"));

        // Even if a streaming assistant tool call overlaps a finished tool
        // result, the current assistant status wins and only one status shows.
        let overlapping_entries = vec![
            Entry::User {
                text: "run".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::tool_call(
                    "c1",
                    "bash",
                    serde_json::json!({"command": "echo hi"}),
                )],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: true,
                tokens: 5,
            },
            Entry::ToolResult {
                tool_call_id: "c1".into(),
                name: "bash".into(),
                content: "hi".into(),
                is_error: false,
            },
        ];
        let built = build_transcript_with_tool_overrides(
            &overlapping_entries,
            120,
            false,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            true,
        );
        let text: String = built
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(built.activity_status, Some(ActivityKind::CallingCommand));
        assert!(!text.contains("Calling command"));
        assert!(!text.contains("Waiting for model"));
    }

    #[test]
    fn activity_scanner_matches_opencode_knight_rider_cycle() {
        let cells = |frame: usize| -> String {
            (0..ACTIVITY_SCANNER_WIDTH)
                .map(|idx| activity_scanner_cell(frame, idx).0)
                .collect()
        };
        assert_eq!(cells(0), "■⬝⬝⬝⬝⬝⬝⬝");
        assert_eq!(cells(1), "■■⬝⬝⬝⬝⬝⬝");
        assert_eq!(cells(7), "⬝⬝■■■■■■");
        assert_eq!(cells(17), "⬝⬝⬝⬝⬝⬝■■");
        assert_eq!(cells(23), "■■■■■■⬝⬝");
        assert_eq!(cells(54), cells(0));

        // Lead/trail colors follow opencode's directional trail order.
        assert_eq!(activity_scanner_cell(0, 0).1, ACTIVITY_TRAIL_STYLES[0]);
        assert_eq!(activity_scanner_cell(1, 1).1, ACTIVITY_TRAIL_STYLES[0]);
        assert_eq!(activity_scanner_cell(1, 0).1, ACTIVITY_TRAIL_STYLES[1]);
        assert!(activity_scanner_state(8).is_holding, "right-edge hold");
        assert_eq!(activity_scanner_state(17).active_position, 6);
        assert!(!activity_scanner_state(17).is_moving_forward);
        assert_eq!(activity_scanner_state(24).active_position, 0);
        assert!(activity_scanner_state(24).is_holding);
    }

    #[test]
    fn model_display_label_prefers_name_and_falls_back_to_provider_id() {
        assert_eq!(
            model_display_label(
                "opencode-go",
                "deepseek-v4.1-flash",
                Some("DeepSeek V4.1 Flash")
            ),
            Some("DeepSeek V4.1 Flash".to_string())
        );
        // A defaulted name equal to the id counts as "no name".
        assert_eq!(
            model_display_label(
                "opencode-go",
                "deepseek-v4.1-flash",
                Some("deepseek-v4.1-flash")
            ),
            Some("opencode-go/deepseek-v4.1-flash".to_string())
        );
        assert_eq!(
            model_display_label("opencode-go", "deepseek-v4.1-flash", None),
            Some("opencode-go/deepseek-v4.1-flash".to_string())
        );
    }

    #[test]
    fn input_footer_activity_icons_are_real_icons_with_labels() {
        let plain = |kind: ActivityKind, frame: usize| {
            strip_ansi_sequences(&activity_status_ansi(kind, frame, true))
        };
        assert_eq!(plain(ActivityKind::Idle, 0), "💤 Idle");
        assert_eq!(
            plain(ActivityKind::WaitingForModel, 0),
            "⏳ Waiting for model ■⬝⬝⬝⬝⬝⬝⬝"
        );
        assert_eq!(plain(ActivityKind::Thinking, 0), "🤔 Thinking ■⬝⬝⬝⬝⬝⬝⬝");
        assert_eq!(plain(ActivityKind::Thinking, 1), "🤔 Thinking ■■⬝⬝⬝⬝⬝⬝");
        assert_eq!(plain(ActivityKind::Thinking, 17), "🤔 Thinking ⬝⬝⬝⬝⬝⬝■■");
        assert_eq!(
            plain(ActivityKind::GeneratingResponse, 0),
            "💬 Generating response ■⬝⬝⬝⬝⬝⬝⬝"
        );
        assert_eq!(
            plain(ActivityKind::CallingCommand, 0),
            "💻 Calling command ■⬝⬝⬝⬝⬝⬝⬝"
        );
        assert_eq!(
            plain(ActivityKind::CallingMcpRequest, 0),
            "🔌 Calling MCP request ■⬝⬝⬝⬝⬝⬝⬝"
        );
        assert_eq!(
            plain(ActivityKind::CallingFileEdit, 0),
            "📝 Calling file edit ■⬝⬝⬝⬝⬝⬝⬝"
        );
        assert_eq!(
            plain(ActivityKind::CallingTool, 0),
            "⚙ Calling tool ■⬝⬝⬝⬝⬝⬝⬝"
        );
        assert!(
            activity_status_ansi(ActivityKind::Thinking, 0, true)
                .contains(ACTIVITY_TRAIL_STYLES[0])
        );
        assert!(
            activity_status_ansi(ActivityKind::Thinking, 1, true)
                .contains(ACTIVITY_TRAIL_STYLES[1])
        );
        assert_eq!(
            strip_ansi_sequences(&activity_status_ansi(ActivityKind::Thinking, 0, false)),
            "🤔 Thinking"
        );
        // Idle never gets a scanner.
        assert!(!plain(ActivityKind::Idle, 0).contains('■'));
    }

    fn footer_content(
        cwd: &str,
        status: ActivityKind,
        model: &str,
        thinking: &str,
        context: &str,
    ) -> InputFooterContent {
        InputFooterContent {
            cwd: cwd.to_string(),
            status,
            model: model.to_string(),
            thinking: thinking.to_string(),
            context_full: context.to_string(),
            context_compact: "ctx 13%".to_string(),
            context_style: INPUT_FOOTER_CONTEXT_STYLE,
        }
    }

    #[test]
    fn input_footer_wide_single_line_left_right_with_middle_gap() {
        let content = footer_content(
            "~/workspace/dipi",
            ActivityKind::Thinking,
            "DeepSeek V4.1 Flash",
            "high",
            "ctx 13% 132.3k/1M",
        );
        assert_eq!(input_footer_required_rows(120, &content), 1);
        assert_eq!(
            input_footer_block_rows(120, &content),
            input_footer_required_rows(120, &content) + INPUT_FOOTER_BOTTOM_GAP
        );
        let rows = render_input_footer_rows(&content, 0, 120);
        assert_eq!(rows.len(), 1);
        let ansi = &rows[0];
        assert!(ansi.contains(INPUT_FOOTER_BG), "{ansi:?}");
        assert!(ansi.contains(INPUT_FOOTER_CWD_STYLE), "{ansi:?}");
        assert!(ansi.contains(INPUT_FOOTER_STATUS_STYLE), "{ansi:?}");
        assert!(ansi.contains(INPUT_FOOTER_MODEL_STYLE), "{ansi:?}");
        assert!(ansi.contains(INPUT_FOOTER_THINKING_STYLE), "{ansi:?}");
        assert!(ansi.contains(INPUT_FOOTER_CONTEXT_STYLE), "{ansi:?}");
        assert!(ansi.contains(INPUT_FOOTER_SEP_STYLE), "{ansi:?}");
        let plain = strip_ansi_sequences(ansi);
        assert!(
            plain.starts_with(" ~/workspace/dipi | 🤔 Thinking ■⬝⬝⬝⬝⬝⬝⬝"),
            "{plain:?}"
        );
        assert!(
            plain.ends_with("DeepSeek V4.1 Flash | high | ctx 13% 132.3k/1M "),
            "{plain:?}"
        );
        // Symmetric 1-cell padding inside both borders.
        assert_eq!(plain.len() - plain.trim_start().len(), 1, "{plain:?}");
        assert_eq!(plain.len() - plain.trim_end().len(), 1, "{plain:?}");
        assert_eq!(display_width(&plain), 120);
        // Middle gap is blank spaces, preserving left/right alignment.
        let end_marker = "⬝⬝⬝⬝⬝⬝⬝";
        let left_end = plain.find(end_marker).unwrap() + end_marker.len();
        let right_start = plain.rfind("DeepSeek").unwrap();
        let gap = &plain[left_end..right_start];
        assert!(gap.len() >= 2, "{plain:?}");
        assert!(gap.chars().all(|c| c == ' '), "{plain:?}");
        // Idle has no scanner.
        let idle = footer_content(
            "~/workspace/dipi",
            ActivityKind::Idle,
            "DeepSeek V4.1 Flash",
            "high",
            "ctx 13% 132.3k/1M",
        );
        let rows = render_input_footer_rows(&idle, 0, 120);
        assert!(rows[0].contains(INPUT_FOOTER_IDLE_STYLE));
        let plain = strip_ansi_sequences(&rows[0]);
        assert!(
            plain.starts_with(" ~/workspace/dipi | 💤 Idle"),
            "{plain:?}"
        );
    }

    #[test]
    fn input_footer_narrow_uses_two_lines_and_compresses_fields() {
        let content = footer_content(
            "/home/jinchk/workspace/dipi",
            ActivityKind::GeneratingResponse,
            "DeepSeek V4.1 Flash",
            "high",
            "ctx 13% 132.3k/1M",
        );
        assert_eq!(input_footer_required_rows(64, &content), 2);
        let rows = render_input_footer_rows(&content, 0, 64);
        assert_eq!(rows.len(), 2);
        let l1 = strip_ansi_sequences(&rows[0]);
        let l2 = strip_ansi_sequences(&rows[1]);
        assert!(
            l1.starts_with(" /home/jinchk/workspace/dipi | 💬 Generating response"),
            "{l1:?}"
        );
        assert_eq!(l2.trim(), "DeepSeek V4.1 Flash | high | ctx 13% 132.3k/1M");
        // Line 2 is right-aligned; both lines are padded to the input width.
        assert_eq!(display_width(&l1), 64);
        assert_eq!(display_width(&l2), 64);
        assert!(l1.starts_with(' ') && l1.ends_with(' '), "{l1:?}");
        assert!(l2.starts_with(' ') && l2.ends_with(' '), "{l2:?}");

        // Model truncates first when the right group is tight.
        let fitted = fit_input_footer_right(
            "DeepSeek V4.1 Flash",
            "high",
            "ctx 13% 132.3k/1M",
            "ctx 13%",
            45,
        );
        assert!(fitted.starts_with("DeepSe"), "{fitted:?}");
        assert!(fitted.contains('…'), "{fitted:?}");
        assert!(fitted.contains("high"), "{fitted:?}");
        assert!(!fitted.contains("thinking:"), "{fitted:?}");
        assert!(fitted.contains("ctx 13% 132.3k/1M"), "{fitted:?}");
        assert!(display_width(&fitted) <= 45, "{fitted:?}");

        // Tighter widths compact context, then fall back to truncating the
        // compact line if even that cannot fit with a model cell.
        let compact_ctx = fit_input_footer_right(
            "DeepSeek V4.1 Flash",
            "high",
            "ctx 13% 132.3k/1M",
            "ctx 13%",
            27,
        );
        assert!(compact_ctx.contains("ctx 13%"), "{compact_ctx:?}");
        assert!(!compact_ctx.contains("132.3k"), "{compact_ctx:?}");
        assert!(compact_ctx.contains("high"), "{compact_ctx:?}");
        assert!(!compact_ctx.contains("thinking:"), "{compact_ctx:?}");
        assert!(display_width(&compact_ctx) <= 27, "{compact_ctx:?}");
        let tiny = fit_input_footer_right(
            "DeepSeek V4.1 Flash",
            "high",
            "ctx 13% 132.3k/1M",
            "ctx 13%",
            18,
        );
        assert!(tiny.contains("high"), "{tiny:?}");
        assert!(tiny.contains("ctx 13%"), "{tiny:?}");
        assert!(!tiny.contains("thinking:"), "{tiny:?}");
        assert!(display_width(&tiny) <= 18, "{tiny:?}");

        // Very long cwd keeps its tail with a leading ellipsis; status stays.
        let long_cwd = footer_content(
            "/very/long/path/to/some/deep/workspace/dipi",
            ActivityKind::Thinking,
            "DeepSeek V4.1 Flash",
            "high",
            "ctx 13% 132.3k/1M",
        );
        let rows = render_input_footer_rows(&long_cwd, 0, 48);
        let l1 = strip_ansi_sequences(&rows[0]);
        assert!(l1.starts_with(" …"), "{l1:?}");
        assert!(l1.trim_end().ends_with("🤔 Thinking ■⬝⬝⬝⬝⬝⬝⬝"), "{l1:?}");
        assert_eq!(display_width(&l1), 48);
    }

    #[test]
    fn input_footer_context_color_tracks_usage() {
        assert_eq!(context_usage_style(10.0, true), INPUT_FOOTER_CONTEXT_STYLE);
        assert_eq!(context_usage_style(69.9, true), INPUT_FOOTER_CONTEXT_STYLE);
        assert_eq!(
            context_usage_style(70.0, true),
            INPUT_FOOTER_CONTEXT_WARN_STYLE
        );
        assert_eq!(
            context_usage_style(89.9, true),
            INPUT_FOOTER_CONTEXT_WARN_STYLE
        );
        assert_eq!(
            context_usage_style(90.0, true),
            INPUT_FOOTER_CONTEXT_HIGH_STYLE
        );
        assert_eq!(context_usage_style(0.0, false), INPUT_FOOTER_IDLE_STYLE);
    }

    fn golden_fixture_path(name: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/golden")
            .join(name)
    }

    fn assert_golden(name: &str, actual: &str) {
        let path = golden_fixture_path(name);
        if std::env::var("UPDATE_GOLDEN").ok().as_deref() == Some("1") {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, actual).unwrap();
            return;
        }
        let expected = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            panic!(
                "missing golden fixture {} ({e}); run UPDATE_GOLDEN=1 cargo test render_golden_snapshots",
                path.display()
            )
        });
        assert_eq!(
            actual,
            expected,
            "golden mismatch for {}; run UPDATE_GOLDEN=1 cargo test render_golden_snapshots after reviewing changes",
            path.display()
        );
    }

    #[test]
    fn render_golden_snapshots_markdown_folds_and_status_lines() {
        // 1. Markdown: headings, emphasis, lists, aligned table with CJK/emoji,
        // fenced code, link fallback at a fixed narrow width.
        let markdown = "# 标题\n\n段落 **粗体** 与 *斜体*，中文宽度测试：你好世界。\n\n- 项目一\n- 项目二\n\n| 名称 | 值 | 备注 |\n|:---|---:|:---:|\n| 中文 | 123 | 😀 emoji |\n| longer cell | 7 | 换行测试内容 |\n\n```rust\nfn main() { println!(\"hi\"); }\n```\n\n[链接](https://example.com)";
        let entries = vec![Entry::Assistant {
            blocks: vec![ContentBlock::text(markdown)],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 0,
        }];
        let width = 36;
        let built = build_transcript(&entries, width, false, &HashMap::new(), false);
        for line in &built.lines {
            let text = line.plain_text();
            if !text.is_empty() {
                assert!(
                    display_width(&text) <= width,
                    "markdown line exceeds width {width}: {text:?} ({})",
                    display_width(&text)
                );
            }
        }
        let markdown_plain: String = built
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert_golden("markdown_table_cjk.txt", &markdown_plain);

        // 2. Fold summaries collapsed vs expanded (thinking/command/MCP with CJK).
        let fold_entries = vec![
            Entry::User {
                text: "请检查项目".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![
                    ContentBlock::thinking("先思考\n第二行中文思路"),
                    ContentBlock::tool_call(
                        "t1",
                        "bash",
                        serde_json::json!({"command": "echo 你好"}),
                    ),
                    ContentBlock::tool_call(
                        "t2",
                        "mcp__srv__ping",
                        serde_json::json!({"q": "中文"}),
                    ),
                ],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 12,
            },
            Entry::Tool {
                id: "t1".into(),
                name: "bash".into(),
                args: serde_json::json!({"command": "echo 你好"}),
                status: "done".into(),
                output: "你好世界 输出".into(),
                duration_ms: Some(2),
            },
            Entry::Tool {
                id: "t2".into(),
                name: "mcp__srv__ping".into(),
                args: serde_json::json!({"q": "中文"}),
                status: "done".into(),
                output: "MCP 中文结果".into(),
                duration_ms: Some(3),
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::text("完成 ✓")],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
        ];
        let fold_width = 40;
        let collapsed = build_transcript(&fold_entries, fold_width, false, &HashMap::new(), false);
        let collapsed_plain: String = collapsed
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert_golden("folds_collapsed.txt", &collapsed_plain);
        let expanded = build_transcript_expanded_tools(
            &fold_entries,
            fold_width,
            true,
            &HashMap::new(),
            false,
        );
        let expanded_plain: String = expanded
            .lines
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        for line in &expanded.lines {
            let text = line.plain_text();
            if !text.is_empty() {
                assert!(display_width(&text) <= fold_width, "{text:?}");
            }
        }
        assert_golden("folds_expanded.txt", &expanded_plain);

        // 3. Input footer / activity status lines at wide and narrow widths.
        let footer = InputFooterContent {
            cwd: "~/项目/dipi-tui".into(),
            status: ActivityKind::WaitingForModel,
            model: "DeepSeek V4.1 Flash".into(),
            thinking: "high".into(),
            context_full: "ctx 42% 54.2k/128k".into(),
            context_compact: "ctx 42%".into(),
            context_style: INPUT_FOOTER_CONTEXT_STYLE,
        };
        let wide_rows = render_input_footer_rows(&footer, 0, 80);
        let narrow_rows = render_input_footer_rows(&footer, 0, 34);
        for (rows, width) in [(&wide_rows, 80usize), (&narrow_rows, 34usize)] {
            for row in rows {
                let plain = strip_ansi_sequences(row);
                assert_eq!(display_width(&plain), width, "{plain:?}");
            }
        }
        let status_plain = format!(
            "wide(80):\n{}\nnarrow(34):\n{}\n",
            wide_rows
                .iter()
                .map(|row| strip_ansi_sequences(row))
                .collect::<Vec<_>>()
                .join("\n"),
            narrow_rows
                .iter()
                .map(|row| strip_ansi_sequences(row))
                .collect::<Vec<_>>()
                .join("\n")
        );
        assert_golden("status_footer_cjk.txt", &status_plain);
    }

    fn process_rss_bytes() -> Option<u64> {
        #[cfg(target_os = "linux")]
        {
            let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
            let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
            Some(pages * 4096)
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    fn long_session_entries(count: usize) -> Vec<Entry> {
        let mut entries = Vec::with_capacity(count);
        let mut i = 0usize;
        while entries.len() < count {
            i += 1;
            entries.push(Entry::User {
                text: format!("请求 {i}: 检查模块并总结变更"),
                image_count: 0,
            });
            if entries.len() >= count {
                break;
            }
            entries.push(Entry::Assistant {
                blocks: vec![ContentBlock::text(format!(
                    "回复 {i}: 中文内容与 English text for wrap checks. {}",
                    "lorem ipsum ".repeat(4)
                ))],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 12,
            });
        }
        entries
    }

    #[test]
    fn performance_benchmarks_long_sessions_first_frame_scroll_stream_folds_and_memory() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.current_session_id = "perf".into();
        app.current_session_file = "/tmp/perf.jsonl".into();

        // First frame with 1k and 5k entries (include cache build + render).
        let rss_before = process_rss_bytes();
        app.entries = long_session_entries(1000);
        app.transcript_dirty = true;
        let mut out = String::new();
        let start = std::time::Instant::now();
        app.render(&mut out);
        let first_1k = start.elapsed();
        assert!(app.cached_rendered.len() > 100, "transcript should render");
        app.entries = long_session_entries(5000);
        app.transcript_dirty = true;
        out.clear();
        let start = std::time::Instant::now();
        app.render(&mut out);
        let first_5k = start.elapsed();
        let rss_after = process_rss_bytes();
        let cached_5k_lines = app.cached_rendered.len();
        assert!(cached_5k_lines > 500, "expected many rendered rows");

        // Scrolling with a warm cache should not rebuild the transcript.
        let mut scroll_total = std::time::Duration::ZERO;
        for _ in 0..30 {
            out.clear();
            let start = std::time::Instant::now();
            app.scroll_transcript(3);
            app.render(&mut out);
            scroll_total += start.elapsed();
        }
        let scroll_avg = scroll_total / 30;

        // Streaming-style append on 1k entries (invalidate + rebuild + render).
        app.entries = long_session_entries(1000);
        if let Some(Entry::Assistant {
            blocks, streaming, ..
        }) = app.entries.last_mut()
        {
            *streaming = true;
            blocks.push(ContentBlock::text(" streaming"));
        }
        app.transcript_dirty = true;
        app.render(&mut out);
        let mut stream_total = std::time::Duration::ZERO;
        for step in 0..10 {
            if let Some(Entry::Assistant { blocks, .. }) = app.entries.last_mut() {
                blocks.push(ContentBlock::text(format!(" chunk{step}")));
            }
            app.transcript_dirty = true;
            out.clear();
            let start = std::time::Instant::now();
            app.render(&mut out);
            stream_total += start.elapsed();
        }
        let stream_avg = stream_total / 10;

        // Fold expansion with many thinking/tool blocks.
        let mut fold_entries = Vec::new();
        for i in 0..100 {
            fold_entries.push(Entry::Assistant {
                blocks: vec![
                    ContentBlock::thinking(format!("thinking {i} 中文思考")),
                    ContentBlock::tool_call(
                        format!("call{i}"),
                        "bash",
                        serde_json::json!({"command": format!("echo {i}")}),
                    ),
                ],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 4,
            });
            fold_entries.push(Entry::Tool {
                id: format!("call{i}"),
                name: "bash".into(),
                args: serde_json::json!({"command": format!("echo {i}")}),
                status: "done".into(),
                output: format!("output {i}"),
                duration_ms: Some(1),
            });
        }
        let start = std::time::Instant::now();
        let collapsed = build_transcript(&fold_entries, 100, false, &HashMap::new(), false);
        let fold_collapse = start.elapsed();
        let mut tool_overrides = HashMap::new();
        for key in collapsed.tool_fold_lines.values() {
            tool_overrides.insert(*key, true);
        }
        let mut thinking_overrides = HashMap::new();
        for key in collapsed.thinking_fold_lines.values() {
            thinking_overrides.insert(*key, true);
        }
        let start = std::time::Instant::now();
        let expanded = build_transcript_with_tool_overrides(
            &fold_entries,
            100,
            true,
            &HashMap::new(),
            &tool_overrides,
            &thinking_overrides,
            false,
        );
        let fold_expand = start.elapsed();
        assert!(!expanded.lines.is_empty());

        let rss_delta = match (rss_before, rss_after) {
            (Some(a), Some(b)) => b.saturating_sub(a),
            _ => 0,
        };
        println!(
            "PERF first_1k_ms={:.1} first_5k_ms={:.1} cached_5k_lines={} scroll_avg_ms={:.2} stream_avg_ms={:.2} fold_collapse_ms={:.1} fold_expand_ms={:.1} rss_delta_mib={:.1}",
            first_1k.as_secs_f64() * 1000.0,
            first_5k.as_secs_f64() * 1000.0,
            cached_5k_lines,
            scroll_avg.as_secs_f64() * 1000.0,
            stream_avg.as_secs_f64() * 1000.0,
            fold_collapse.as_secs_f64() * 1000.0,
            fold_expand.as_secs_f64() * 1000.0,
            rss_delta as f64 / (1024.0 * 1024.0),
        );

        // Generous regression budgets (debug builds, shared CI machines).
        assert!(
            first_5k < std::time::Duration::from_secs(8),
            "first 5k frame too slow: {first_5k:?}"
        );
        assert!(
            scroll_avg < std::time::Duration::from_millis(120),
            "scroll avg too slow: {scroll_avg:?}"
        );
        assert!(
            stream_avg < std::time::Duration::from_millis(1500),
            "stream avg too slow: {stream_avg:?}"
        );
        assert!(
            fold_expand < std::time::Duration::from_secs(4),
            "fold expand too slow: {fold_expand:?}"
        );
        assert!(
            rss_delta < 768 * 1024 * 1024,
            "rss delta too large: {rss_delta}"
        );
    }
    #[test]
    fn ctrl_e_queues_follow_up_while_streaming() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (client, server) = tokio::io::duplex(4096);
            let remote = crate::backend::RemoteSession::from_stream(client);
            let dir = tempfile::tempdir().unwrap();
            let mut app = TuiApp::new(
                SessionBackend::Remote(remote),
                PathBuf::from("/tmp"),
                dir.path().to_path_buf(),
            );
            let (tx, _rx) = mpsc::unbounded_channel();
            app.out_tx = Some(tx);
            app.current_session_id = "s".into();
            app.streaming = true;
            app.editor.set_text("queued prompt");
            app.handle_key(Key::CtrlE);
            assert_eq!(app.editor.text(), "");
            let (read_half, _write_half) = tokio::io::split(server);
            let mut reader = tokio::io::BufReader::new(read_half);
            let mut line = String::new();
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line),
            )
            .await
            .expect("request written")
            .unwrap();
            let frame: Value = serde_json::from_str(line.trim()).unwrap();
            assert_eq!(frame["type"], "session_send");
            assert_eq!(frame["sessionId"], "s");
            assert_eq!(frame["message"], "queued prompt");
            assert_eq!(frame["mode"], "follow_up");
        });
    }

    #[test]
    fn compaction_shows_status_in_transcript_with_spinner_and_blocks_send() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.apply_view_snapshot(SessionSnapshot {
            protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
            session_id: "s-compact".into(),
            revision: 0,
            items: vec![dipi_client::view_model::ViewItem {
                id: "m:1".into(),
                version: 1,
                kind: ViewItemKind::User {
                    text: "old prompt".into(),
                    image_count: 0,
                },
            }],
            meta: dipi_client::view_model::ViewMeta {
                session_id: "s-compact".into(),
                cwd: "/tmp".into(),
                ..Default::default()
            },
        });
        let mut server = SessionViewModel::new("s-compact");
        let (ops, effects) = server.record_event(&SessionEvent::CompactionStart {
            reason: "manual".into(),
        });
        server.revision = 1;
        app.apply_view_patch(dipi_client::view_model::SessionPatch {
            protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
            session_id: "s-compact".into(),
            base_revision: 0,
            revision: 1,
            ops,
            effects,
        });
        assert!(app.is_compacting());
        assert!(app.notifications.is_empty());
        app.animation_frame = 0;
        let mut out = String::new();
        app.render(&mut out);
        let first_frame = app
            .prev_frame
            .iter()
            .map(|line| strip_ansi_sequences(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(first_frame.contains("⠋   Compacting ..."), "{first_frame}");
        assert!(!app.transcript_dirty, "spinner must not rebuild transcript");
        app.animation_frame = SIDEBAR_SPINNER_TICK_FRAMES;
        app.render(&mut out);
        let next_frame = app
            .prev_frame
            .iter()
            .map(|line| strip_ansi_sequences(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(next_frame.contains("⠙   Compacting ..."), "{next_frame}");
        assert!(!app.transcript_dirty, "spinner must animate from cache");

        // Typing still works, but Enter/Ctrl+E keep the draft instead of sending.
        app.editor.set_text("draft");
        app.handle_key(Key::Char('!'));
        assert_eq!(app.editor.text(), "draft!");
        app.handle_key(Key::Enter);
        assert_eq!(app.editor.text(), "draft!");
        app.handle_key(Key::CtrlE);
        assert_eq!(app.editor.text(), "draft!");
        assert!(app.notifications.is_empty());
        assert!(!app.entries.iter().any(|entry| matches!(
            entry,
            Entry::User { text, .. } if text == "draft!"
        )));

        // Completing compaction replaces the running line with the completion
        // header followed immediately by the full compacted summary.
        let (ops, effects) = server.record_event(&SessionEvent::CompactionEnd {
            reason: "manual".into(),
            result: Some(dipi_core::compaction::CompactionResult {
                summary: "## Goal\nShip the compaction status UI".into(),
                first_kept_entry_id: "e1".into(),
                tokens_before: 12_000,
                estimated_tokens_after: Some(900),
                usage: None,
                details: None,
                context_messages: vec![AgentMessage::CompactionSummary(
                    dipi_ai::types::CompactionSummaryMessage {
                        summary: "## Goal\nShip the compaction status UI".into(),
                        tokens_before: 12_000,
                        timestamp: 1,
                    },
                )],
            }),
            aborted: false,
            will_retry: false,
            error_message: None,
        });
        server.revision = 2;
        app.apply_view_patch(dipi_client::view_model::SessionPatch {
            protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
            session_id: "s-compact".into(),
            base_revision: 1,
            revision: 2,
            ops,
            effects,
        });
        assert!(!app.is_compacting());
        assert!(app.notifications.is_empty());
        app.render(&mut out);
        let done_frame = app
            .prev_frame
            .iter()
            .map(|line| strip_ansi_sequences(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!done_frame.contains("Compacting ..."), "{done_frame}");
        let header_pos = done_frame
            .find("Compaction complete: 12k → ~900 tokens")
            .unwrap_or_else(|| panic!("completion header not found:\n{done_frame}"));
        let summary_pos = done_frame
            .find("Ship the compaction status UI")
            .unwrap_or_else(|| panic!("full compaction summary not found:\n{done_frame}"));
        assert!(header_pos < summary_pos, "{done_frame}");
    }

    #[test]
    fn compaction_failure_is_appended_once_and_not_pinned_at_bottom() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.apply_view_snapshot(SessionSnapshot {
            protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
            session_id: "s-fail".into(),
            revision: 0,
            items: vec![dipi_client::view_model::ViewItem {
                id: "m:1".into(),
                version: 1,
                kind: ViewItemKind::User {
                    text: "hi".into(),
                    image_count: 0,
                },
            }],
            meta: dipi_client::view_model::ViewMeta {
                session_id: "s-fail".into(),
                cwd: "/tmp".into(),
                ..Default::default()
            },
        });
        let mut server = SessionViewModel::new("s-fail");
        let (ops, effects) = server.record_event(&SessionEvent::CompactionStart {
            reason: "manual".into(),
        });
        server.revision = 1;
        app.apply_view_patch(dipi_client::view_model::SessionPatch {
            protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
            session_id: "s-fail".into(),
            base_revision: 0,
            revision: 1,
            ops,
            effects,
        });
        let (ops, effects) = server.record_event(&SessionEvent::CompactionEnd {
            reason: "manual".into(),
            result: None,
            aborted: false,
            will_retry: false,
            error_message: Some("Compaction failed: Nothing to compact (session too small)".into()),
        });
        server.revision = 2;
        app.apply_view_patch(dipi_client::view_model::SessionPatch {
            protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
            session_id: "s-fail".into(),
            base_revision: 1,
            revision: 2,
            ops,
            effects,
        });
        assert!(!app.is_compacting());
        assert!(app.notifications.is_empty());
        assert!(app.entries.iter().any(|entry| matches!(
            entry,
            Entry::CompactionFailure { message, cancelled: false }
                if message.contains("Nothing to compact")
        )));
        app.render(&mut String::new());
        let failed_frame = app
            .prev_frame
            .iter()
            .map(|line| strip_ansi_sequences(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            failed_frame.contains("✗   Compaction failed: Nothing to compact"),
            "{failed_frame}"
        );
        assert!(!failed_frame.contains("Compacting ..."), "{failed_frame}");

        // New output appears below the one-shot failure entry instead of the
        // failure staying pinned at the bottom of the transcript.
        app.entries.push(Entry::Assistant {
            blocks: vec![ContentBlock::text("next reply")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 1,
        });
        app.transcript_dirty = true;
        app.render(&mut String::new());
        let later_frame = app
            .prev_frame
            .iter()
            .map(|line| strip_ansi_sequences(line))
            .collect::<Vec<_>>()
            .join("\n");
        let fail_pos = later_frame.find("Nothing to compact").unwrap();
        let reply_pos = later_frame.find("next reply").unwrap();
        assert!(fail_pos < reply_pos, "{later_frame}");

        // A snapshot that merely carries the persisted error status must not
        // render the old failure line at the bottom again.
        app.apply_view_snapshot(SessionSnapshot {
            protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
            session_id: "s-fail".into(),
            revision: 3,
            items: vec![dipi_client::view_model::ViewItem {
                id: "m:1".into(),
                version: 1,
                kind: ViewItemKind::User {
                    text: "hi".into(),
                    image_count: 0,
                },
            }],
            meta: dipi_client::view_model::ViewMeta {
                session_id: "s-fail".into(),
                cwd: "/tmp".into(),
                compaction: Some(CompactionStatus {
                    id: "c1".into(),
                    reason: "manual".into(),
                    status: "error".into(),
                    tokens_before: None,
                    tokens_after: None,
                    error_message: Some("Compaction failed: Nothing to compact".into()),
                }),
                ..Default::default()
            },
        });
        app.render(&mut String::new());
        let snapshot_frame = app
            .prev_frame
            .iter()
            .map(|line| strip_ansi_sequences(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !snapshot_frame.contains("Nothing to compact"),
            "{snapshot_frame}"
        );
    }

    #[test]
    fn stale_compaction_rpc_response_from_other_session_is_ignored() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.apply_view_snapshot(SessionSnapshot {
            protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
            session_id: "s-new".into(),
            revision: 0,
            items: vec![],
            meta: dipi_client::view_model::ViewMeta {
                session_id: "s-new".into(),
                cwd: "/tmp".into(),
                ..Default::default()
            },
        });
        let mut server = SessionViewModel::new("s-new");
        let (ops, effects) = server.record_event(&SessionEvent::CompactionStart {
            reason: "manual".into(),
        });
        server.revision = 1;
        app.apply_view_patch(dipi_client::view_model::SessionPatch {
            protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
            session_id: "s-new".into(),
            base_revision: 0,
            revision: 1,
            ops,
            effects,
        });
        assert!(app.is_compacting());

        // A delayed get_state response from the previously compacted session
        // must not overwrite the new session's running compaction status or
        // append a failure entry to its transcript.
        app.handle_rpc_result(
            "compaction#1",
            Ok(json!({
                "sessionId": "s-old",
                "compaction": {
                    "id": "old-compaction",
                    "reason": "manual",
                    "status": "error",
                    "tokensBefore": null,
                    "tokensAfter": null,
                    "errorMessage": "Compaction failed: Nothing to compact (session too small)"
                }
            })),
        );
        app.handle_rpc_result(
            "compaction#2",
            Ok(json!({
                "sessionId": "s-old",
                "compaction": {
                    "id": "old-compaction",
                    "reason": "manual",
                    "status": "done",
                    "tokensBefore": 1000,
                    "tokensAfter": 100,
                    "errorMessage": null
                }
            })),
        );
        assert!(app.is_compacting());
        let status = app.compaction_status.as_ref().expect("running status");
        assert_eq!(status.status, "running");
        assert!(
            !app.entries
                .iter()
                .any(|entry| matches!(entry, Entry::CompactionFailure { .. })),
            "stale response leaked a compaction failure into the new session"
        );
    }

    #[test]
    fn stale_stats_and_files_rpc_responses_from_other_session_are_ignored() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.current_session_id = "s-new".into();
        app.workspace_cwd = "/tmp".into();
        app.bg_context.insert("stats#1".into(), "s-old".into());
        app.handle_rpc_result(
            "stats#1",
            Ok(json!({
                "sessionId": "s-old",
                "contextUsage": {"tokens": 999, "contextWindow": 1000, "percent": 99.9}
            })),
        );
        assert_eq!(app.context_usage.tokens, 0);
        app.bg_context.insert("files#1".into(), "s-old".into());
        app.handle_rpc_result(
            "files#1",
            Ok(json!({
                "cwd": "/old",
                "dirs": ["old-dir"],
                "files": ["old-file"]
            })),
        );
        assert_eq!(app.workspace_cwd, "/tmp");
        assert!(app.workspace_files.is_empty());
        app.bg_context.insert("stats#2".into(), "s-new".into());
        app.handle_rpc_result(
            "stats#2",
            Ok(json!({
                "sessionId": "s-new",
                "contextUsage": {"tokens": 50, "contextWindow": 1000, "percent": 5.0}
            })),
        );
        assert_eq!(app.context_usage.tokens, 50);
    }

    #[test]
    fn view_snapshot_and_patch_update_model_and_thinking_meta() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.active_skills.push(ActiveSkillInfo {
            name: "stale-skill".into(),
            description: String::new(),
        });
        app.apply_view_snapshot(SessionSnapshot {
            protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
            session_id: "s-model".into(),
            revision: 0,
            items: Vec::new(),
            meta: dipi_client::view_model::ViewMeta {
                session_id: "s-model".into(),
                cwd: "/tmp".into(),
                session_name: Some("Named session".into()),
                model: Some(json!({
                    "provider": "openai-go",
                    "id": "gpt-x",
                    "name": "GPT X"
                })),
                thinking_level: Some("high".into()),
                ..Default::default()
            },
        });
        assert_eq!(app.current_model_label, "GPT X");
        assert_eq!(app.current_thinking, "high");
        assert_eq!(app.current_session_label, "Named session");
        assert!(
            app.active_skills.is_empty(),
            "session switch must clear stale right-panel skills before state refresh"
        );
        // Stale state responses from a previous session must not overwrite it.
        app.handle_rpc_result(
            "state#1",
            Ok(json!({
                "sessionId": "other-session",
                "model": {"provider": "x", "id": "wrong"},
                "thinkingLevel": "low"
            })),
        );
        assert_eq!(app.current_session_id, "s-model");
        assert_eq!(app.current_model_label, "GPT X");
        // Matching state refreshes right-panel aggregates.
        app.handle_rpc_result(
            "state#2",
            Ok(json!({
                "sessionId": "s-model",
                "model": {"provider": "openai-go", "id": "gpt-x", "name": "GPT X"},
                "thinkingLevel": "high",
                "sessionCreated": "2026-12-30T00:00:00Z",
                "activeSkills": [{"name": "real-skill", "description": "d"}],
                "activeMcp": [{"name": "mcp-1", "toolCount": 2}]
            })),
        );
        assert_eq!(app.active_skills.len(), 1);
        assert_eq!(app.active_skills[0].name, "real-skill");
        assert_eq!(app.active_mcp.len(), 1);
        assert_eq!(app.active_mcp[0].name, "mcp-1");
        app.render(&mut String::new());
        let frame = app
            .prev_frame
            .iter()
            .map(|line| strip_ansi_sequences(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(frame.contains("GPT X"), "{frame}");
        assert!(frame.contains("high"), "{frame}");

        let next_meta = dipi_client::view_model::ViewMeta {
            session_id: "s-model".into(),
            cwd: "/tmp".into(),
            model: Some(json!({
                "provider": "opencode-go",
                "id": "deepseek-v4.1-flash"
            })),
            thinking_level: Some("off".into()),
            ..Default::default()
        };
        app.apply_view_patch(dipi_client::view_model::SessionPatch {
            protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
            session_id: "s-model".into(),
            base_revision: 0,
            revision: 1,
            ops: vec![ViewOp::SetMeta { meta: next_meta }],
            effects: Vec::new(),
        });
        assert_eq!(app.current_model_label, "opencode-go/deepseek-v4.1-flash");
        assert_eq!(app.current_thinking, "off");
    }

    #[test]
    fn view_snapshot_patch_streaming_and_optimistic_reconciliation() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        let snapshot = SessionSnapshot {
            protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
            session_id: "s1".into(),
            revision: 0,
            items: vec![dipi_client::view_model::ViewItem {
                id: "m:1".into(),
                version: 1,
                kind: ViewItemKind::User {
                    text: "existing".into(),
                    image_count: 0,
                },
            }],
            meta: dipi_client::view_model::ViewMeta {
                session_id: "s1".into(),
                cwd: "/tmp".into(),
                streaming: false,
                ..Default::default()
            },
        };
        app.apply_view_snapshot(snapshot);
        assert_eq!(app.entries.len(), 1);
        assert_eq!(app.current_session_id, "s1");

        // Local optimistic entry is reconciled with the authoritative patch.
        app.optimistic_pending
            .push(("op-1".into(), "new prompt".into()));
        app.entries.push(Entry::User {
            text: "new prompt".into(),
            image_count: 0,
        });
        let patch = SessionPatch {
            protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
            session_id: "s1".into(),
            base_revision: 0,
            revision: 1,
            ops: vec![
                ViewOp::Upsert {
                    item: dipi_client::view_model::ViewItem {
                        id: "m:2".into(),
                        version: 1,
                        kind: ViewItemKind::User {
                            text: "new prompt".into(),
                            image_count: 0,
                        },
                    },
                },
                ViewOp::Upsert {
                    item: dipi_client::view_model::ViewItem {
                        id: "m:3".into(),
                        version: 1,
                        kind: ViewItemKind::Assistant {
                            blocks: vec![ContentBlock::text("")],
                            stop_reason: StopReason::Pending,
                            error_message: None,
                            streaming: true,
                            tokens: 0,
                        },
                    },
                },
            ],
            effects: vec![],
        };
        app.apply_view_patch(patch);
        assert!(app.optimistic_pending.is_empty());
        assert_eq!(
            app.entries
                .iter()
                .filter(|e| matches!(e, Entry::User { text, .. } if text == "new prompt"))
                .count(),
            1
        );
        assert_eq!(app.entries.len(), 3);

        let patch2 = SessionPatch {
            protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
            session_id: "s1".into(),
            base_revision: 1,
            revision: 2,
            ops: vec![ViewOp::AppendText {
                item_id: "m:3".into(),
                content_index: 0,
                text: "hello".into(),
            }],
            effects: vec![],
        };
        app.apply_view_patch(patch2);
        assert!(matches!(
            &app.entries[2],
            Entry::Assistant { blocks, streaming: true, .. }
                if blocks[0].as_text() == Some("hello")
        ));
        assert_eq!(app.view.item("m:3").unwrap().version, 2);

        // Revision gap requests a fresh snapshot rather than applying.
        let gap = SessionPatch {
            protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
            session_id: "s1".into(),
            base_revision: 1,
            revision: 5,
            ops: vec![],
            effects: vec![],
        };
        app.apply_view_patch(gap);
        assert!(app.needs_snapshot);

        // Patches for another session are ignored.
        app.needs_snapshot = false;
        let stale = SessionPatch {
            protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
            session_id: "other".into(),
            base_revision: 2,
            revision: 3,
            ops: vec![ViewOp::Remove {
                item_id: "m:1".into(),
            }],
            effects: vec![],
        };
        app.apply_view_patch(stale);
        assert_eq!(app.view.items.len(), 3);
        assert!(!app.needs_snapshot);
    }

    #[test]
    fn production_slash_commands_use_explicit_v2_names_and_session_id() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (client, server) = tokio::io::duplex(4096);
            let remote = crate::backend::RemoteSession::from_stream(client);
            let dir = tempfile::tempdir().unwrap();
            let mut app = TuiApp::new(
                SessionBackend::Remote(remote),
                PathBuf::from("/tmp"),
                dir.path().to_path_buf(),
            );
            let (tx, _rx) = mpsc::unbounded_channel();
            app.out_tx = Some(tx);
            app.current_session_id = "sess-v2".into();
            app.handle_slash_command("/context");
            app.handle_slash_command("/session");
            app.handle_slash_command("/models");
            let (read_half, _write_half) = tokio::io::split(server);
            let mut reader = tokio::io::BufReader::new(read_half);
            let mut seen = Vec::new();
            for _ in 0..3 {
                let mut line = String::new();
                tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line),
                )
                .await
                .expect("request written")
                .unwrap();
                let frame: Value = serde_json::from_str(line.trim()).unwrap();
                seen.push((
                    frame["type"].as_str().unwrap_or("").to_string(),
                    frame["sessionId"].as_str().unwrap_or("").to_string(),
                ));
            }
            seen.sort();
            let mut expected = vec![
                ("session_stats".to_string(), "sess-v2".to_string()),
                ("session_inspect".to_string(), "sess-v2".to_string()),
                ("session_models".to_string(), "sess-v2".to_string()),
            ];
            expected.sort();
            assert_eq!(seen, expected);
        });
    }

    #[test]
    fn reconnect_opens_once_and_subscribes_to_returned_session_id() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            // Mode A: reconnect with only a session file -> one open + subscribe
            // with returned id (no duplicate open or empty id subscription).
            let (client, server) = tokio::io::duplex(4096);
            let remote = crate::backend::RemoteSession::from_stream(client);
            let backend = SessionBackend::Remote(remote);
            let server_task = tokio::spawn(async move {
                let (read_half, mut write_half) = tokio::io::split(server);
                let mut reader = tokio::io::BufReader::new(read_half);
                let mut requests = Vec::new();
                for _ in 0..2 {
                    let mut line = String::new();
                    let _ = tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line).await;
                    let frame: Value = serde_json::from_str(line.trim()).unwrap();
                    requests.push(frame.clone());
                    let data = if frame["type"] == "session_open" {
                        json!({"sessionId": "canonical-file-sid", "state": {"sessionId": "canonical-file-sid"}})
                    } else {
                        json!({"subscribed": true})
                    };
                    let response = json!({
                        "type": "response",
                        "id": frame["id"],
                        "success": true,
                        "data": data
                    });
                    let line = serde_json::to_string(&response).unwrap() + "\n";
                    let _ = tokio::io::AsyncWriteExt::write_all(&mut write_half, line.as_bytes()).await;
                    let _ = tokio::io::AsyncWriteExt::flush(&mut write_half).await;
                }
                requests
            });
            let opened =
                open_and_subscribe_after_reconnect(&backend, "", "/tmp/session-a.jsonl")
                    .await
                    .unwrap();
            assert_eq!(opened, "canonical-file-sid");
            let requests = server_task.await.unwrap();
            assert_eq!(requests[0]["type"], "session_open");
            assert_eq!(requests[0]["sessionPath"], "/tmp/session-a.jsonl");
            assert_eq!(requests[1]["type"], "session_view_subscribe");
            assert_eq!(requests[1]["sessionId"], "canonical-file-sid");

            // Mode B: session id open fails, path fallback succeeds; subscribe
            // uses the canonical id returned by the fallback response.
            let (client, server) = tokio::io::duplex(4096);
            let remote = crate::backend::RemoteSession::from_stream(client);
            let backend = SessionBackend::Remote(remote);
            let server_task = tokio::spawn(async move {
                let (read_half, mut write_half) = tokio::io::split(server);
                let mut reader = tokio::io::BufReader::new(read_half);
                let mut requests = Vec::new();
                for idx in 0..3 {
                    let mut line = String::new();
                    let _ = tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line).await;
                    let frame: Value = serde_json::from_str(line.trim()).unwrap();
                    requests.push(frame.clone());
                    let response = if idx == 0 {
                        json!({
                            "type": "response",
                            "id": frame["id"],
                            "success": false,
                            "error": "Session not found"
                        })
                    } else if frame["type"] == "session_open" {
                        json!({
                            "type": "response",
                            "id": frame["id"],
                            "success": true,
                            "data": {"sessionId": "canonical-fallback-sid"}
                        })
                    } else {
                        json!({
                            "type": "response",
                            "id": frame["id"],
                            "success": true,
                            "data": {"subscribed": true}
                        })
                    };
                    let line = serde_json::to_string(&response).unwrap() + "\n";
                    let _ = tokio::io::AsyncWriteExt::write_all(&mut write_half, line.as_bytes()).await;
                    let _ = tokio::io::AsyncWriteExt::flush(&mut write_half).await;
                }
                requests
            });
            let opened = open_and_subscribe_after_reconnect(
                &backend,
                "requested-prefix",
                "/tmp/session-b.jsonl",
            )
            .await
            .unwrap();
            assert_eq!(opened, "canonical-fallback-sid");
            let requests = server_task.await.unwrap();
            assert_eq!(requests.len(), 3);
            assert_eq!(requests[0]["type"], "session_open");
            assert_eq!(requests[0]["sessionId"], "requested-prefix");
            assert_eq!(requests[1]["type"], "session_open");
            assert_eq!(requests[1]["sessionPath"], "/tmp/session-b.jsonl");
            assert_eq!(requests[2]["type"], "session_view_subscribe");
            assert_eq!(requests[2]["sessionId"], "canonical-fallback-sid");
        });
    }
}

#[cfg(test)]
mod stale_session_rpc_tests {
    use super::*;

    #[test]
    fn stale_session_slash_responses_do_not_mutate_new_session_ui() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (client, _server) = tokio::io::duplex(64);
        let remote = {
            let _guard = rt.enter();
            crate::backend::RemoteSession::from_stream(client)
        };
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        app.current_session_id = "session-new".into();
        app.current_model_label = "mock/new-model".into();
        app.current_thinking = "low".into();
        app.bg_session
            .insert("slash_set_model#1".into(), "session-old".into());
        app.handle_rpc_result(
            "slash_set_model#1",
            Ok(json!({"provider": "mock", "id": "old-model", "name": "Old"})),
        );
        assert_eq!(app.current_model_label, "mock/new-model");
        app.bg_session
            .insert("slash_set_thinking#2".into(), "session-old".into());
        app.bg_context
            .insert("slash_set_thinking#2".into(), "high".into());
        app.handle_rpc_result("slash_set_thinking#2", Ok(json!({"level": "high"})));
        assert_eq!(app.current_thinking, "low");
        // Matching-session responses still apply.
        app.bg_session
            .insert("slash_set_model#3".into(), "session-new".into());
        app.handle_rpc_result(
            "slash_set_model#3",
            Ok(json!({"provider": "mock", "id": "new-model", "name": "New"})),
        );
        assert_eq!(app.current_model_label, "New");
    }
}
