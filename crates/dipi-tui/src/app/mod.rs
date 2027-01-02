use crate::editor::{
    Editor, EditorRowGeometry, SessionInputDraft, editor_content_width, editor_visible_rows,
    wrap_editor_lines,
};
use crate::events::TuiMsg;
use crate::markdown::{LineSource, RenderedLine, SearchMatch};
use crate::model::{
    ActiveMcpInfo, ActiveSkillInfo, DeleteConfirmModal, HoverDivider, PendingPrompt,
    QuestionAction, QuestionModal, ResizeHandle, RightPanelGroup, ScrollbarDrag, ScrollbarGeometry,
    SidebarAction,
};
use crate::notifications::Notification;
use crate::render::{
    InputFooterContent, autocomplete_overlay_geometry, build_right_panel_rows, divider_hit_at,
    input_footer_block_rows, input_rows_from_drag_y, layout_metrics, layout_widths_with,
    pending_prompt_block_height, scroll_offset_for_pinned_top, scrollbar_geometry,
    scrollbar_top_for_pointer, transcript_height_for,
};
use dipi_client::backend::SessionBackend;
use dipi_client::presentation::attachments::PendingImage;
use dipi_client::presentation::attachments::PendingTextFile;
use dipi_client::presentation::command_list::AutocompleteItem;
use dipi_client::presentation::command_list::AutocompleteKind;
use dipi_client::presentation::command_list::builtin_commands;
use dipi_client::presentation::session_text::display_cwd;
use dipi_client::terminal_caps::TerminalCapabilities;
use dipi_client::view_model::SessionViewModel;
use dipi_core::agent::CompactionStatus;
#[cfg(test)]
use serde_json::Value;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::PathBuf;
use tokio::sync::mpsc;

use crate::selection::TextSelection;
use crate::sessions::{SessionChoice, sidebar_maps_from_state};
use crate::state::{TuiLayoutPrefs, TuiState, load_tui_state_in};
use crate::terminal::terminal_size;
use crate::theme::{SIDEBAR_MAX_WIDTH, SIDEBAR_MIN_WIDTH};
use crate::transcript::{
    ActivityKind, ChildFoldInfo, ContextUsage, Entry, FoldBlockInfo, context_usage_style,
};

pub(crate) mod events;
pub(crate) mod input;
pub(crate) mod notifications;
pub(crate) mod rpc;
pub(crate) mod sessions;

pub(crate) struct PromptDraftBackup {
    pub(crate) pending_images: Vec<PendingImage>,
    pub(crate) pending_text_files: Vec<PendingTextFile>,
}

