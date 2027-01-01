use super::*;

impl TuiApp {
    pub(crate) fn apply_frame_overlays(&self, frame: &mut [String], cols: usize, rows: usize) {
        draw_notification_overlay(frame, &self.notifications, cols, rows);
        for line in frame.iter_mut() {
            if !self.terminal_caps.osc8 {
                *line = strip_osc8_sequences(line);
            }
            if !matches!(
                self.terminal_caps.color_depth,
                ColorDepth::Ansi256 | ColorDepth::TrueColor
            ) {
                *line = degrade_ansi_colors(line, self.terminal_caps.color_depth);
            }
        }
    }
}
