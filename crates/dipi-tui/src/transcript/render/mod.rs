use crate::markdown::{
    LineSource, RenderedLine, push_rendered_span, render_markdown_lines,
    render_markdown_lines_with_source,
};
use crate::render::pad_display;
use crate::theme::{
    COMPACTION_SUMMARY_STYLE, CONTENT_COLUMN, DIM, GRAY, GREEN, LIGHT_ORANGE, LIGHT_RED, MAGENTA,
    NESTED_CALL_CONTINUATION, NESTED_CONTENT_INDENT, NESTED_MARKER_INDENT,
    NESTED_OUTPUT_CONTINUATION, NESTED_OUTPUT_MORE_PREFIX, NESTED_OUTPUT_PREFIX,
    NESTED_THINKING_CONTINUATION, NESTED_THINKING_PREFIX, OUTPUT_CONTINUATION, OUTPUT_MORE_PREFIX,
    OUTPUT_PREFIX, PROMPT_STYLE, RED, SUMMARY_STYLE, YELLOW, content_marker, indented_marker,
};
use crate::transcript::{
    BuiltTranscript, ChildFoldInfo, Entry, FoldBlockInfo, Phase, PhaseItem, StickyKind,
    ensure_blank, phase_activity_status,
};
use dipi_ai::types::ContentBlock;
use dipi_ai::types::StopReason;
use dipi_client::presentation::session_text::display_width;
use dipi_client::presentation::session_text::format_tokens;
use dipi_client::presentation::session_text::truncate_chars;
use dipi_client::presentation::session_text::wrap_text;
use dipi_client::presentation::tool_summary::compact_args;
use dipi_client::presentation::tool_summary::file_edit_active_status;
use dipi_client::presentation::tool_summary::file_edit_status_text;
use dipi_client::presentation::tool_summary::file_edit_summary;
use dipi_client::presentation::tool_summary::format_duration_ms;
use dipi_client::presentation::tool_summary::is_command_or_mcp_name;
use dipi_client::presentation::tool_summary::is_file_tool;
use dipi_client::presentation::tool_summary::normalized_tool_status;
use dipi_client::presentation::tool_summary::tool_category_icon;
use dipi_client::presentation::tool_summary::tool_fold_key;
use dipi_client::presentation::tool_summary::tool_result_status;
use serde_json::Value;
use std::collections::BTreeSet;
use std::collections::HashMap;

mod entry;
mod phase;
mod prompt;
mod thinking;
mod tool;

pub(crate) use entry::*;
pub(crate) use phase::*;
pub(crate) use prompt::*;
pub(crate) use thinking::*;
pub(crate) use tool::*;
