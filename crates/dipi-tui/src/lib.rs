//! Terminal user interface crate for `dipi`.

pub(crate) mod app;
pub(crate) mod clipboard;
pub(crate) mod editor;
pub(crate) mod events;
pub(crate) mod input;
pub(crate) mod markdown;
pub(crate) mod model;
pub(crate) mod notifications;
pub(crate) mod render;
pub(crate) mod runtime;
pub(crate) mod selection;
pub(crate) mod sessions;
pub(crate) mod state;
pub(crate) mod terminal;
pub(crate) mod theme;
pub(crate) mod transcript;

#[cfg(test)]
mod stale_session_rpc_tests;
#[cfg(test)]
mod tests;

pub use runtime::{TuiReconnect, run_tui};
