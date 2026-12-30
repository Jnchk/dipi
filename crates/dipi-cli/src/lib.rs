//! Shared implementation for the `dipi` CLI.

// Shared client transport/config modules live in `dipi-client` and are
// re-exported here so existing `dipi_cli::*` paths and tests remain stable.
pub use dipi_client::{backend, cli, local_ipc, modes, tui_config, ws};

pub mod debug_log;
pub mod doctor;
pub mod runtime;
pub mod server;
pub mod tui;
pub mod web_auth;
