use crate::model::{ResizeHandle, ScrollbarGeometry};
use crate::render::transcript_height_for;
use crate::state::TuiLayoutPrefs;
use crate::theme::{
    AUTOCOMPLETE_MAX_ROWS, BOLD_CYAN, DIVIDER_HIT_HALF_WIDTH, GRAY, MAIN_CONTENT_MIN_WIDTH, RESET,
    RIGHT_SPACE_DEFAULT_WIDTH, SCROLLBAR_THUMB_STYLE, SCROLLBAR_TRACK_STYLE, SCROLLBAR_WIDTH,
    SIDEBAR_MAX_WIDTH, SIDEBAR_MIN_WIDTH,
};

pub(crate) fn model_display_label(provider: &str, id: &str, name: Option<&str>) -> Option<String> {
    let provider = provider.trim();
    let id = id.trim();
    let name = name.map(str::trim).filter(|n| !n.is_empty() && *n != id);
    if let Some(name) = name {
        return Some(name.to_string());
    }
    if provider.is_empty() && id.is_empty() {
        None
    } else if provider.is_empty() {
        Some(id.to_string())
    } else if id.is_empty() {
        Some(provider.to_string())
    } else {
        Some(format!("{provider}/{id}"))
    }
}

pub(crate) fn transcript_content_width(main_w: usize) -> usize {
    main_w.saturating_sub(SCROLLBAR_WIDTH).max(1)
}

pub(crate) fn scrollbar_geometry(
    total_lines: usize,
    viewport_h: usize,
    top: usize,
) -> Option<ScrollbarGeometry> {
    if viewport_h == 0 || total_lines <= viewport_h {
        return None;
    }
    let max_top = total_lines - viewport_h;
    let top = top.min(max_top);
    let thumb_height = ((viewport_h * viewport_h) / total_lines)
        .max(1)
        .min(viewport_h);
    let travel = viewport_h.saturating_sub(thumb_height);
    let thumb_top = if travel == 0 || max_top == 0 {
        0
    } else {
        ((top * travel) + max_top / 2) / max_top
    }
    .min(travel);
    Some(ScrollbarGeometry {
        max_top,
        thumb_top,
        thumb_height,
        track_height: viewport_h,
    })
}

pub(crate) fn scrollbar_top_for_pointer(
    geometry: &ScrollbarGeometry,
    track_offset: usize,
    grab_offset: usize,
) -> usize {
    let travel = geometry.track_height.saturating_sub(geometry.thumb_height);
    if travel == 0 || geometry.max_top == 0 {
        return 0;
    }
    let thumb_top = track_offset.saturating_sub(grab_offset).min(travel);
    (thumb_top * geometry.max_top + travel / 2) / travel
}

