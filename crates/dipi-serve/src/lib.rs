use crate::web_auth::AuthState;
use dipi_ai::CancelToken;
use dipi_client::backend;
use dipi_client::cli::CliArgs;
use dipi_client::framing::{BoundedLineError, MAX_WIRE_FRAME_BYTES, read_bounded_line};
use dipi_client::local_ipc;
use dipi_client::modes::{response_error, response_success};
use dipi_hub::broadcaster::ViewSink;
use dipi_hub::hub::SessionEntry as HubSessionEntry;
use dipi_hub::rpc::{RpcLaunchContext, dispatch_rpc, dispatch_rpc_with_cancel};
use dipi_hub::{Hub, HubBuilder};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

fn response_error_with_code(
    id: Option<Value>,
    command: &str,
    code: &str,
    message: impl Into<String>,
) -> Value {
    let mut value = response_error(id, command, message);
    if let Some(obj) = value.as_object_mut() {
        obj.insert("errorCode".into(), json!(code));
    }
    value
}

async fn hub_rpc(hub: &Arc<Hub>, launch: &RpcLaunchContext, value: Value) -> Value {
    dispatch_rpc(hub, &dipi_hub::Requester::User, launch, value).await
}

async fn hub_rpc_with_cancel(
    hub: &Arc<Hub>,
    launch: &RpcLaunchContext,
    value: Value,
    cancel: Option<CancelToken>,
) -> Value {
    dispatch_rpc_with_cancel(hub, &dipi_hub::Requester::User, launch, value, cancel).await
}
#[cfg(unix)]
fn set_private_permissions(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
fn set_private_permissions(_path: &Path, _mode: u32) {}

mod connection;
mod http;
mod lifecycle;
mod options;
mod outbox;
#[cfg(test)]
mod tests;
pub mod web_auth;
mod ws;

pub(crate) use connection::*;
pub(crate) use http::*;
pub(crate) use options::*;
pub(crate) use outbox::*;
pub(crate) use ws::*;

pub use lifecycle::run_serve;
