//! Shared implementation for the `dipi` CLI.

#[cfg(unix)]
pub mod backend;
pub mod cli;
pub mod modes;
pub mod runtime;
#[cfg(unix)]
pub mod server;
#[cfg(unix)]
pub mod tui;
