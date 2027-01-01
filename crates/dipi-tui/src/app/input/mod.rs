use crate::app::TuiApp;
use crate::clipboard::{copy_via_external_command, osc52_clipboard_sequence};
use crate::editor::{editor_cursor_at_screen_pos, editor_selection_char_range};
use crate::input::Key;
use crate::markdown::{LineSource, compute_search_matches};
use crate::model::{HoverDivider, ResizeHandle, SidebarAction};
use crate::notifications::{NotificationKey, NotificationLevel};
use crate::render::{layout_metrics, transcript_content_width};
use dipi_ai::types::ContentBlock;
use dipi_client::presentation::command_list::AutocompleteItem;
use dipi_client::presentation::command_list::AutocompleteKind;
use dipi_client::presentation::command_list::filter_command_items;
use dipi_client::presentation::command_list::filter_file_items;
use dipi_client::presentation::session_text::char_display_width;
use serde_json::json;
use std::collections::HashSet;

use crate::selection::{
    ScreenPos, TextSelection, clamp_screen_pos, extract_selected_text_with_metadata,
    selection_pane_bounds_with, strip_ansi_sequences,
};
use crate::sessions::{session_display_title, toggle_visible_fold_overrides};
use crate::state::save_tui_state_in;
use crate::terminal::terminal_size;
use crate::theme::{COPIED_NOTICE, COPIED_NOTIFICATION_TTL};
use crate::transcript::{
    Entry, build_transcript_with_all_overrides, compaction_status_line, ensure_blank,
};

mod autocomplete;
mod click;
mod clipboard;
mod key;
mod modal;
mod search;
mod selection;