pub(crate) struct TuiApp {
    pub(crate) backend: SessionBackend,
    pub(crate) agent_dir: PathBuf,
    pub(crate) entries: Vec<Entry>,
    pub(crate) editor: Editor,
    pub(crate) scroll_from_bottom: usize,
    pub(crate) follow_bottom: bool,
    pub(crate) scroll_pin_top: Option<usize>,
    pub(crate) last_view_top: usize,
    /// (terminal row, terminal column) of the bottom-right jump-to-latest icon.
    pub(crate) bottom_button_hit: Option<(usize, usize, usize)>,
    pub(crate) current_assistant: Option<usize>,
    pub(crate) streaming: bool,
    pub(crate) details_expanded: bool,
    pub(crate) status_message: String,
    pub(crate) session_choices: Vec<SessionChoice>,
    pub(crate) should_quit: bool,
    pub(crate) dirty: bool,
    pub(crate) animation_frame: usize,
    pub(crate) pending_slash: Option<String>,
    pub(crate) current_model_label: String,
    pub(crate) current_thinking: String,
    pub(crate) current_session_label: String,
    pub(crate) current_session_id: String,
    pub(crate) current_session_file: String,
    pub(crate) session_input_drafts: HashMap<String, SessionInputDraft>,
    pub(crate) context_usage: ContextUsage,
    pub(crate) context_dirty: bool,
    pub(crate) sidebar_sessions: Vec<SessionChoice>,
    pub(crate) unread_sessions: HashSet<String>,
    pub(crate) tui_state: TuiState,
    pub(crate) sidebar_seen_counts: HashMap<String, usize>,
    pub(crate) sidebar_seen_streaming: HashMap<String, bool>,
    pub(crate) workspace_cwd: String,
    pub(crate) session_scroll: usize,
    pub(crate) sidebar_dirty: bool,
    /// (terminal row, inclusive start col, inclusive end col) of the `+` button.
    pub(crate) new_session_hit: Option<(usize, usize, usize)>,
    pub(crate) hover_new_session: bool,
    pub(crate) pending_action: Option<SidebarAction>,
    pub(crate) pending_images: Vec<PendingImage>,
    pub(crate) pending_text_files: Vec<PendingTextFile>,
    pub(crate) prompt_draft_backups: HashMap<String, PromptDraftBackup>,
    pub(crate) command_items: Vec<AutocompleteItem>,
    pub(crate) workspace_dirs: Vec<String>,
    pub(crate) workspace_files: Vec<String>,
    pub(crate) autocomplete_items: Vec<AutocompleteItem>,
    pub(crate) autocomplete_selected: usize,
    pub(crate) autocomplete_kind: AutocompleteKind,
    pub(crate) autocomplete_start: usize,
    pub(crate) autocomplete_hit_rows: HashMap<usize, usize>,
    pub(crate) session_hit_rows: HashMap<usize, PathBuf>,
    pub(crate) transcript_dirty: bool,
    pub(crate) cached_rendered: Vec<RenderedLine>,
    pub(crate) cached_fold_lines: HashMap<usize, usize>,
    pub(crate) cached_tool_fold_lines: HashMap<usize, usize>,
    pub(crate) cached_thinking_fold_lines: HashMap<usize, usize>,
    pub(crate) cached_prompt_fold_lines: HashMap<usize, usize>,
    pub(crate) cached_fold_blocks: Vec<FoldBlockInfo>,
    pub(crate) cached_child_folds: Vec<ChildFoldInfo>,
    pub(crate) cached_width: usize,
    pub(crate) cached_expanded: bool,
    pub(crate) cached_activity_status: Option<ActivityKind>,
    pub(crate) fold_overrides: HashMap<usize, bool>,
    pub(crate) tool_overrides: HashMap<usize, bool>,
    pub(crate) thinking_overrides: HashMap<usize, bool>,
    pub(crate) prompt_overrides: HashMap<usize, bool>,
    pub(crate) fold_hit_rows: HashMap<usize, usize>,
    pub(crate) tool_fold_hit_rows: HashMap<usize, usize>,
    pub(crate) thinking_fold_hit_rows: HashMap<usize, usize>,
    pub(crate) prompt_fold_hit_rows: HashMap<usize, usize>,
    pub(crate) selection: Option<TextSelection>,
    pub(crate) pending_clipboard_escape: Option<String>,
    pub(crate) notifications: Vec<Notification>,
    pub(crate) pending_prompts: Vec<PendingPrompt>,
    pub(crate) pending_cancel_hit_rows: HashMap<usize, (usize, usize, usize)>,
    pub(crate) prev_frame: Vec<String>,
    pub(crate) prev_cursor: Option<(usize, usize)>,
    pub(crate) last_size: (usize, usize),
    pub(crate) layout_prefs: TuiLayoutPrefs,
    pub(crate) resize_drag: Option<ResizeHandle>,
    pub(crate) scrollbar_drag: Option<ScrollbarDrag>,
    pub(crate) hover_scrollbar: bool,
    pub(crate) question_modal: Option<QuestionModal>,
    pub(crate) question_hit_rows: HashMap<usize, usize>,
    pub(crate) pending_question_answer: Option<QuestionAction>,
    pub(crate) delete_confirm_modal: Option<DeleteConfirmModal>,
    pub(crate) delete_confirm_hit_rows: Vec<(usize, usize, usize, usize)>,
    pub(crate) pending_delete_session: Option<PathBuf>,
    pub(crate) hover_divider: Option<HoverDivider>,
    pub(crate) hover_sidebar_row: Option<usize>,
    pub(crate) sidebar_focused: bool,
    pub(crate) sidebar_keyboard_index: usize,
    pub(crate) sidebar_filter: String,
    pub(crate) last_copy_prefix_ends: Vec<usize>,
    pub(crate) last_copy_content_ends: Vec<usize>,
    pub(crate) last_copy_join_previous: Vec<bool>,
    pub(crate) last_copy_skip: Vec<bool>,
    pub(crate) last_copy_skip_ranges: Vec<Option<(usize, usize)>>,
    pub(crate) last_copy_sources: Vec<Option<LineSource>>,
    pub(crate) editor_row_geometries: Vec<EditorRowGeometry>,
    pub(crate) compaction_status: Option<CompactionStatus>,
    pub(crate) compaction_status_dirty: bool,
    pub(crate) active_skills: Vec<ActiveSkillInfo>,
    pub(crate) active_mcp: Vec<ActiveMcpInfo>,
    pub(crate) right_panel_skills_collapsed: bool,
    pub(crate) right_panel_mcp_collapsed: bool,
    pub(crate) right_panel_scroll: usize,
    pub(crate) right_panel_hit_rows: HashMap<usize, (RightPanelGroup, usize, usize)>,
    pub(crate) hover_right_panel_row: Option<usize>,
    pub(crate) prompt_completion_seq: u64,
    pub(crate) prompt_rpc_failed: bool,
    pub(crate) connection_lost: bool,
    pub(crate) pending_reconnect: bool,
    pub(crate) reconnect_attempt: u32,
    pub(crate) next_reconnect_at: Option<std::time::Instant>,
    pub(crate) reconnect_in_flight: bool,
    pub(crate) connection_lost_message: String,
    pub(crate) rename_target: Option<PathBuf>,
    pub(crate) search_query: String,
    pub(crate) search_case_sensitive: bool,
    pub(crate) search_matches: Vec<SearchMatch>,
    pub(crate) search_current: Option<usize>,
    pub(crate) search_dirty: bool,
    pub(crate) pending_scroll_to_line: Option<usize>,
    pub(crate) keyboard_selecting: bool,
    pub(crate) transcript_screen_rows: (usize, usize),
    pub(crate) terminal_caps: TerminalCapabilities,
    pub(crate) clipboard_command: Option<String>,
    pub(crate) view: SessionViewModel,
    pub(crate) view_entry_indices: HashMap<String, usize>,
    /// View item ids hidden by a local `/clear` until the next snapshot.
    pub(crate) cleared_view_item_ids: HashSet<String>,
    pub(crate) optimistic_pending: Vec<(String, String)>,
    pub(crate) optimistic_entry_indices: HashMap<String, usize>,
    pub(crate) needs_snapshot: bool,
    pub(crate) out_tx: Option<mpsc::UnboundedSender<TuiMsg>>,
    pub(crate) bg_seq: u64,
    pub(crate) bg_context: HashMap<String, String>,
    pub(crate) bg_session: HashMap<String, String>,
}

