//! Platform-local IPC transport between the TUI client and `dipi serve`.
//!
//! - Unix/macOS: Unix domain socket JSONL stream (permission 0600).
//! - Windows: named pipe JSONL stream derived deterministically from the
//!   configured `--socket`/`DIPI_SOCKET` endpoint path. The path-like option
//!   is still used for diagnostics and the sibling `.token` file.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;
#[cfg(windows)]
use std::time::Instant;

#[cfg(unix)]
pub type LocalStream = tokio::net::UnixStream;
#[cfg(windows)]
pub type LocalStream = tokio::net::windows::named_pipe::NamedPipeClient;

#[cfg(unix)]
pub type LocalServerStream = tokio::net::UnixStream;
#[cfg(windows)]
pub type LocalServerStream = tokio::net::windows::named_pipe::NamedPipeServer;

#[cfg(windows)]
fn is_pipe_path(path: &Path) -> bool {
    path.to_string_lossy()
        .to_ascii_lowercase()
        .starts_with(r"\\.\pipe\")
}

pub fn is_pipe_endpoint(path: &Path) -> bool {
    #[cfg(windows)]
    {
        is_pipe_path(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// Windows named pipe name corresponding to a logical local socket path.
#[cfg(windows)]
pub fn pipe_name_for_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if raw.to_ascii_lowercase().starts_with(r"\\.\pipe\") {
        return raw.into_owned();
    }
    let key = raw.to_lowercase();
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in key.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!(r"\\.\pipe\dipi-serve-{hash:016x}")
}

#[cfg(unix)]
pub fn cleanup_socket_file(path: &Path) {
    let _ = std::fs::remove_file(path);
}

#[cfg(windows)]
pub fn cleanup_socket_file(_path: &Path) {}

/// Path used for the persisted HTTP/WebSocket auth token. For a literal
/// Windows pipe path the token lives under the user temp dir, because a pipe
/// path is not a filesystem file.
pub fn token_path_for_socket(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if is_pipe_path(path) {
        let name: String = path
            .to_string_lossy()
            .rsplit('\\')
            .next()
            .unwrap_or("serve")
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        return std::env::temp_dir()
            .join("dipi")
            .join(format!("{name}.token"));
    }
    path.with_extension("token")
}

#[cfg(unix)]
pub async fn try_connect_local(path: &Path, timeout: Duration) -> Option<LocalStream> {
    match tokio::time::timeout(timeout, tokio::net::UnixStream::connect(path)).await {
        Ok(Ok(stream)) => Some(stream),
        _ => None,
    }
}

#[cfg(windows)]
pub async fn try_connect_local(path: &Path, timeout: Duration) -> Option<LocalStream> {
    use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;
    let name = pipe_name_for_path(path);
    let deadline = Instant::now() + timeout;
    loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(&name) {
            Ok(stream) => return Some(stream),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                if Instant::now() >= deadline {
                    return None;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(_) => return None,
        }
    }
}

/// One-shot connect without the user-facing error wrapper.
#[cfg(unix)]
pub async fn connect_local(path: &Path) -> io::Result<LocalStream> {
    tokio::net::UnixStream::connect(path).await
}

#[cfg(windows)]
pub async fn connect_local(path: &Path) -> io::Result<LocalStream> {
    let name = pipe_name_for_path(path);
    tokio::net::windows::named_pipe::ClientOptions::new().open(&name)
}

/// Local server listener: Unix domain socket on Unix, named pipe on Windows.
pub struct LocalListener {
    path: PathBuf,
    #[cfg(unix)]
    listener: tokio::net::UnixListener,
    #[cfg(windows)]
    pipe_name: String,
    #[cfg(windows)]
    next: Option<tokio::net::windows::named_pipe::NamedPipeServer>,
}

impl LocalListener {
    pub fn bind(path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let listener = tokio::net::UnixListener::bind(path)?;
            Ok(Self {
                path: path.to_path_buf(),
                listener,
            })
        }
        #[cfg(windows)]
        {
            let pipe_name = pipe_name_for_path(path);
            let server = tokio::net::windows::named_pipe::ServerOptions::new()
                .first_pipe_instance(true)
                .create(&pipe_name)?;
            Ok(Self {
                path: path.to_path_buf(),
                pipe_name,
                next: Some(server),
            })
        }
    }

    pub async fn accept(&mut self) -> io::Result<LocalServerStream> {
        #[cfg(unix)]
        {
            let _ = &self.path;
            let (stream, _) = self.listener.accept().await?;
            Ok(stream)
        }
        #[cfg(windows)]
        {
            let server = match self.next.take() {
                Some(server) => server,
                None => {
                    tokio::net::windows::named_pipe::ServerOptions::new().create(&self.pipe_name)?
                }
            };
            server.connect().await?;
            self.next = tokio::net::windows::named_pipe::ServerOptions::new()
                .create(&self.pipe_name)
                .ok();
            Ok(server)
        }
    }

    pub fn endpoint_path(&self) -> &Path {
        &self.path
    }
}
