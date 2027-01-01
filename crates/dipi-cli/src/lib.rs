//! Shared implementation for the `dipi` CLI.

// Shared client transport/config modules live in `dipi-client` and are
// re-exported here so existing `dipi_cli::*` paths and tests remain stable.
pub use dipi_client::{backend, cli, debug_log, local_ipc, modes, tui_config, ws};

pub mod tui {
    pub use dipi_tui::*;
}

pub mod doctor;
pub mod runtime;
pub mod server;
pub mod web_auth;

#[cfg(test)]
mod compatibility_tests {
    #[test]
    fn legacy_tui_and_debug_log_paths_still_resolve() {
        let _ = crate::tui::run_tui;
        let _ = std::mem::size_of::<crate::tui::TuiReconnect>();
        assert_eq!(
            std::any::type_name::<crate::tui::TuiReconnect>(),
            std::any::type_name::<dipi_tui::TuiReconnect>()
        );
        let _ = std::mem::size_of::<crate::debug_log::DebugLogSink>();
        let _ = crate::debug_log::log_event;
        let _ = crate::debug_log::init_global;
    }
}