impl TuiApp {
    pub(crate) fn new(backend: SessionBackend, startup_cwd: PathBuf, agent_dir: PathBuf) -> Self {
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
            prompt_draft_backups: HashMap::new(),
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
            prompt_completion_seq: 0,
            prompt_rpc_failed: false,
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
            cleared_view_item_ids: HashSet::new(),
            optimistic_pending: Vec::new(),
            optimistic_entry_indices: HashMap::new(),
            needs_snapshot: false,
            out_tx: None,
            bg_seq: 0,
            bg_context: HashMap::new(),
            bg_session: HashMap::new(),
        }
    }
}

impl TuiApp {
    pub(crate) fn has_session(&self) -> bool {
        !self.current_session_id.is_empty() || !self.current_session_file.is_empty()
    }
}

impl TuiApp {
    pub(crate) fn any_sidebar_streaming(&self) -> bool {
        self.sidebar_sessions
            .iter()
            .any(|session| session.streaming)
    }
}

impl TuiApp {
    pub(crate) fn layout_widths(&self, cols: usize) -> (usize, usize) {
        layout_widths_with(cols, &self.layout_prefs)
    }
}

impl TuiApp {
    pub(crate) fn jump_to_bottom(&mut self) {
        self.follow_bottom = true;
        self.scroll_pin_top = None;
        self.scroll_from_bottom = 0;
        self.dirty = true;
    }
}

