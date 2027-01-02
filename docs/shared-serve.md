# Shared Serve Daemon

`dipi` (TUI) and `dipi serve` are separate processes:

```text
  TUI terminal A ─┐
  TUI terminal B ─┼─ local IPC (JSONL) ───▶ dipi serve
  Remote client ──┴─ HTTP + WebSocket ────▶ (optional --http listener)
                                            sessions / events / tools / MCP
  local IPC = Unix domain socket (Linux/macOS) or named pipe (Windows)
```

- The TUI is a thin client shell of a shared `dipi serve` daemon. It never falls back
  to an embedded session. On local endpoints it connects to the existing Unix
  socket/Windows named pipe and, when `tui.json` `autoStartServe` is enabled (default),
  starts a detached `dipi serve` if none is listening. With `--host`/`tui.json` `host`
  it connects to the remote HTTP/WebSocket endpoint instead unless
  `autoStartServeWithHost` is `true`. If no daemon is available it exits with a clear
  error.
- Run the daemon manually (`dipi serve`), or on Linux as a `systemd --user` service:
  copy `packaging/dipi-serve.service` to `~/.config/systemd/user/`, then
  `systemctl --user daemon-reload && systemctl --user enable --now dipi-serve.service`.
  The unit runs `dipi serve --socket %t/dipi/serve.sock` and bounds glibc arena
  fragmentation (`MALLOC_ARENA_MAX=2`, trim/mmap thresholds) to keep resident memory low.
  On Windows/macOS you can run `dipi serve` manually or via Task Scheduler/launchd;
  the TUI auto-start covers normal local use.
- Default local endpoint path: `$DIPI_SOCKET` if set, else (Unix)
  `$XDG_RUNTIME_DIR/dipi/serve.sock`, else `<temp>/dipi-<uid>/serve.sock`; on Windows
  `<temp>/dipi/serve.sock` is mapped deterministically to the named pipe
  `\\.\pipe\dipi-serve-<hash>`. A literal Windows pipe path in `--socket`/
  `DIPI_SOCKET` (`\\.\pipe\name`) is used directly. Unix socket/agent runtime
  directories are user-private (`0700`/`0600`); Windows named pipes use the current
  user's default pipe security context and the token file lives in `<temp>/dipi/`.
- Multiple TUI clients share the same serve. Different clients normally create
  independent sessions; clients opening/attaching the same session share the live
  `AgentSession` and receive broadcast events. The serve process is the only writer of
  session JSONL files.
- TUI `Ctrl+Q` detaches from a shared remote session without aborting active work so
  other clients/reconnecting clients are unaffected; `Esc`/`Ctrl+C` explicitly aborts.
- Protocol is transport-neutral JSON frames: requests `{id,type,...}` -> responses
  `{type:"response",id,command,success,data|error,errorCode?}` and session view
  frames (`snapshot_begin`/`snapshot_items`/`snapshot_end`/`patch` with `sessionId`
  and revision). All transports (UDS, Windows named pipe, WebSocket) enforce the
  same 32 MiB logical frame limit while reading/writing; oversize input returns an
  explicit error then closes, and oversize output becomes a structured error rather
  than a silent disconnect. Remote requests default to a 300s timeout (intentionally
  long commands such as `session_bash`, `session_wait`, `session_ask`, `session_send`
  opt out); timed-out pending entries are dropped. Local IPC and HTTP listener
  connection slots are each capped at 128; interactive TUI initial positional prompts
  beyond the first are queued and sent after the previous prompt settles. Serve uses the explicit-target v2 `session_*` protocol
  described under Session control above; connections carry only launch options/cwd
  and an optional view subscription (`session_view_subscribe`), never an implicit
  current/attached command target. `session_messages` accepts `limit`/`offset`/`tail`
  and returns `total`/`offset`/`hasMore`; `session_create`/`session_open` responses
  contain `sessionId`/state/diagnostics (no full `messages` array);
  `session_compact` returns `{"started":true}` immediately and `session_abort`
  returns `{"accepted":true}` immediately; `shutdown` stops the daemon.
- Durable cross-session state lives under `<agent_dir>/session-control/`; the
  store lock is released on graceful shutdown and stale killed-daemon locks are
  reclaimed at next startup.
- `dipi serve` flags: `--socket <path>`, `--http <addr>` (alias `--listen`),
  `--token <token>`, `--agent-dir <dir>`, `-h/--help`.
