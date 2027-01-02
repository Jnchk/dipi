# dipi — AI coding assistant

`dipi` is a standalone, Node.js-free Rust coding agent harness with a terminal
TUI, shared `dipi serve` daemon, local/remote clients, tools, skills, and MCP.

Supported desktop platforms: **Linux, macOS, and Windows**. The interactive TUI,
`dipi serve`, local IPC, and remote `--host` WebSocket client are available on all
three platforms with the same layout, rendering, keybindings, folds, notifications,
and protocol behavior.

Detailed documentation is organized by topic under [`docs/`](docs/).

## Build

Requirements: stable Rust (edition 2024; tested with Rust 1.100) and Cargo.
TLS uses `rustls + ring` (no OpenSSL dependency).

```sh
cargo build --release
cargo test --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets
```

The release binary is `target/release/dipi`. For a fully static Linux build use
`cargo build --release --target x86_64-unknown-linux-musl` (after adding the musl
target and tools); Windows builds natively (`target/release/dipi.exe`), and macOS
uses the native `cargo build --release`.

## Quick start

```sh
# Print mode (single-shot)
dipi -p "Summarize this repository"
cat file.txt | dipi -p "Review this"

# JSONL event stream and embedded RPC server
dipi --mode json "Inspect src/main.rs"
dipi --mode rpc --no-session

# Interactive TUI (auto-starts a local `dipi serve` if none is listening)
dipi

# Interactive TUI connected to a remote serve endpoint
dipi --host 127.0.0.1:8765 --token <token>

# Shared local daemon and optional HTTP + WebSocket endpoint
dipi serve
dipi serve --http 127.0.0.1:8765 --token <token>
```

See `dipi --help` for options.

## Configuration

The agent directory defaults to `~/.dipi` (`DIPI_AGENT_DIR` or `--agent-dir`
overrides; an empty `DIPI_AGENT_DIR`/`DIPI_SESSION_DIR` is treated as unset).
Project configuration lives in `<cwd>/.dipi/` and is loaded unless `--no-approve`
is passed. User-level files include `settings.json`, `tui.json`, `models.json`,
`auth.json`, `mcp.json`, `skills/`, and `prompts/`.
