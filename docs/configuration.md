# Configuration

The agent directory defaults to `~/.dipi` (`DIPI_AGENT_DIR` or
`--agent-dir` overrides; an empty `DIPI_AGENT_DIR`/`DIPI_SESSION_DIR` value is
ignored as unset). Project configuration lives in `<cwd>/.dipi/` and is
loaded unless `--no-approve` is passed.

| File | Purpose |
|---|---|
| `settings.json` | Serve/agent configuration: default model/provider/thinking level, `defaultTools`, `sessionControl` policy, compaction/retry settings, `sessionDir`, `steeringMode`/`followUpMode`, shell path/prefix, skills/prompts paths, `httpIdleTimeoutMs` |
| `tui.json` | TUI client configuration: local serve auto-start switches, remote `host`, optional `token` (`$VAR`/`!command`/`@path` token-file supported) |
| `tui-state.json` | Auto-written TUI runtime state (layout, per-session unread/seen cursors); not user configuration |
| `models.json` | Providers (`baseUrl`, `api`, `apiKey`, `headers`, `compat`), chat model definitions, `modelOverrides` |
| `auth.json` | Provider API keys / OAuth access tokens (supports `$VAR`/`!command` references; browser login flows are out of scope) |
| `mcp.json` | `mcpServers` stdio/Streamable HTTP server definitions |
| `skills/` | Agent Skills directories containing `SKILL.md` (symlinks followed) |
| `prompts/` | Markdown prompt templates with optional frontmatter (empty/unclosed frontmatter is handled safely) |
| `AGENTS.md`, `AGENTS.override.md`, `CLAUDE.md` | Context instructions loaded for the agent dir, cwd, and ancestors |
| `SYSTEM.md`, `APPEND_SYSTEM.md` | Default system prompt replacement/append (project `.dipi/` takes precedence) |

`maxTurns` is optional and has no default cap — conversations end naturally unless a
limit is explicitly configured. `defaultTools` defaults to `read`, `bash`, `edit`,
`write`, `cd`, and `ask_user`; a plain entry replaces that list, `+name` adds one if
missing, and `-name` removes one (so `grep`/`find`/`ls`/`powershell` must be enabled
explicitly). `thinkingBudgets` overrides the built-in budgets
(`minimal` 1024, `low` 2048, `medium` 8192, `high` 16384); hidden/unsupported
thinking levels clamp upward then downward.

## TUI configuration (`tui.json`)

TUI-specific launch/client settings live in `<agent_dir>/tui.json`; server and agent
configuration stays in `settings.json`. A default file is created automatically on
first interactive TUI launch when missing:

```json
{
  "autoStartServe": true,
  "autoStartServeWithHost": false,
  "host": null,
  "token": null
}
```

- `autoStartServe` (default `true`): when no local `dipi serve` is listening and no
  remote `host` is selected, the TUI spawns a detached local `dipi serve` for the
  local endpoint (Unix socket or Windows named pipe), waits for readiness, then
  connects. The daemon owns sessions and keeps running after the TUI exits. On
  Linux/macOS it is detached from the terminal session (`setsid`); on Windows it is
  started with `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW` and
  null stdio.
- `autoStartServeWithHost` (default `false`): when a remote `host` is selected
  (`--host` or `tui.json`), **no local serve is started by default** (matching mature
  agent/CLI behavior where a configured remote endpoint is authoritative). Set this
  to `true` if you also want a local daemon started when none is listening.
- `host` (optional): remote `dipi serve --http` endpoint. Accepts `host:port`
  (defaults to `ws://` and port `8765`), `ws://`, `wss://`, `http://`, or `https://`
  (http/https map to ws/wss with ports 80/443; path defaults to `/ws`). CLI `--host`
  overrides this value.
- `token` (optional): remote auth token; supports `$VAR`, `!command`, and `@path`
  (read a token file such as the local `<socket>.token`). Precedence is CLI
  `--token` > `DIPI_SERVE_TOKEN` > `tui.json` `token`.
- Malformed `tui.json` emits a warning and falls back to defaults. Runtime layout and
  unread state remain in the separate auto-written `tui-state.json` (the resolved
  `--agent-dir` is used for both files).

## Queue delivery modes

Queue delivery modes are global settings in `<agent_dir>/settings.json`:
```json
{
  "steeringMode": "one-at-a-time",
  "followUpMode": "one-at-a-time"
}
```
Both accept `"one-at-a-time"` (default: drain one queued prompt per loop iteration)
or `"all"` (drain all currently queued prompts in order together). They are applied
when an `AgentSession` starts for every session created by CLI/RPC/TUI/serve; the
runtime RPC commands `set_steering_mode` / `set_follow_up_mode` can still override
the current live session without editing settings; `set_auto_compaction` and
`set_auto_retry` likewise toggle the live session atomics after startup.

## Automatic retries

