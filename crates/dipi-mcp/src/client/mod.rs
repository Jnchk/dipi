use crate::config::ResolvedTransport;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, oneshot};

mod http;
mod jsonrpc;
mod session;
mod stdio;
mod types;

pub use jsonrpc::*;
pub use session::McpClient;
pub use types::*;

#[cfg(test)]
mod tests;
