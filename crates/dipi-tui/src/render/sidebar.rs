use crate::app::TuiApp;
use crate::model::{ActiveMcpInfo, ActiveSkillInfo, RightPanelGroup};
use crate::render::layout_metrics;
use crate::render::{fixed_style, pad_display};
use crate::sessions::{
    SessionChoice, session_choice_key, session_display_title, session_matches_filter,
    sidebar_session_hit_rows,
};
use crate::theme::{
    ACTIVITY_TRAIL_STYLES, BOLD, CYAN, DIM, LIGHT_ORANGE, RESET, REVERSE,
    SIDEBAR_CURRENT_HOVER_STYLE, SIDEBAR_FLAG_GAP, SIDEBAR_HOVER_STYLE, SIDEBAR_RIGHT_PADDING,
    SIDEBAR_SESSION_ITEM_HEIGHT, SIDEBAR_SESSIONS_TOP, SIDEBAR_SPINNER_TICK_FRAMES,
    SIDEBAR_UNREAD_HOVER_STYLE, STREAMING_SPINNER_FRAMES,
};
use dipi_client::presentation::session_text::display_width;
use dipi_client::presentation::session_text::truncate_chars;
use std::collections::HashMap;
use std::path::PathBuf;

type SidebarBuild = (
    Vec<String>,
    HashMap<usize, PathBuf>,
    Option<(usize, usize, usize)>,
);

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

impl TuiApp {
    pub(crate) fn render_right_panel_into(
        &mut self,
        frame: &mut [String],
        rows: usize,
        body_h: usize,
        main_x: usize,
        main_w: usize,
        cols: usize,
    ) {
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
    }
}

impl TuiApp {
    pub(crate) fn build_sidebar_lines(&mut self, sidebar_w: usize, body_h: usize) -> SidebarBuild {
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
                sidebar_lines[0] = fixed_style(LIGHT_ORANGE, &filter_text, sidebar_w);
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
        (sidebar_lines, session_hit_rows, new_session_hit)
    }
}