impl TuiApp {
    pub(crate) fn input_footer_content(&self) -> InputFooterContent {
        let safe = |text: &str| {
            dipi_client::presentation::session_text::sanitize_control_chars(text).replace('\n', "␊")
        };
        let cwd = display_cwd(&self.workspace_cwd);
        let cwd = if cwd.trim().is_empty() {
            "-".to_string()
        } else {
            safe(&cwd)
        };
        let model = if self.current_model_label.trim().is_empty() {
            "-".to_string()
        } else {
            safe(&self.current_model_label)
        };
        let thinking = if self.current_thinking.trim().is_empty() {
            "off".to_string()
        } else {
            safe(&self.current_thinking)
        };
        let context_full = safe(
            &self
                .context_usage
                .header_label()
                .unwrap_or_else(|| "ctx -".to_string()),
        );
        let context_compact = safe(
            &self
                .context_usage
                .compact_label()
                .unwrap_or_else(|| "ctx -".to_string()),
        );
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
}

impl TuiApp {
    pub(crate) fn input_footer_rows_now(&self, main_w: usize) -> usize {
        input_footer_block_rows(main_w, &self.input_footer_content())
    }
}

impl TuiApp {
    pub(crate) fn pending_prompt_rows_now(&self, main_w: usize) -> usize {
        pending_prompt_block_height(&self.pending_prompts, main_w)
            + self.attachment_preview_block(main_w).len()
    }
}

impl TuiApp {
    pub(crate) fn editor_rows_now(&self, main_w: usize, rows: usize) -> usize {
        let footer_rows = self.input_footer_rows_now(main_w);
        let pending_rows = self.pending_prompt_rows_now(main_w);
        let visuals = wrap_editor_lines(&self.editor.lines, editor_content_width(main_w));
        editor_visible_rows(
            visuals.len(),
            self.layout_prefs.input_rows,
            rows.saturating_sub(footer_rows.saturating_add(pending_rows)),
        )
    }
}

impl TuiApp {
    pub(crate) fn transcript_view_height_now(&self, main_w: usize, rows: usize) -> usize {
        let editor_rows = self.editor_rows_now(main_w, rows);
        let footer_rows = self.input_footer_rows_now(main_w);
        let pending_rows = self.pending_prompt_rows_now(main_w);
        transcript_height_for(rows, editor_rows, footer_rows, pending_rows)
    }
}

impl TuiApp {
    pub(crate) fn divider_hit_at(
        &self,
        x: usize,
        y: usize,
        cols: usize,
        rows: usize,
    ) -> Option<ResizeHandle> {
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
}

impl TuiApp {
    pub(crate) fn update_hover(&mut self, x: usize, y: usize) {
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
}

impl TuiApp {
    pub(crate) fn scrollbar_hit_at(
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
}

impl TuiApp {
    pub(crate) fn set_scroll_top_from_scrollbar(&mut self, top: usize, cols: usize, rows: usize) {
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
}

impl TuiApp {
    pub(crate) fn update_scrollbar_drag(&mut self, y: usize, cols: usize, rows: usize) -> bool {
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
}

impl TuiApp {
    pub(crate) fn start_scrollbar_drag(
        &mut self,
        x: usize,
        y: usize,
        cols: usize,
        rows: usize,
    ) -> bool {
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
}

impl TuiApp {
    pub(crate) fn scroll_transcript(&mut self, delta: isize) {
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
}

impl TuiApp {
    pub(crate) fn apply_resize_drag(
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
}

impl TuiApp {
    #[cfg(test)]
    pub(crate) async fn request(&self, command: &str, args: Value) -> Result<Value, String> {
        self.backend.request(command, args).await
    }
}

impl TuiApp {
    pub(crate) fn hit_bottom_button(&self, x: usize, y: usize) -> bool {
        self.question_modal.is_none()
            && self.delete_confirm_modal.is_none()
            && !self.follow_bottom
            && self
                .bottom_button_hit
                .is_some_and(|(row, start, end)| y == row && x >= start && x <= end)
    }
}

impl TuiApp {
    pub(crate) fn right_panel_hit_at(&self, x: usize, y: usize) -> Option<RightPanelGroup> {
        self.right_panel_hit_rows
            .get(&y)
            .and_then(|(group, start, end)| (x >= *start && x <= *end).then_some(*group))
    }
}

impl TuiApp {
    pub(crate) fn toggle_right_panel_group(&mut self, group: RightPanelGroup) {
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
}

impl TuiApp {
    pub(crate) fn scroll_right_panel(&mut self, delta: isize) {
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
}

impl TuiApp {
    pub(crate) fn is_compacting(&self) -> bool {
        self.view.meta.is_compacting
            || self
                .compaction_status
                .as_ref()
                .is_some_and(|status| status.status == "running")
    }
}