Automatic retries (`retry.enabled`, default true; `maxRetries` default `3`;
`baseDelayMs` default `2000`; `maxAgentDelayMs` default `60000`) cover transient
provider/network failures for both normal assistant requests and compaction
summarization (using the same structured retryability flag and `Retry-After` handling): transport/send errors (`error sending request for url (...)`),
DNS/connect/TLS/handshake failures, timeouts, stream read/EOF/JSON errors, HTTP
408/409/425/429/5xx, and provider `overloaded`/rate-limit/5xx responses. Retries use
exponential backoff, honor `Retry-After` up to the max delay (with saturating overflow-safe
conversion), are abortable via cancel/`abort_retry` (the abort token is published before
retry events so an immediate reaction cancels the backoff; aborting a retry persists/completes
the already-reported error without duplicates and emits exactly one `AutoRetryEnd`), and emit
retry notifications/events. Streaming SSE error
events are returned as provider errors rather than treated as successful partial
replies. Permanent errors such as
missing API keys, invalid configuration, unsupported API types, and HTTP 4xx (except
408/409/425/429) fail immediately without pointless retries; the loop trusts the
structured `ProviderError.retryable` classification and never re-derives it from
error text. MCP HTTP transport calls
also retry send/status/body/SSE-read failures (3 attempts with 100ms delay). Retry
backoff is `baseDelayMs * 2^(attempt-1)` capped at `maxAgentDelayMs` (never below the
base delay), and `Retry-After` is honored up to the same cap.

## Auto-compaction

Auto-compaction (`compaction.enabled`, default true) triggers before the next model
request when the projected context is strictly greater than
`contextWindow - reserveTokens` (default `reserveTokens`: 16384) or is at least
`ceil(contextWindow * thresholdPercent / 100)` (`thresholdPercent` default `90`; a
non-positive value disables only the percentage trigger). Per-model
`compaction.modelOverrides["provider/model"]` values override global values for
`reserveTokens`, `keepRecentTokens`, and `thresholdPercent`. It keeps recent context
per `keepRecentTokens` (default 20000; if the total is smaller, the newest valid cut
point is kept and preceding turns are summarized), carries prior read/modified file
lists plus paths seen in summarized `read`/`write`/`edit` calls into the checkpoint
(the active system prompt is also carried on the compaction checkpoint so the next
request in the same run keeps its system instructions)
(`<read-files>`/`<modified-files>`, excluding modified paths from read), and supports
`/compact <instructions>` via `Additional focus: ...`. Manual `/compact` ignores the
threshold and retains its always-compact `force_if_empty` behavior. Summary requests
use no tools, a 300s timeout, max tokens clamped to 1024–16384, and the model's
thinking level only when it has `reasoning`; a truncated/tool-calling/aborted summary
fails, and a second concurrent compaction in the same session returns
`Compaction already in progress`. Compaction is per-session: different live sessions
can compact concurrently, and the TUI ignores delayed compaction-status responses
whose `sessionId` no longer matches the active session.
Compaction runs without holding the session lock during the summarization request and
the server handles `compact` concurrently, so TUI stats, rendering, and input remain
responsive; the input-footer context usage updates from a post-compaction estimate
that ignores assistant usage at or before the latest compaction summary timestamp.
In the TUI, compaction progress is shown in the chat transcript instead of
notifications: while running, the bottom line shows an animated Braille spinner and
`Compacting ...`; the editor still accepts typing but `Enter`/`Ctrl+E` prompt
submission is blocked and keeps the draft. On completion, the running line is
replaced by `✓   Compaction complete: <before> → ~<after> tokens` followed by the full
Markdown compaction summary (the summary is automatically injected into subsequent
model context from the persisted `compaction` entry; no manual re-injection is
needed). Live failures/cancellations append one chronological `✗   Compaction failed:
...` / `⊘   Compaction cancelled` transcript entry, which scrolls up above later
output and is not re-pinned at the bottom on session reload. The live transcript/view
model is replaced with the projected post-compaction context (summary plus retained
recent context); full history stays in the session JSONL and is lazily reloaded for
tree/fork/entry queries so active memory follows the compacted working set.

## Provider credentials and config references

Provider/model `baseUrl` and `headers` (including `modelOverrides`) support the
same `$VAR`/`!command` reference resolution as credentials, with resolution
failures reported as diagnostics. API keys resolve in order: `--api-key` > `auth.json` > `models.json` `apiKey` >
provider environment variables (e.g. `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`,
`GEMINI_API_KEY`, `OPENROUTER_API_KEY`, etc.). Auth-header configurations also satisfy
auth checks when `Authorization`, `x-api-key`, `x-goog-api-key`, or `api-key` is set in
provider headers or model-level headers. Config values support `$VAR`,
`${VAR}`, `$$`/`$!` escaping, leading `~`, and `!command` shell resolution.
Model/auth config resolution always uses the **server-owned** context: the
resolved agent/config directory (default `~/.dipi`, `--agent-dir`, or
`DIPI_AGENT_DIR`) and the server process environment/home. `$HOME`/`~`
expand against the server home and `!command` starts in the agent directory, so a
session workspace cwd (including a remote client path) never affects credential
resolution. `!command` failures keep a sanitized diagnostic (exit status and
redacted stderr) instead of silently turning into `No API key found`.
The `!command` form lets `models.json` reference a secret stored outside plaintext config, e.g. a
`systemd-creds --user` encrypted credential:

```json
"apiKey": "!/usr/bin/systemd-creds decrypt --user \"$HOME/.dipi/opencode-go.cred\" -"
```

Create or rotate such a credential without writing plaintext to disk:

```sh
read -rsp 'API key: ' KEY; echo
printf '%s' "$KEY" | systemd-creds encrypt --user - ~/.dipi/opencode-go.cred
unset KEY
chmod 600 ~/.dipi/opencode-go.cred
```

Path helpers create missing owner-private directories with mode 0700 but never change permissions of existing directories (for example a configured custom session directory or `/tmp`). Leading `~` expands under the home directory even with repeated separators (`~//x` -> `<home>/x`).
