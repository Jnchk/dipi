use serde_json::json;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResizeHandle {
    Sidebar,
    Right,
    Input,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HoverDivider {
    pub(crate) handle: ResizeHandle,
    pub(crate) x: usize,
    pub(crate) y: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScrollbarGeometry {
    pub(crate) max_top: usize,
    pub(crate) thumb_top: usize,
    pub(crate) thumb_height: usize,
    pub(crate) track_height: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScrollbarDrag {
    pub(crate) grab_offset: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum QueueKind {
    Steer,
    Queue,
}

impl QueueKind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            QueueKind::Steer => "steer",
            QueueKind::Queue => "queue",
        }
    }

    pub(crate) fn rpc_kind(self) -> &'static str {
        match self {
            QueueKind::Steer => "steer",
            QueueKind::Queue => "queue",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingPrompt {
    pub(crate) id: String,
    pub(crate) kind: QueueKind,
    pub(crate) text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingPromptBlock {
    /// `None` is a blank spacing row between compact prompt boxes.
    pub(crate) rows: Vec<Option<String>>,
    pub(crate) cancel_hits: Vec<PendingCancelHit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PendingCancelHit {
    pub(crate) row_offset: usize,
    pub(crate) button_start_col: usize, // 1-based within main content
    pub(crate) prompt_index: usize,
}

#[derive(Debug, Clone)]
pub(crate) enum SidebarAction {
    SwitchSession(PathBuf),
    NewSession,
    ResumeRecent,
}

#[derive(Debug, Clone)]
pub(crate) struct QuestionModal {
    pub(crate) question_id: String,
    pub(crate) question: String,
    pub(crate) options: Vec<String>,
    pub(crate) selected: usize,
    pub(crate) input_mode: bool,
    pub(crate) input: String,
}

#[derive(Debug, Clone)]
pub(crate) struct DeleteConfirmModal {
    pub(crate) path: PathBuf,
    pub(crate) label: String,
    pub(crate) selected: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptDelivery {
    Normal,
    Steer,
    Queue,
}

impl PromptDelivery {
    pub(crate) fn send_mode(self) -> &'static str {
        match self {
            PromptDelivery::Normal => "auto",
            PromptDelivery::Steer => "steer",
            PromptDelivery::Queue => "follow_up",
        }
    }
}

pub(crate) fn prompt_delivery_for(streaming: bool, as_queue: bool) -> PromptDelivery {
    if !streaming {
        PromptDelivery::Normal
    } else if as_queue {
        PromptDelivery::Queue
    } else {
        PromptDelivery::Steer
    }
}

pub(crate) fn prompt_request_payload(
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
pub(crate) struct QuestionAction {
    pub(crate) question_id: String,
    pub(crate) answer: Option<String>,
    pub(crate) cancelled: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct ActiveSkillInfo {
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct ActiveMcpInfo {
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default, alias = "toolCount")]
    pub(crate) tool_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RightPanelGroup {
    Skills,
    Mcp,
}
