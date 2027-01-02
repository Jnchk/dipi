pub(crate) use crate::app::TuiApp;
pub(crate) use crate::clipboard::osc52_clipboard_sequence;
pub(crate) use crate::editor::{
    Editor, EditorRowGeometry, editor_cursor_at_screen_pos, editor_cursor_visual,
    editor_selection_char_range, editor_visible_rows, editor_visible_slice, editor_visual_text,
    file_reference_char_ranges, render_editor_line_ansi, restore_editor_state, wrap_editor_lines,
};
pub(crate) use crate::events::session_event_matches;
pub(crate) use crate::input::{Key, parse_csi_sequence, parse_ss3_sequence};
pub(crate) use crate::markdown::{
    RenderedLine, SearchMatch, compute_search_matches, render_markdown_lines,
};
pub(crate) use crate::model::{
    ActiveMcpInfo, ActiveSkillInfo, DeleteConfirmModal, PendingPrompt, PromptDelivery,
    QuestionModal, QueueKind, ResizeHandle, RightPanelGroup, SidebarAction, prompt_delivery_for,
    prompt_request_payload,
};
pub(crate) use crate::notifications::{
    Notification, NotificationKey, NotificationLevel, build_notification_overlay_rows,
    classify_status_notification, draw_notification_overlay, notification_level_for_info,
    prune_notification_items, upsert_notification_item,
};
pub(crate) use crate::render::{
    InputFooterContent, LayoutMetrics, activity_status_ansi, autocomplete_overlay_geometry,
    build_delete_confirm_modal_rows, build_pending_prompt_block, build_question_modal_rows,
    build_right_panel_rows, divider_hit_at, divider_line_ansi, fit_input_footer_right, fixed_style,
    footer_text, frame_row_updates, input_footer_block_rows, input_footer_required_rows,
    input_rows_from_drag_y, layout_metrics, layout_widths, merge_pending_prompts,
    model_display_label, pending_prompt_block_height, render_header_line, render_input_footer_rows,
    render_right_panel_lines, render_sidebar_heading, scroll_offset_for_pinned_top,
    scrollbar_geometry, scrollbar_top_for_pointer, scrollbar_track_cells, sidebar_session_text,
    sidebar_width_for, streaming_spinner, styled_sidebar_session_text, transcript_content_width,
    transcript_height_for,
};
pub(crate) use crate::runtime::open_and_subscribe_after_reconnect;
pub(crate) use crate::selection::{
    ScreenPos, TextSelection, clip_display, extract_selected_text,
    extract_selected_text_with_metadata, extract_selected_text_with_prefixes, highlight_ansi_range,
    overlay_ansi_columns, selection_pane_bounds, selection_pane_bounds_with, strip_ansi_sequences,
};
pub(crate) use crate::sessions::{
    SessionChoice, next_active_session_after_delete, observe_session_unread, session_display_title,
    session_matches_filter, sidebar_maps_from_state, sidebar_session_hit_rows,
    sync_tui_state_with_sessions, toggle_visible_fold_overrides, unattached_center_lines,
};
pub(crate) use crate::state::{
    TuiLayoutPrefs, TuiSessionState, TuiState, load_tui_state_from, save_tui_state_to,
};
pub(crate) use crate::terminal::{
    terminal_setup_sequence, terminal_size, terminal_teardown_sequence,
};
pub(crate) use crate::theme::{
    ACTIVITY_FRAME_MS, ACTIVITY_SCANNER_WIDTH, ACTIVITY_TRAIL_STYLES, ATTACHMENT_PREVIEW_STYLE,
    AUTO_EDITOR_MAX_ROWS, AUTOCOMPLETE_MAX_ROWS, BOLD, BOLD_CYAN, COPIED_NOTICE,
    COPIED_NOTIFICATION_TTL, CYAN, DIM, EDITOR_FILE_REF_STYLE, ERROR_NOTIFICATION_TTL, GREEN,
    INFO_NOTIFICATION_TTL, INPUT_FOOTER_BG, INPUT_FOOTER_BOTTOM_GAP,
    INPUT_FOOTER_CONTEXT_HIGH_STYLE, INPUT_FOOTER_CONTEXT_STYLE, INPUT_FOOTER_CONTEXT_WARN_STYLE,
    INPUT_FOOTER_CWD_STYLE, INPUT_FOOTER_IDLE_STYLE, INPUT_FOOTER_MODEL_STYLE,
    INPUT_FOOTER_SEP_STYLE, INPUT_FOOTER_STATUS_STYLE, INPUT_FOOTER_THINKING_STYLE, LIGHT_ORANGE,
    LIGHT_RED, MAGENTA, NESTED_CONTENT_INDENT, NESTED_THINKING_PREFIX, NOTIFICATION_BG,
    NOTIFICATION_ERROR_STYLE, NOTIFICATION_INFO_STYLE, NOTIFICATION_MARGIN_RIGHT,
    NOTIFICATION_SUCCESS_STYLE, NOTIFICATION_WARNING_STYLE, OUTPUT_PREFIX, PROMPT_STYLE, REVERSE,
    SCROLLBAR_THUMB_STYLE, SCROLLBAR_TRACK_STYLE, SEARCH_CURRENT_STYLE, SEARCH_MATCH_STYLE,
    SELECT_STYLE, SIDEBAR_CURRENT_HOVER_STYLE, SIDEBAR_HOVER_STYLE, SIDEBAR_MAX_WIDTH,
    SIDEBAR_MIN_WIDTH, SIDEBAR_SESSION_ITEM_HEIGHT, SIDEBAR_SESSIONS_TOP,
    SIDEBAR_SPINNER_TICK_FRAMES, SIDEBAR_UNREAD_HOVER_STYLE, SUCCESS_NOTIFICATION_TTL,
    bottom_button_position,
};
pub(crate) use crate::transcript::{
    ActivityKind, BuiltTranscript, ContextUsage, Entry, Phase, StickyKind, activity_scanner_cell,
    activity_scanner_state, build_transcript, build_transcript_with_all_overrides,
    build_transcript_with_tool_overrides, context_usage_style, has_unfinished_tool_call,
    layout_viewport, phase_activity_status, render_entry, render_thinking_lines,
    result_content_text, tool_activity_kind,
};
pub(crate) use base64::Engine;
pub(crate) use dipi_ai::types::AgentMessage;
pub(crate) use dipi_ai::types::ContentBlock;
pub(crate) use dipi_ai::types::StopReason;
pub(crate) use dipi_client::backend::SessionBackend;
pub(crate) use dipi_client::presentation::attachments::LoadedAttachment;
pub(crate) use dipi_client::presentation::attachments::PendingImage;
pub(crate) use dipi_client::presentation::attachments::PendingTextFile;
pub(crate) use dipi_client::presentation::attachments::load_attachment;
pub(crate) use dipi_client::presentation::command_list::builtin_commands;
pub(crate) use dipi_client::presentation::command_list::filter_command_items;
pub(crate) use dipi_client::presentation::command_list::filter_file_items;
pub(crate) use dipi_client::presentation::session_text::char_display_width;
pub(crate) use dipi_client::presentation::session_text::display_width;
pub(crate) use dipi_client::presentation::session_text::truncate_chars;
pub(crate) use dipi_client::presentation::session_text::wrap_text;
pub(crate) use dipi_client::presentation::session_text::{
    normalize_modified_path, shorten_cwd_with_home,
};
pub(crate) use dipi_client::terminal_caps::ColorDepth;
pub(crate) use dipi_client::terminal_caps::TerminalCapabilities;
pub(crate) use dipi_client::view_model::SessionPatch;
pub(crate) use dipi_client::view_model::SessionSnapshot;
pub(crate) use dipi_client::view_model::SessionViewModel;
pub(crate) use dipi_client::view_model::ViewItemKind;
pub(crate) use dipi_client::view_model::ViewOp;
pub(crate) use dipi_core::agent::CompactionStatus;
pub(crate) use dipi_core::events::SessionEvent;
pub(crate) use serde_json::Value;
pub(crate) use serde_json::json;
pub(crate) use std::collections::BTreeMap;
pub(crate) use std::collections::BTreeSet;
pub(crate) use std::collections::HashMap;
pub(crate) use std::collections::HashSet;
pub(crate) use std::path::PathBuf;
pub(crate) use tokio::sync::mpsc;
