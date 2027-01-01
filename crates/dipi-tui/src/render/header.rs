use super::*;

impl TuiApp {
    pub(crate) fn render_header_bar(&self, frame: &mut [String], width: usize) {
        // Branding-only header; all transient UI feedback goes to the
        // top-right notification overlay.
        let header = format!(" dipi {}", env!("CARGO_PKG_VERSION"));
        if !frame.is_empty() {
            frame[0] = render_header_line(&header, width);
        }
    }
}