- HTTP/WebSocket is disabled unless `--http` is given. The transport serves remote
  clients and the remote TUI (`dipi --host ... --token ...`); the browser Web UI page
  has been removed. The remote TUI connects to `/ws` over `ws://`/`wss://` (or maps
  `http://`/`https://`) with `Authorization: Bearer <token>`, and `wss://` verifies
  certificates through the platform verifier; it speaks the same JSONL protocol as
  local IPC. When enabled:
  - `GET /health` returns `{"ok":true,"service":"dipi-serve"}`;
  - `GET /ws?token=...` validates the RFC 6455 upgrade headers/version and upgrades to a
    WebSocket speaking the same JSON protocol (masked client text frames required,
    unmasked server frames, fragmentation, ping/pong, close; auth also accepts
    `Authorization: Bearer <token>`);
  - `GET /` and `/index.html` return `404 Not Found` — no HTML/Web UI is served;
  - browser session auth (for a static Web UI fronted by nginx): `POST /auth/login`
    with JSON `{"token":"..."}` (or form `token=...`) compares the token in constant
    time and sets `Set-Cookie: dipi_session=<ticket>; HttpOnly; Secure;
    SameSite=Strict; Path=/; Max-Age=43200`; `GET /auth/session` validates and
    renews the cookie (12h sliding expiry, re-issues `Set-Cookie`, `401` when
    missing/expired); `POST /auth/logout` revokes the ticket and clears the cookie.
    `/ws` accepts `Authorization: Bearer <token>`, `?token=<token>`, or the
    `dipi_session` cookie (checked in that order); tickets live in memory only, so
    a serve restart logs browsers out, and the table is capped at 1024 entries;
    remote WebSocket TCP/TLS connect plus HTTP upgrade handshake startup are bounded
    by a timeout (10s) so stalled peers fail instead of hanging the client;
  - `--token` / `DIPI_SERVE_TOKEN` / persisted `<socket>.token` (`0600`, parent dir
    `0700` created atomically before writing) supplies
    the auth token. Without an explicit token a random token is generated and written
    to `<socket>.token`; failures reading/creating that file abort startup. Startup
    prints the HTTP/WebSocket health URL and, when attached to a TTY, the token.
- **Security**: `--http` binds exactly the address you pass (default examples use
  loopback). The service can execute shell tools and modify files as your user, so do
  not expose it unauthenticated. Remote access should use an SSH tunnel or a
  TLS-terminating reverse proxy and a strong token; bind `0.0.0.0` only when
  intentionally exposing a secured TLS front. Keep UDS socket/dir user-private
  (`0700`/`0600`).
- **Cross-platform status**: native Linux, macOS, and Windows are supported for CLI,
  TUI, and `dipi serve`. Windows uses a named pipe for local IPC and Windows Console
  virtual-terminal raw mode for the TUI (recommended: Windows Terminal on Windows 10+);
  Linux/macOS share the POSIX termios/UDS implementation. The `bash` tool prefers Git
  Bash (`bash.exe`) when available on Windows, otherwise `pwsh`/Windows PowerShell,
  then `cmd.exe`; the built-in `powershell` tool is implemented on Windows; process
  trees are terminated with `taskkill /T /F`. Config `!command` helpers run via `cmd /C`
  on Windows.

## Runtime limits and resource handling

`dipi serve` keeps only currently viewed/streaming/pinned sessions in memory: idle
sessions with no view subscribers and no request/watch leases are evicted after
`DIPI_IDLE_SESSION_TTL_SECS` (default 120s, minimum 1s; sweep interval
`DIPI_PRUNE_INTERVAL_MS`, default 30000ms, minimum 50ms) and reloaded from JSONL on
demand. Stats/compaction checks estimate context tokens directly
from session entries without cloning/parsing the whole conversation, JSONL loading
streams lines with owned conversion, and glibc freed heap pages are trimmed after
settle/compaction/prune. HTTP header/login-body reads time out after 10s, concurrent
HTTP and local IPC connections are each capped at 128, request headers at 64 KiB, and
WebSocket payloads at 32 MiB. `/ws` validates `Upgrade: websocket`,
`Connection: Upgrade`, and `Sec-WebSocket-Version: 13` (400/426 on mismatch) and
enforces client-frame masking/protocol checks; token-file read/write failures fail
startup instead of printing a misleading token path. File RPCs cap
`list_files`/`search_files` at 2000 entries using bounded top-K scans (skipping `.git`,
`node_modules`, `target`, `.dipi`, `dist`, `build`, `.next`, and `__pycache__`, and
without following symlink directories or escaping the workspace) and `read_file` at
512 KiB while rejecting cwd escapes and binary files.
`read_attachment` resolves a server path against the session cwd, rejects canonical
targets outside that workspace (including symlink escapes), and reuses the shared
attachment rules (images up to 10 MiB returned as base64, text truncated at 512 KiB,
binary/directory/missing errors verbatim).

Deleting a session cancels only watches it owns; terminal watch history is never rewritten, and watches observing the deleted target mark that target `targetClosed` (`target_closed`) and continue through normal multi-target `onTargetError`/mode evaluation and notifications.

Empty or whitespace-only `idempotencyKey` values are ignored rather than sharing a global dedup entry; non-empty keys are trimmed.

Inbox delivery re-checks the unacked/pending state right before enqueueing, and delivered/held/retry status updates only apply to still-unacked pending records so a concurrent `session_inbox_ack` is never overwritten.

Shutdown (SIGTERM/SIGINT/Ctrl+C or RPC `shutdown`) stops HTTP accept, cancels active local/WebSocket connection loops, clears/aborts live sessions, removes the socket, and releases the store lock before returning.
