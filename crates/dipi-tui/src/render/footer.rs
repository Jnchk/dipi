use crate::markdown::RenderedLine;
use crate::model::{PendingCancelHit, PendingPrompt, PendingPromptBlock, QueueKind};
use crate::render::{pad_ansi_to_width, truncate_left_with_ellipsis};
use crate::theme::{
    ACTIVITY_SCANNER_WIDTH, FOOTER_HINTS, INPUT_FOOTER_BG, INPUT_FOOTER_BOTTOM_GAP,
    INPUT_FOOTER_CWD_STYLE, INPUT_FOOTER_IDLE_STYLE, INPUT_FOOTER_MODEL_STYLE, INPUT_FOOTER_PAD_X,
    INPUT_FOOTER_SEP_STYLE, INPUT_FOOTER_STATUS_STYLE, INPUT_FOOTER_THINKING_STYLE,
    MAX_PENDING_PROMPTS, PENDING_PROMPT_BUTTON_RESERVE, PENDING_PROMPT_CANCEL,
    PENDING_PROMPT_PREFIX_WIDTH, PROMPT_STYLE, RESET,
};
use crate::transcript::ActivityKind;
use dipi_client::presentation::session_text::display_width;
use dipi_client::presentation::session_text::sanitize_control_chars;
use dipi_client::presentation::session_text::truncate_chars;
use dipi_client::presentation::session_text::wrap_text;

fn footer_safe(text: &str) -> String {
    sanitize_control_chars(text).replace('\n', "␊")
}

