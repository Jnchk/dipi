use crate::theme::{
    ACTIVITY_HOLD_END, ACTIVITY_HOLD_START, ACTIVITY_INACTIVE_STYLES, ACTIVITY_SCANNER_WIDTH,
    ACTIVITY_TRAIL_STEPS, ACTIVITY_TRAIL_STYLES,
};
use crate::transcript::{Entry, Phase};
use dipi_ai::types::ContentBlock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActivityKind {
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
    pub(crate) fn icon(self) -> &'static str {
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

    pub(crate) fn label(self) -> &'static str {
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

    pub(crate) fn is_active(self) -> bool {
        !matches!(self, ActivityKind::Idle)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ActivityScannerState {
    pub(crate) active_position: usize,
    pub(crate) is_holding: bool,
    pub(crate) hold_progress: usize,
    pub(crate) hold_total: usize,
    pub(crate) movement_progress: usize,
    pub(crate) movement_total: usize,
    pub(crate) is_moving_forward: bool,
}

pub(crate) fn activity_scanner_state(frame: usize) -> ActivityScannerState {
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

pub(crate) fn activity_scanner_color_index(
    state: ActivityScannerState,
    char_index: usize,
) -> Option<usize> {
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

pub(crate) fn activity_scanner_inactive_style(state: ActivityScannerState) -> &'static str {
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

pub(crate) fn activity_scanner_cell(frame: usize, char_index: usize) -> (char, &'static str) {
    let state = activity_scanner_state(frame);
    if let Some(index) = activity_scanner_color_index(state, char_index) {
        ('■', ACTIVITY_TRAIL_STYLES[index])
    } else {
        ('⬝', activity_scanner_inactive_style(state))
    }
}

pub(crate) fn tool_activity_kind(name: &str) -> ActivityKind {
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

pub(crate) fn phase_activity_status(phase: &Phase, entries: &[Entry]) -> Option<ActivityKind> {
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
