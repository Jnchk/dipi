//! Shared client transport, configuration, and pure presentation logic.
//!
//! Reused by the TUI binary and future GUI frontends. This crate does not
//! depend on any terminal or GUI toolkit.

pub mod backend;
pub mod cli;
pub mod debug_log;
pub mod framing;
pub mod local_ipc;
pub mod modes;
pub mod presentation;
pub mod terminal_caps;
pub mod tui_config;
pub mod view_model;
pub mod ws;
