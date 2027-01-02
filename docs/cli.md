# CLI Reference

## Run modes

```sh
# Print mode (single-shot)
dipi -p "Summarize this repository"
cat file.txt | dipi -p "Review this"

# JSONL event stream
dipi --mode json "Inspect src/main.rs"

# RPC JSONL server on stdin/stdout
dipi --mode rpc --no-session

# Interactive TUI (thin client; auto-starts a local `dipi serve` if none is listening)
dipi

# Interactive TUI connected to a remote serve HTTP/WebSocket endpoint
dipi --host 127.0.0.1:8765 --token <token>

# Shared local session daemon (Unix socket on Linux/macOS, Windows named pipe;
# optional HTTP/WebSocket endpoint for remote clients, no browser Web UI page)
dipi serve

# Optional HTTP + WebSocket endpoint (token auth; /health and /ws only)
dipi serve --http 127.0.0.1:8765 --token <token>
```

## Common options

- Models: `--provider`, `--model <id|name|provider/id[:thinking]>`, `--thinking`,
  `--api-key`, `--models`, `--list-models [search]`
- Sessions: `-c/--continue`, `-r/--resume`, `--session <path|id>`,
  `--session-id <id>`, `--fork <path|id>`, `--session-dir`, `--no-session`,
  `-n/--name`
- Config: `--agent-dir <dir>` (or `DIPI_AGENT_DIR`), `--no-approve`
- TUI connection: `--host <host[:port]>` (or `ws://`/`wss://`/`http://`/`https://`),
  `--token <token>` (also `DIPI_SERVE_TOKEN` or `tui.json` token; an `@path` value reads a persisted token file)
- Tools/resources: `-t/--tools`, `-xt/--exclude-tools`, `-nbt/--no-builtin-tools`,
  `-nt/--no-tools`, `--no-mcp`, `--skill`, `--no-skills`,
  `--prompt-template`, `--no-prompt-templates`, `-nc/--no-context-files`,
  `--system-prompt`, `--append-system-prompt`
- Utility: `--export <input> [output]`, `-h/--help`, `-v/--version`

`@path` arguments attach text files as `<file name="...">...</file>` prompt text
and supported images (`png/jpg/jpeg/gif/webp/bmp`) as image content blocks.
Piped stdin is prepended to the first prompt. RPC mode rejects `@file` arguments.