pub(crate) fn scrollbar_track_cells(
    geometry: Option<ScrollbarGeometry>,
    height: usize,
    active: bool,
) -> Vec<Option<(char, &'static str)>> {
    match geometry {
        None => vec![None; height],
        Some(geometry) => (0..height)
            .map(|idx| {
                if idx >= geometry.thumb_top
                    && idx < geometry.thumb_top.saturating_add(geometry.thumb_height)
                {
                    Some((
                        '█',
                        if active {
                            BOLD_CYAN
                        } else {
                            SCROLLBAR_THUMB_STYLE
                        },
                    ))
                } else {
                    Some(('│', SCROLLBAR_TRACK_STYLE))
                }
            })
            .collect(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LayoutMetrics {
    pub(crate) sidebar_w: usize,
    pub(crate) main_w: usize,
    pub(crate) right_w: usize,
}

pub(crate) fn layout_metrics(cols: usize, prefs: &TuiLayoutPrefs) -> LayoutMetrics {
    let cols = cols.max(20);
    let default_sidebar = sidebar_width_for(cols);
    let sidebar_w = match prefs.sidebar_width {
        Some(width) => {
            let max = SIDEBAR_MAX_WIDTH.min(cols.saturating_sub(3).max(1));
            let min = SIDEBAR_MIN_WIDTH.min(max);
            width.clamp(min, max)
        }
        None => default_sidebar,
    };
    let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
    let available = cols.saturating_sub(main_x).max(1);
    // Default right reserve is 32 columns (user-draggable larger while preserving
    // the main content floor); the first reserved column is its vertical border.
    let min_main = MAIN_CONTENT_MIN_WIDTH.min(available.saturating_sub(1));
    let max_right = available.saturating_sub(min_main).max(1);
    let desired_right = prefs
        .right_width
        .map(|w| w.max(1))
        .unwrap_or(RIGHT_SPACE_DEFAULT_WIDTH);
    let right_w = desired_right.min(max_right).max(1);
    let main_w = available.saturating_sub(right_w).max(1);
    LayoutMetrics {
        sidebar_w,
        main_w,
        right_w,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn divider_hit_at(
    x: usize,
    y: usize,
    cols: usize,
    rows: usize,
    editor_rows: usize,
    input_footer_rows: usize,
    pending_prompt_rows: usize,
    prefs: &TuiLayoutPrefs,
) -> Option<ResizeHandle> {
    let metrics = layout_metrics(cols, prefs);
    let main_x = if metrics.sidebar_w > 0 {
        metrics.sidebar_w + 1
    } else {
        0
    };
    // Vertical dividers are only hittable on the body rows (not header/footer).
    // Expand the hit zone into the non-main side only: sidebar divider is hittable
    // on two sidebar columns + border; right divider on border + two right-panel
    // columns. This keeps all main-content columns (including fold arrows/text)
    // from being mistaken for a divider drag.
    if y >= 2 && y <= rows.saturating_sub(1) {
        if metrics.sidebar_w > 0 {
            let border = metrics.sidebar_w + 1;
            if x >= border.saturating_sub(DIVIDER_HIT_HALF_WIDTH) && x <= border {
                return Some(ResizeHandle::Sidebar);
            }
        }
        let border = main_x + metrics.main_w + 1;
        if x >= border && x <= border.saturating_add(DIVIDER_HIT_HALF_WIDTH) {
            return Some(ResizeHandle::Right);
        }
    }
    let sep_y = transcript_height_for(rows, editor_rows, input_footer_rows, pending_prompt_rows)
        .saturating_add(pending_prompt_rows)
        .saturating_add(2);
    if x > main_x && x <= main_x + metrics.main_w && y == sep_y {
        return Some(ResizeHandle::Input);
    }
    None
}

pub(crate) fn input_rows_from_drag_y(
    y: usize,
    rows: usize,
    input_footer_rows: usize,
    pending_prompt_rows: usize,
) -> usize {
    let max_rows = rows
        .saturating_sub(4)
        .saturating_sub(input_footer_rows)
        .saturating_sub(pending_prompt_rows)
        .max(1);
    rows.saturating_sub(y)
        .saturating_sub(1)
        .saturating_sub(input_footer_rows)
        .clamp(1, max_rows)
}

pub(crate) fn layout_widths_with(cols: usize, prefs: &TuiLayoutPrefs) -> (usize, usize) {
    let metrics = layout_metrics(cols, prefs);
    (metrics.sidebar_w, metrics.main_w)
}

#[cfg(test)]
pub(crate) fn layout_widths(cols: usize) -> (usize, usize) {
    layout_widths_with(cols, &TuiLayoutPrefs::default())
}

pub(crate) fn sidebar_width_for(cols: usize) -> usize {
    if cols >= 100 {
        28
    } else if cols >= 78 {
        24
    } else if cols >= 62 {
        20
    } else {
        0
    }
}

pub(crate) fn divider_line_ansi(width: usize, hover_col: Option<usize>) -> String {
    let mut out = String::new();
    let mut buf = String::new();
    let flush = |out: &mut String, buf: &mut String| {
        if !buf.is_empty() {
            out.push_str(GRAY);
            out.push_str(buf);
            out.push_str(RESET);
            buf.clear();
        }
    };
    for idx in 0..width {
        if Some(idx) == hover_col {
            flush(&mut out, &mut buf);
            out.push_str(BOLD_CYAN);
            out.push('↕');
            out.push_str(RESET);
        } else {
            buf.push('─');
        }
    }
    flush(&mut out, &mut buf);
    out
}

pub(crate) fn autocomplete_overlay_geometry(
    transcript_h: usize,
    item_count: usize,
) -> (usize, usize) {
    let visible = item_count.min(AUTOCOMPLETE_MAX_ROWS).min(transcript_h);
    (visible, transcript_h.saturating_sub(visible))
}