pub(crate) fn merge_pending_prompts(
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

pub(crate) fn build_pending_prompt_block(
    prompts: &[PendingPrompt],
    main_w: usize,
) -> PendingPromptBlock {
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

pub(crate) fn pending_prompt_block_height(prompts: &[PendingPrompt], main_w: usize) -> usize {
    build_pending_prompt_block(prompts, main_w).rows.len()
}

pub(crate) fn transcript_height_for(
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

pub(crate) fn scroll_offset_for_pinned_top(
    total_lines: usize,
    transcript_h: usize,
    pinned_top: usize,
) -> usize {
    total_lines.saturating_sub(pinned_top.saturating_add(transcript_h))
}

pub(crate) fn footer_text(streaming: bool) -> String {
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

pub(crate) fn activity_status_text(kind: ActivityKind) -> String {
    format!("{} {}", kind.icon(), kind.label())
}

pub(crate) fn activity_status_text_width(kind: ActivityKind) -> usize {
    display_width(kind.icon()) + 1 + display_width(kind.label())
}

pub(crate) fn activity_status_style(kind: ActivityKind) -> &'static str {
    if kind.is_active() {
        INPUT_FOOTER_STATUS_STYLE
    } else {
        INPUT_FOOTER_IDLE_STYLE
    }
}

pub(crate) fn activity_status_visible_width(kind: ActivityKind, include_scanner: bool) -> usize {
    let base = activity_status_text_width(kind);
    if kind.is_active() && include_scanner {
        base + 1 + ACTIVITY_SCANNER_WIDTH
    } else {
        base
    }
}

pub(crate) fn max_active_activity_status_width() -> usize {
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

pub(crate) fn activity_status_ansi(
    kind: ActivityKind,
    frame: usize,
    include_scanner: bool,
) -> String {
    let text = activity_status_text(kind);
    let style = activity_status_style(kind);
    if kind.is_active() && include_scanner {
        let width = activity_status_text_width(kind) + 1 + ACTIVITY_SCANNER_WIDTH;
        RenderedLine::activity(text, style).to_ansi_with_frame(width, frame, true)
    } else {
        format!("{style}{text}{RESET}")
    }
}

pub(crate) fn input_footer_inner_width(main_w: usize) -> usize {
    let pad = INPUT_FOOTER_PAD_X.min(main_w / 2);
    main_w.saturating_sub(pad * 2).max(1)
}

pub(crate) fn input_footer_right_full(model: &str, thinking: &str, context: &str) -> String {
    format!(
        "{} | {} | {}",
        footer_safe(model),
        footer_safe(thinking),
        footer_safe(context)
    )
}

pub(crate) fn fit_input_footer_right_parts(
    model: &str,
    thinking: &str,
    context_full: &str,
    context_compact: &str,
    width: usize,
) -> (String, Option<String>, Option<String>) {
    let model = footer_safe(model);
    let thinking = footer_safe(thinking);
    let context_full = footer_safe(context_full);
    let context_compact = footer_safe(context_compact);
    let model = model.as_str();
    let thinking = thinking.as_str();
    let context_full = context_full.as_str();
    let context_compact = context_compact.as_str();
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
pub(crate) fn fit_input_footer_right(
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

pub(crate) fn input_footer_sep_ansi() -> String {
    format!("{INPUT_FOOTER_SEP_STYLE} | {RESET}")
}

pub(crate) fn render_input_footer_right_ansi(
    model: &str,
    thinking: Option<&str>,
    context: Option<&str>,
    context_style: &str,
) -> String {
    let mut out = format!("{INPUT_FOOTER_MODEL_STYLE}{}{RESET}", footer_safe(model));
    if let Some(thinking) = thinking {
        out.push_str(&input_footer_sep_ansi());
        out.push_str(&format!(
            "{INPUT_FOOTER_THINKING_STYLE}{}{RESET}",
            footer_safe(thinking)
        ));
    }
    if let Some(context) = context {
        out.push_str(&input_footer_sep_ansi());
        out.push_str(&format!("{context_style}{}{RESET}", footer_safe(context)));
    }
    out
}

pub(crate) fn fit_input_footer_left(
    cwd: &str,
    kind: ActivityKind,
    frame: usize,
    width: usize,
) -> (String, usize) {
    let cwd = footer_safe(cwd);
    let cwd = cwd.as_str();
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
pub(crate) struct InputFooterContent {
    pub(crate) cwd: String,
    pub(crate) status: ActivityKind,
    pub(crate) model: String,
    pub(crate) thinking: String,
    pub(crate) context_full: String,
    pub(crate) context_compact: String,
    pub(crate) context_style: &'static str,
}

pub(crate) fn input_footer_required_rows(main_w: usize, content: &InputFooterContent) -> usize {
    let inner_w = input_footer_inner_width(main_w);
    let left_w = display_width(&footer_safe(&content.cwd)) + 3 + max_active_activity_status_width();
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

pub(crate) fn input_footer_block_rows(main_w: usize, content: &InputFooterContent) -> usize {
    input_footer_required_rows(main_w, content) + INPUT_FOOTER_BOTTOM_GAP
}

pub(crate) fn with_input_footer_bg(raw: &str) -> String {
    let rebg = format!("{RESET}{INPUT_FOOTER_BG}");
    format!("{INPUT_FOOTER_BG}{}{RESET}", raw.replace(RESET, &rebg))
}

pub(crate) fn wrap_input_footer_inner(inner_ansi: &str, main_w: usize) -> String {
    let pad = INPUT_FOOTER_PAD_X.min(main_w / 2);
    let inner_w = input_footer_inner_width(main_w);
    let inner = pad_ansi_to_width(inner_ansi, inner_w);
    let right_pad = main_w.saturating_sub(pad + inner_w);
    let raw = format!("{}{}{}", " ".repeat(pad), inner, " ".repeat(right_pad));
    with_input_footer_bg(&raw)
}

pub(crate) fn render_input_footer_rows(
    content: &InputFooterContent,
    frame: usize,
    main_w: usize,
) -> Vec<String> {
    let content = InputFooterContent {
        cwd: footer_safe(&content.cwd),
        status: content.status,
        model: footer_safe(&content.model),
        thinking: footer_safe(&content.thinking),
        context_full: footer_safe(&content.context_full),
        context_compact: footer_safe(&content.context_compact),
        context_style: content.context_style,
    };
    let content = &content;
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

#[cfg(test)]
mod footer_safety_tests {
    use super::*;

    #[test]
    fn footer_sanitizes_control_sequences_in_cwd_and_model() {
        let content = InputFooterContent {
            cwd: "/tmp/bad\x1b[31mred\nnext".into(),
            status: ActivityKind::Idle,
            model: "evil\x1b]52;c;AAAA\x07model".into(),
            thinking: "high\x1b[2J".into(),
            context_full: "ctx 1% 1/100".into(),
            context_compact: "ctx 1%".into(),
            context_style: "",
        };
        let rows = render_input_footer_rows(&content, 0, 120);
        assert!(!rows.is_empty());
        for row in &rows {
            assert!(!row.contains("\x1b[31m"), "{row:?}");
            assert!(!row.contains("\x1b]52"), "{row:?}");
            assert!(!row.contains("\x1b[2J"), "{row:?}");
            assert!(!row.contains('\n'), "{row:?}");
        }
        let joined = rows.join("\n");
        assert!(joined.contains('␛'), "{joined:?}");
        assert!(joined.contains('␊'), "{joined:?}");
        let truncated = truncate_left_with_ellipsis("/tmp/\x1b[31mvery-long-path", 12);
        assert!(!truncated.contains("\x1b[31m"), "{truncated:?}");
    }

    #[test]
    fn app_footer_content_sanitizes_fields_before_rendering() {
        let rows = render_input_footer_rows(
            &InputFooterContent {
                cwd: "cwd\x1b[31m".into(),
                status: ActivityKind::Idle,
                model: "m\x07".into(),
                thinking: "off".into(),
                context_full: "ctx -".into(),
                context_compact: "ctx -".into(),
                context_style: "",
            },
            0,
            100,
        );
        let joined = rows.join("\n");
        assert!(!joined.contains("\x1b[31m"), "{joined:?}");
        assert!(!joined.contains('\x07'), "{joined:?}");
    }
}
