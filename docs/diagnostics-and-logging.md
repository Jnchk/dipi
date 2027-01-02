# Diagnostics, Logging, and Redaction

## Diagnostics and operations

- `dipi doctor [--agent-dir <dir>] [--socket <path>]` prints `[ok]/[warn]/[fail]/[info]`
  checks for the agent directory (existence/writability), `settings.json`/`models.json`
  parsing, default model resolution and provider credentials (`resolve_for_stream`),
  MCP config validation/resolution/count (including unresolved env/command/url/header
  diagnostics), local serve listening state, persisted token file,
  terminal capabilities, and debug-log status; it exits 1 only when a check fails
  (missing serve or agent dir is a warning/info).
- `dipi serve status [--socket <path>]` connects to the local daemon and reports
  `dipi serve: running at ...`, live session count, and each live session's
  id/streaming tag/message count/path; exits 1 if the daemon is not running.
  `dipi serve stop [--socket <path>]` sends the daemon `shutdown`, prints
  `Stopped dipi serve at ...`, and exits 1 when nothing is listening. Shutdown stops
  accepting connections, clears/aborts live sessions with a bounded settle wait, then
  releases ControlStore and removes the socket cleanly.
- **Structured debug logging** is off by default. Enable with `--verbose` / server
  `--verbose` (writes `<agent_dir>/logs/debug.jsonl`) or `DIPI_DEBUG_LOG`:
  `1`/`true`/`on` (default file), `stderr`, `0`/`false`/`off` (disabled), or an explicit
  file path (`~` expands using HOME/USERPROFILE/HOMEDRIVE+HOMEPATH). Each JSONL line has
  `ts`, `level`, `component`, `event`, and fields, is passed through secret redaction
  before writing, is owner-private (`0600`; newly created parent dirs `0700`), and the
  location is reported by `dipi doctor`.

## Logging and secret redaction

Logs, diagnostics, and error messages are redacted via `dipi_ai::redact`:
`Authorization`/`X-API-Key`/`X-Goog-Api-Key` headers, `Bearer` tokens,
`token=`/`api_key=`/`client_secret=` query values, sensitive JSON fields (`apiKey`,
`api_key`, `token`, `access_token`, `password`, `secret`, `client_secret`, `data`,
including whole nested object/array values replaced as `"<redacted>"`), `data:...;base64,`
payloads, and varied long (≥32-char) opaque token/base64 runs become `<redacted>` while
normal text remains readable and JSON string escapes are preserved so JSONL logs stay valid. Provider and compaction error text is redacted
before persistence/emission; provider HTTP requests do not follow redirects and
non-SSE/error response bodies are size-capped. MCP log lines, setup diagnostics, remote error frames, CLI/`dipi serve`
stderr diagnostics, and TUI transcript info/notification/status text are sanitized;
`dipi serve` no longer prints raw HTTP tokens to stdout (use `--token` or the
`<socket>.token` file).

Redaction matches field-name case/separator variants (`clientSecret`, `refreshToken`, `secretKey`, etc.), scans line boundaries inside JSON string values, skips spaces/tabs around `:`/`=`, treats `token:`/`access_token:`/`client_secret:` as header-like values redacted to line end, and honors backslash-escaped quotes inside quoted values.
