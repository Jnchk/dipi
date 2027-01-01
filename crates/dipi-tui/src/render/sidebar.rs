use crate::model::{ActiveMcpInfo, ActiveSkillInfo, RightPanelGroup};
use crate::render::pad_display;
use crate::sessions::{SessionChoice, session_display_title};
use crate::theme::{
    ACTIVITY_TRAIL_STYLES, BOLD, CYAN, DIM, RESET, REVERSE, SIDEBAR_CURRENT_HOVER_STYLE,
    SIDEBAR_FLAG_GAP, SIDEBAR_HOVER_STYLE, SIDEBAR_RIGHT_PADDING, SIDEBAR_UNREAD_HOVER_STYLE,
    STREAMING_SPINNER_FRAMES,
};
use dipi_client::presentation::session_text::display_width;
use dipi_client::presentation::session_text::truncate_chars;
use std::collections::HashMap;

pub(crate) fn streaming_spinner(frame: usize) -> &'static str {
    STREAMING_SPINNER_FRAMES[frame % STREAMING_SPINNER_FRAMES.len()]
}

/// Sidebar heading with the `Sessions` label on the left and a right-aligned
/// clickable `+` new-session button. Returns the styled row and the button's
/// inclusive 1-based column range within the sidebar.
pub(crate) fn render_sidebar_heading(
    width: usize,
    hovered: bool,
) -> (String, Option<(usize, usize)>) {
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
pub(crate) struct RightPanelRow {
    pub(crate) text: String,
    pub(crate) group: Option<RightPanelGroup>,
    pub(crate) dim: bool,
}

pub(crate) fn build_right_panel_rows(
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
pub(crate) type RightPanelHitMap = HashMap<usize, (RightPanelGroup, usize, usize)>;

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_right_panel_lines(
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

pub(crate) fn sidebar_session_style(is_current: bool, unread: bool, hovered: bool) -> &'static str {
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

pub(crate) fn sidebar_session_text(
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
pub(crate) fn sidebar_spinner_style(base_style: &str) -> &'static str {
    if base_style == REVERSE || base_style == SIDEBAR_CURRENT_HOVER_STYLE {
        "\x1b[48;5;172m"
    } else {
        ACTIVITY_TRAIL_STYLES[0]
    }
}

/// Apply the row style while overriding only the streaming spinner's color with
/// the footer scanner palette. Glyphs and rotation are unchanged.
pub(crate) fn styled_sidebar_session_text(text: &str, base_style: &str, spinner: &str) -> String {
    let Some(idx) = text.rfind(spinner) else {
        return format!("{base_style}{text}{RESET}");
    };
    let spinner_style = sidebar_spinner_style(base_style);
    let before = &text[..idx];
    let after = &text[idx + spinner.len()..];
    format!("{base_style}{before}{spinner_style}{spinner}{RESET}{base_style}{after}{RESET}")
}
