use crate::model::{DeleteConfirmModal, QuestionModal};
use crate::render::pad_display;
use crate::theme::{BOLD, CYAN, GRAY, REVERSE};
use dipi_client::presentation::session_text::display_width;
use dipi_client::presentation::session_text::truncate_chars;
use dipi_client::presentation::session_text::wrap_text;

pub(crate) fn build_question_modal_rows(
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

pub(crate) type DeleteModalHit = (usize, usize, usize);

pub(crate) type DeleteModalRow = (String, &'static str, Vec<DeleteModalHit>);

pub(crate) fn build_delete_confirm_modal_rows(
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
