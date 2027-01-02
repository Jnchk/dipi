# dipi — AI coding assistant

`dipi` is a standalone, Node.js-free Rust coding agent harness with a terminal
TUI, shared `dipi serve` daemon, local/remote clients, tools, skills, and MCP.

Supported desktop platforms: **Linux, macOS, and Windows**. The interactive TUI,
`dipi serve`, local IPC, and remote `--host` WebSocket client are available on all
three platforms with the same layout, rendering, keybindings, folds, notifications,
and protocol behavior.

## Build

Requirements: stable Rust (edition 2024; tested with Rust 1.100) and Cargo.
TLS uses `rustls + ring` (no OpenSSL dependency).

```sh
cargo build --release
cargo test --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets
```

The release binary is `target/release/dipi`.

For a fully static Linux release binary (`static-pie`, no system OpenSSL/libc
dependency), install the musl target and compiler and build:

```sh
rustup target add x86_64-unknown-linux-musl
sudo apt-get install -y musl-tools
cargo build --release --target x86_64-unknown-linux-musl
# static binary: target/x86_64-unknown-linux-musl/release/dipi
```

On Windows, build natively with `cargo build --release` (binary
`target/release/dipi.exe`); the Windows GNU target can also be cross-compiled on
Linux with `cargo build --release --target x86_64-pc-windows-gnu` (mingw-w64
linker required). macOS uses the normal native `cargo build --release`.

In this restricted environment the lockfile resolves against crates already cached
locally; `--offline` is optional once `Cargo.lock` is present.

## Run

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

Common options (see `dipi --help`):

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

## Configuration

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

### TUI configuration (`tui.json`)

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

Command/MCP and file tools (`write`/`edit`/`read`) tool calls/results are folded
per-call by default in the TUI regardless of command/output length (summary shows
status, duration, and output line count; expanding reveals wrapped call/arguments and
output). File tool fold rows are `Write file <path> [writing]`, `Edit file <path>
[editing]`, and `Read file <path> [reading]` while streaming or running, and
`[done (duration)]` / `[error]` / `[cancelled]` after completion (`duration` is
formatted as `<1ms` when the measured duration truncates to 0ms); expanded rows keep
the same file/path header and reuse the existing generic streaming call/result
rendering (including the 200-line result cap). This is independent of phase-level
folding: even short one-line commands such as `echo hi` stay folded until explicitly
expanded.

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

### Supported provider APIs

Dispatch is by `Model.api`:

- `openai-completions` (any OpenAI-compatible endpoint, SSE streaming, tool-call
  delta assembly, reasoning fields, usage/cache, image parts)
- `anthropic-messages` (SSE text/thinking/tool_use, cache usage, base64 images)
- `google-generative-ai` (SSE text/thinking/functionCall, usage; `thoughtSignature`
  values on text, thought, and function-call parts are preserved and sent back on the
  next request)
- `openai-responses` / `azure-openai-responses` (basic SSE text/function calls)

Built-in catalog entries map common provider IDs (Anthropic, OpenAI, Google,
DeepSeek, OpenRouter, Groq, xAI, Mistral, Z.AI, Cerebras, OpenCode, etc.);
custom endpoints and model metadata are defined in `models.json`.

Provider requests use `retry.provider.timeoutMs` when set, otherwise
`httpIdleTimeoutMs` (default 300000ms; the string `"disabled"` disables timeouts;
the timeout covers initial sends, SSE idle waits, and non-SSE/error response body
reads; abort cancels body reads too). Provider requests reuse one process-wide HTTP
client/connection pool, and Google SSE events are emitted incrementally as chunks
arrive. Google honors `settings.thinkingBudgets` through the request budget map with
the same documented defaults (`minimal=1024`, `low=2048`, `medium=8192`, `high=16384`);
OpenAI-compatible and Responses cached prompt tokens (`cached_tokens`) are charged at
the cache-read rate rather than double-counted at the input rate. SSE parsing is
bounded while reading: a single line is capped at 1 MiB and an accumulated event at
4 MiB / 65536 data lines, returning a non-retryable provider error instead of
buffering an unbounded stream. Generated headers include the
dipi identity `User-Agent`; OpenRouter targets also receive `HTTP-Referer`,
`X-OpenRouter-Title`, and `X-OpenRouter-Categories`; NVIDIA targets receive
`X-BILLING-INVOKE-ORIGIN`; OpenCode targets (provider or `opencode.ai` host) receive
`x-opencode-client: dipi` and `x-opencode-session: <sessionId>`. Session-affinity
headers depend on the API and model `compat` settings (`sendSessionAffinityHeaders`,
`sessionAffinityFormat`), and configured/caller headers override generated values
case-insensitively. Anthropic defaults `anthropic-version: 2023-06-01`, and SSE
endpoints default `accept: text/event-stream`. A model without `reasoning` supports
only thinking `off`; a null `thinkingLevelMap` entry hides that level; `xhigh`/`max`
require explicit non-null map entries; unsupported levels clamp to the nearest higher
supported level, then lower, then `off`.

### MCP

```json
{
  "mcpServers": {
    "filesystem": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "."] },
    "docs": {
      "url": "https://example.com/mcp",
      "headers": { "Authorization": "Bearer ${DOCS_TOKEN}" },
      "timeout": 60,
      "exposure": "direct"
    }
  }
}
```

Supported: stdio and Streamable HTTP transports, `initialize` /
`notifications/initialized`, `tools/list` pagination, `tools/call`, and prompts
(`prompts/list` pagination + cache, `prompts/get`), per-request timeout,
header/env/command expansion, process cleanup (clients and process groups close on
reload/shutdown), abort-aware in-flight tool/prompt cancellation, and isolation of
failed servers.
MCP resources are not exposed. Tools are named `mcp__<server>__<tool>` (sanitized to
ASCII alphanumerics/underscore, max 64 chars; longer or colliding names get an
8-hex SHA-256 suffix). Large text results (>20 KB) keep half head/half tail, append
a truncation marker, and save the full output to a temp file. Default server timeout
is 60s; stdio lines are capped at 16 MiB; stdio stderr is discarded (no MCP log
files). HTTP response bodies are read with an 8 MiB hard cap (oversized responses
return an MCP `response too large` transport error), and SSE responses stop once the
matching JSON-RPC id arrives while ignoring unrelated notifications instead of
accumulating them. HTTP requests receiving `404` (lost session) clear the session id and
reinitialize at most once before retrying the request once (concurrent 404 reinitializations
are serialized and shared); single-object responses must carry the matching JSON-RPC id.
Server `instructions`, prompt catalog labels/argument names, and prompt message roles are
injected bounded/redacted/sanitized into the MCP system prompt; `resource_link` descriptions
are preserved. Truncated
finalized tool/MCP full outputs in the temp directory are pruned to the newest 64 files
(active bash live files use a distinct prefix and are never pruned);
MCP stdio line caps and serve WebSocket fragment caps are enforced while reading,
and remote WebSocket transport uses bounded duplex buffers for backpressure.

MCP prompts:
- `/mcp` lists servers and available prompts with argument names/required markers.
- `/mcp:<server>:<prompt> key=value ...` or `/mcp:<server>:<prompt> {"key":"value"}` fetches and renders a prompt; missing/wrong required arguments error, text is placed in the editor for confirmation, and image blocks become pending attachments.
- Connected prompts are listed in the MCP system prompt and callable by the model through the default built-in `mcp_get_prompt` tool (arguments validated, output redacted/control-sanitized, 20 KB truncation with temp file).
- `session_inspect.mcpPrompts` exposes the cached catalog; `/reload` reconnects/refreshes MCP servers.
- `--no-approve` disables project `.dipi/` settings, MCP config, skills, prompt templates, `SYSTEM.md`, `APPEND_SYSTEM.md`, and project context files (user-level resources still load).

### Tools and attachments

Default tools are `read`, `bash`, `edit`, `write`, `cd`, `ask_user`, and `mcp_get_prompt`. Built-in
output limits: `read` head and `bash` tail 2000 lines or 50KB; `grep` 100 matches or
50KB (long lines cut at 500 chars; model-supplied `context` is clamped to 100 lines and
`limit` to 10,000 matches); `find` 1000 results or 50KB (model limit clamped to
10,000); `ls` 500 entries or 50KB (model limit clamped to 10,000) (includes dotfiles, directories end in `/`). Mutating tools (`write`, `edit`, `cd`,
commands, and side-effecting tools) execute in request order even within one tool-call
batch, while read-only tools remain parallel. A successful `cd` updates the working directory for later tools in the same batch. `write`/`edit` replace files atomically
via a same-directory temp file + fsync + rename (preserving target permissions where
possible). Truncated `bash` output writes the
full stdout/stderr to a private temp file and reports its path (even for output larger
than the bounded in-memory preview window); live output files are hard-capped at 64 MiB
with an explicit truncation marker and `fullOutputLimitReached` detail. `read` reads text
incrementally by line (bounded memory), counts real lines without a phantom trailing
newline line (an empty file returns empty content; offsets past EOF still error), and
reports offset-continuation hints, supports
`~`, `offset`, `limit`, and image detection (png/jpeg/gif/webp/bmp, attached only if
the model supports images; images over 10 MB are rejected before loading). `grep`
scans files line-by-line with a 1 MB per-line buffer. `write` creates parent
directories; `edit` supports multiple disjoint replacements, rejects empty,
non-UTF-8, overlapping (including overlapping duplicate matches), ambiguous, or no-op edits, preserves BOM/CRLF/CR line endings, and fuzzy
matching applies only to the matched span without rewriting unrelated file content. `bash`
uses `shellPath` if it exists else `/bin/bash` then `sh`, prepends
`shellCommandPrefix` on its own line, provides `DIPI_SESSION_ID`/`DIPI_SESSION_FILE`/
`DIPI_PROVIDER`/`DIPI_MODEL`/`DIPI_REASONING_LEVEL`, accepts a finite positive timeout up
to 2147483.647 seconds (no default), kills the process group on timeout/abort, and
returns an error result for nonzero exits/timeouts/aborts. `session_bash` with
`excludeFromContext: true` is omitted from model context, token estimates, and
compaction selection. Bash results carry structured
`exit_code`, `cancelled`, `timed_out`, and `rendered_output` fields; RPC/session bash
status consumes those fields instead of parsing output text. stdout/stderr are captured to a private
temp capture (stdout/stderr pipes drained through a bounded writer with a bounded rolling
tail for live previews and true line/byte counts; live output file writes run
asynchronously off the pipe-reader task), while background children holding the
output handles cannot hang the tool after the top-level shell exits; truncated full output
is the finalized file (capped at 64 MiB with marker) and non-truncated temp files are
removed/best-effort cleaned on Windows. `grep` supports regex/literal/ignoreCase/
glob/context/limit and respects the gitignore approximation; `find` respects
gitignore and does not follow symlinks.

`/attach <path>` (alias `/file`) takes a single path per call: wrap paths with
spaces in quotes (`"..."`/`'...'`); for unquoted input only the first
whitespace-delimited token is used (trailing message text is ignored). Attach multiple
files by repeating `/attach`; `-- <message>` and multi-path syntax are not supported.
It accepts images (png/jpg/jpeg/gif/webp/bmp, max 10 MiB, base64-encoded) or text
files (read up to 512 KiB, truncated; files with NUL bytes rejected as binary).
Failures are short actionable messages with the real path (e.g.
`Attach failed: file not found: <path>`, `is a directory`, `permission denied`,
`image too large (max 10 MB)`, `binary file not supported`) rather than raw OS error
strings. With no path it lists pending attachments; `/detach [n]`
clears all or removes the 1-based image-then-text item. Attachments travel with the
next prompt (text files as `<file name="...">` blocks before the message, images in
`prompt.images`), are isolated per session, and clear after send, new/switch session,
and `/clear`. Text-file names in the `<file name="...">` attributes are XML-escaped. If
the prompt RPC fails, drained pending images/text files are restored to the draft
(newer attachments kept after them) and the raw editor text is restored when the editor
is empty. CLI `@path` arguments inject the same `<file name="...">` text
blocks and supported image content blocks using the shared attachment limits (10 MB
image / 512 KiB text / binary rejection).

The server validates prompt payload sizes as well: `prompt`/`steer`/`follow_up`
requests whose image base64 exceeds the 10 MiB raw limit, or whose estimated frame
exceeds `32 MiB - 64 KiB`, are rejected with an error response before the prompt is
queued (shared rules in `presentation::attachments`: `validate_prompt_payload`), so
clients cannot bypass the client-side checks.

The built-in `ask_user` tool accepts a required non-empty `question` and optional
`options` (at most the first 8 non-empty strings or `{label}`/`{text}` objects).
Only one question may be pending; answers are trimmed non-empty text or an explicit
cancel, and errors cover empty answers, id mismatches, and no pending question. The
TUI popup (Up/Down, Enter, typing/pasting custom text, mouse, Esc; Esc in custom-input
mode first exits that mode) always ends with `✎ Other (type your own answer)`. The
tool result is `User answered: <answer>` or `Question cancelled by user`, and pending
questions persist in `LiveState` across reload/attach via the
`QuestionAsked`/`QuestionAnswered` events and `answer_question` RPC command.

### Skills

Skills follow the Agent Skills `SKILL.md` frontmatter format (`name`,
`description`, optional `disable-model-invocation`). Discovery covers
`<agent-dir>/skills`, `<cwd>/.dipi/skills`, `~/.agents/skills`, ancestor
`.agents/skills`, and explicit `--skill` paths. Available skills are injected as
XML `<available_skills>` into the system prompt; `/name [args]` loads the skill's
full instructions as a user message (the skill's own name is the command; the old
`/skill:<name>` form is no longer accepted). Slash completion shows skill entries as
`name [skill]`; if a skill collides with a built-in command the built-in wins, while a
skill takes precedence over a prompt template with the same name. Prompt templates also expand `/name args` with
`$1`, `$@`, `$ARGUMENTS`, `${N:-default}`, `${@:N:L}` placeholders.

### Sessions

Sessions are append-only JSONL tree files at
`<agent-dir>/sessions/--<encoded-cwd>--/<timestamp>_<session-id>.jsonl`
(or directly under `--session-dir`). Session directories are `0700` and session files
`0600` on Unix; full session JSONL rewrites use an atomic same-directory temp file +
fsync + rename; session metadata parsing streams JSONL lines, and ID lookup reads only
headers until candidates match; metadata lines are bounded at 32 MiB and directory
symlinks are never followed during catalog scans. `session_delete`/rename only accept
valid `.jsonl` session files under session storage in both live and saved branches
(never arbitrary paths), and destructive ids must match exactly or by an unambiguous
prefix; empty session queries resolve to no session. Session header IDs are validated
safe identifiers on open and before default HTML export filenames, exact IDs win over
prefix matches (including explicit `--session-id`), non-session files named like a
query fall through to ID scanning, pruned-session rewrites fail closed if full disk
history cannot be reloaded, and migration rewrites retry after failures. `new_session` and fork/branch
persistence failures roll back without mutating the active in-memory session. New/empty
sessions persist their header
immediately, and discovery, `/sessions`, `/resume`, `/delete <id>`, `-c/--continue`,
and the interactive TUI's default startup resume scan all directories under
`<agent-dir>/sessions` (not just the current working directory), so the same session
list and most recent session are available from any launch cwd. Interactive TUI
startup with no explicit session selection stays unattached and creates no session:
the transcript area shows a centered title with session shortcuts (`Ctrl+N` new
session in the launch cwd, `Ctrl+R` resume latest, or click a session in the sidebar),
and the editor is disabled until a session is selected. New sessions default to the
launch cwd; existing sessions keep their persisted cwd. Explicit session flags
(`--session`, `--session-id`, `--fork`, `-c/--continue`, `-r/--resume`, `--no-session`,
`--name`) or an initial prompt still attach/create immediately, both locally and over a
remote TUI endpoint. Compatible with dipi session v3 entries:
`session` header, `message`, `model_change`, `thinking_level_change`,
`compaction`, `branch_summary`, `custom`, `custom_message`, `context_edit`,
`label`, `session_info`, `usage`. v1/v2 sessions are migrated on load. Supported
operations: create, append, reopen, continue/resume, fork, clone, tree/entries,
context edits, compaction checkpoints, HTML export.

## Interfaces

### JSON mode

First line: session header `{type:"session",version:3,id,timestamp,cwd}`. Then
session events (`agent_start`, `turn_start`, `message_start`, `message_update`,
`message_end`, `tool_execution_start/update/end`, `turn_end`, `agent_end`,
`agent_settled`, compaction/retry/queue events). Streaming `message_update`
records omit cumulative partial messages and carry
`assistantMessageEvent` deltas (`text_delta`, `thinking_delta`,
`toolcall_delta`, ...). One JSON object per LF-terminated line.

### RPC mode (embedded single-session)

JSONL commands on stdin, responses and events on stdout. This embedded `-p`/`--mode
json`/`--mode rpc` path keeps its local single-session command set and is separate
from the `dipi serve` targeted v2 protocol below. `--mode json` exits nonzero when
the last prompt fails or is aborted (matching print mode). Commands include
`prompt`, `steer`, `follow_up`, `abort`, `clear_queue`, `cancel_queue_item`,
`answer_question`, `new_session`, `switch_session`, `fork`, `clone`, `delete_session`,
`rename_session`, `resolve_session`, `list_sessions`, `list_live_sessions`,
`get_state`, `get_messages` (optional `limit`/`offset` pagination with `total`,
`offset`, `hasMore`), `get_session_stats`, `get_entries`, `get_tree`,
`get_fork_messages`, `get_last_assistant_text`, `set_session_name`, `set_cwd`,
`set_model`, `cycle_model`, `get_available_models`, `set_thinking_level`,
`cycle_thinking_level`, `get_available_thinking_levels`, `set_steering_mode`,
`set_follow_up_mode`, `set_auto_compaction`, `set_auto_retry`, `abort_retry`,
`compact`, `bash`, `abort_bash`, `export_html`, `get_commands`, `get_skills`,
`get_mcp`, `reload_resources`, `list_files`, `read_file`, `read_attachment`, `search_files`
(the TUI labels follow-up queue behavior as `queue`; wire names remain
`followUp` / `follow_up`). Malformed JSON returns a `parse` error response; client
stdin EOF triggers orderly shutdown.

`get_commands` includes the built-in slash commands (`source: "builtin"`, with
`aliases` and `completable` fields) alongside prompt templates, skills (with their
bare name, `source: "skill"`), and MCP prompts, and returns a `helpText` field with
the exact `/help` text. The built-in
command catalog and `/help` text have a single definition in `dipi-core::commands`;
TUI dispatch-only commands (`/copy`, `/find`, `/find-next`, `/find-prev`) and aliases
(`/rename`, `/file`, `/exit`) are listed there as hidden/non-completable entries.

### Session control (serve v2)

`dipi serve` speaks a target-addressed v2 protocol: every session command carries an
explicit target (`sessionId`, `targets`, or `requests`); there is no implicit attached
"current session". TUI, remote TUI, and serve ship in the same version and use this
protocol together; legacy attach routes (`create_session`, `attach_session`,
`new_session`, `switch_session`, untargeted `get_state`/`prompt`/`abort`/`compact`/etc.)
are intentionally removed rather than kept as a compatibility layer. Embedded
`-p`/`--mode json`/`--mode rpc` keeps its separate local single-session path.

- Connection handshake/control: `init_client {options,cwd}` stores launch defaults
  without creating a session; `ping` and `shutdown` are server control commands.
- Discovery/open/view: `session_list` (`liveOnly`, `filter`, `limit`, `offset`),
  `session_resolve`, `session_create`, `session_open` (session id/path/query; also
  loads persisted sessions into live memory), `session_view_subscribe`,
  `session_view_unsubscribe`, `session_view_request_snapshot`, `session_delete`
  (rejects deleting the viewed session including id-prefix forms, requires exact or
  unique session ids and validates session files under storage roots; callers switch
  view first; deletes clean up ControlStore requests/watches/inbox even for non-live
  saved sessions), `session_rename` (same destructive id/file guards),
  `session_set_workspace_name`, `session_set_cwd`.
  `session_create` merges partial `options` over the connection launch options; explicit
  request selection fields (`session`, `continue_session`, `resume`, `fork`, `session_id`,
  `no_session`, `name`) keep the embedded CLI startup semantics (open/continue/fork/ephemeral/
  name), while fresh calls drop launch selection defaults. `session_list`
  live entries include `lastAssistantTextPreview`.
- Per-target session operations: `session_inspect`, `session_messages`,
  `session_stats`, `session_entries`, `session_tree`, `session_fork_messages`,
  `session_last_assistant_text`, `session_export_html`, `session_send`
  (`mode:auto|prompt|steer|follow_up`; idle auto starts, streaming auto steers,
  compacting auto waits; steer/follow_up reject idle with `not_streaming`),
  `session_abort` (`scope:all|turn|compaction|bash|retry`; turn and compaction scopes
  use separate cancel tokens so cancelling compaction leaves a turn running, cancelling a
  turn stops it even during automatic compaction, and `all` cancels both),
  `session_queue` (`action:clear` returns bounded cleared item objects
  `{id,kind,text,truncated,origin?}`; `action:cancel` takes `kind` and `queueId` —
  `id` is reserved for the RPC envelope — and the tools accept `queueId` or `id`),
  `session_compact`,
  `session_answer_question`, `session_models`/`session_set_model`/
  `session_cycle_model`/`session_thinking_levels`/`session_set_thinking`/
  `session_cycle_thinking`/`session_set_auto_compaction`/`session_set_auto_retry`/
  `session_set_steering_mode`/`session_set_follow_up_mode`, `session_commands`,
  `session_skills`, `session_mcp`, `session_mcp_prompt`, `session_reload_resources`,
  `session_bash`, `session_list_files`, `session_search_files`, `session_read_file`,
  `session_read_attachment`.
- Cross-session communication: durable asynchronous `session_request` / `session_reply`
  / `session_request_status` / `session_request_cancel` (single or multi-target
  `all`/`any`/`quorum`, per-target FIFO with one active request, automatic capture of the
  target's final assistant text from the request's own run unless the target calls
  `session_reply`, group results and replies routed to the requester's persistent inbox
  and wake rules; cancelled group members count as non-success and group cancellation is
  aggregated immediately), asynchronous
  `session_watch` / `session_watch_cancel` / `session_watch_list` (single/multi-target
  conditions `idle`/`settled`/`compaction_done`/`revision_changed`/`question_pending`,
  existing-target baseline, periodic health polling default 2s, `fail_fast` single /
  `continue` multi default, user abort = `targetAborted`; `revision_changed` is satisfied
  when revision exceeds its baseline OR messageCount exceeds its `sinceMessageCount`/
  captured baseline), synchronous multi-target `session_wait` (same condition/aggregation/
  error semantics; duplicate targets are deduplicated before quorum counting; cancellation
  does not abort targets), synchronous short `session_ask`
  (target must be live+idle atomically, strict timeout, timeout/cancel cancels only its
  internal request and never aborts the target; internal ask requests are ephemeral and
  crash recovery cancels them instead of re-dispatching), and
  `session_inbox_list`/`session_inbox_read`/`session_inbox_ack`. Agent inbox list is
  pinned to its own session; authenticated User inbox list shows all owners when
  `ownerSessionId` is omitted or filters to that owner when provided. Acking a pending
  (not yet delivered) inbox message archives it so auto delivery is suppressed.
  `session_request` ACL checks use the Agent requester identity independently from the
  reply-delivery owner.
- Durable ControlStore: `<agent_dir>/session-control/` (owner-private dir/file,
  single-writer lock published atomically with its PID via temp file + hard link and
  stale-owner recovery including dead-process checks on Windows; stale locks are
  reclaimed by quarantining via rename and the acquired lock guard removes the lock on
  every early open error, atomic temp+fsync+rename compact JSON writes that skip no-op
  mutations,
  versioned state, corrupt-file quarantine,
  and a backup snapshot fallback that restores the last valid state before starting
  clean). Requests, groups, watches, inbox, outbox/delivery status, and idempotency keys
  persist before accepted/ack or wake; terminal requests/groups/watches and the dedup
  ledger are bounded by retention/GC. Stored result payloads are bounded to
  `maxStoredResultBytes` (overflow kept as a bounded string with `truncated` and
  `fullRef:"inbox:<id>"`). Restart recovery deterministically fails a dispatched-but-
  unfinished active request with `server_restarted` reply, requeues queued requests,
  cancels ephemeral `session_ask` requests, reevaluates watches (loading persisted
  targets when needed), and replays delivered/undelivered inbox records with stable-id
  dedup so owner wakes are effectively exactly-once. Offline owner sessions keep inbox
  entries without starting background model turns; delivery resumes after
  `session_open`/view subscription and retries `pending_delivery` messages when queue
  capacity frees. `shutdown`/SIGTERM cancels queued/active session work, waits briefly for sessions to
settle, releases the store lock, and exits normally.
- Built-in agent tools: `session_list`, `session_inspect`, `session_read`,
  `session_send`, `session_abort`, `session_queue`, `session_compact`,
  `session_request`, `session_reply`, `session_request_status`,
  `session_request_cancel`, `session_inbox`, `session_watch`,
  `session_watch_cancel`, `session_watch_list`, `session_wait`, `session_ask`.
  All `session_*` tools are registered but disabled by default (the default set stays
  `read/bash/edit/write/cd/ask_user/mcp_get_prompt`); enable explicitly with
  `defaultTools` (for example `["+session_*"]` or `["+session_list", "+session_request"]`)
  or `--tools`. Embedded modes have no multi-session hub, so an enabled session tool
  returns a clear "only available in dipi serve" error. Agent calls are also checked
  by the optional `settings.json` `sessionControl` policy: `enabled` (explicit `false`
  denies all agent session tools), `allowedActions` (empty = all; accepts base actions
  such as `list`, `inspect`, `messages`, `send`, `abort`, `queue`, `compact`, `request`,
  `reply`, `inbox`, `watch`, `wait`, `ask`), `allowedTargets` (`*`, exact session id,
  or `cwd:<prefix>`), plus quotas/limits `maxPending`, `maxMessageBytes`,
  `maxWaitMs`, `maxRequestMs`, `maxInlineResultBytes`, `maxStoredResultBytes`,
  `maxPendingRequestsPerSession`, `maxRequestGroupTargets`, `maxWatchMs`,
  `watchPollIntervalMs`, `maxWatchesPerSession`, `maxWatchesGlobal`,
  `maxWatchTargetsPerWatch`, `maxInboxMessagesPerSession`, `inboxRetentionMs`,
  `maxCallbackHops`, `maxDepth`, `wakeOnResume`. Authenticated User RPCs are not
  restricted by Agent policy; `session_reply` by a User actor is always `forbidden`.
- Safety/limits: cross-session message payloads carry source headers and optional
  persisted structured `source` metadata (`PromptOrigin.sourceToolCallId` is populated
  from the originating tool call for send/request/ask) but remain user-level content;
  sync `origin.chain`/`depth` (`cycle_detected`/`max_depth_exceeded`) and async
  `callback_hops` (`max_callback_hops_exceeded`) prevent ping-pong loops; Agent
  self-targeting mutating calls is `self_target`; agents cannot call dangerous admin
  actions; lease counts prevent TTL prune of targets with active requests/watches;
  early run initialization failures still update run summary/error/abort baselines so
  request capture/watch health classify them; enqueue/settle uses locked queue/state
  checks so pending prompts are never stranded and pending limits are atomic; errors
  expose `errorCode` alongside the string `error` and storage failures return
  `storage_error` without pretending success. TUI production calls use explicit v2
  command names (no legacy-name translation table); reconnect opens/resolves the session
  once and subscribes with the returned session id; failed `session_create` view
  subscriptions delete the newly created session.
- Library crates: `dipi-session` owns session JSONL persistence/catalog/context
  projection/export; `dipi-session-api` owns dependency-light DTOs/`SessionControl`
  trait/policy/error types; `dipi-hub` owns the reusable hub engine (`Hub`/`HubBuilder`,
  `SessionHub` registry/leases, `ControlStore`, request/watch/inbox managers,
  transport-neutral RPC dispatch, default AgentSession runtime adapter, event
  broadcaster, recovery); `dipi-serve` owns the daemon transport/auth/connection/
  outbox lifecycle over `dipi-hub`; `dipi-cli` is only the binary entry + doctor.
  No old Rust module re-exports are kept (`dipi_cli::tui`, `dipi_cli::server`,
  `dipi_cli::debug_log`, etc. were removed).

### TUI

Serve/TUI sync uses an authoritative semantic `SessionViewModel` per live session:
snapshots are streamed in bounded batches (`snapshot_begin` with `sessionId`/
`revision`/`meta`, one or more `snapshot_items` batches, `snapshot_end`; the client
assembles them atomically before swapping) on `session_view_subscribe`, followed by
revisioned `patch` frames (`base_revision`, `revision`, `ops[]`, `effects[]`) for
updates. The server runs long/read-only RPCs (`session_bash`, `session_export_html`,
`session_inspect`/`session_messages`, file reads, etc.) on bounded per-connection/
global worker pools while control commands (`ping`, `session_abort`,
`session_answer_question`, `session_queue`, `session_compact`,
`session_view_request_snapshot`, `session_view_unsubscribe`, `shutdown`) stay
immediate; mutations are ordered in a per-connection dispatcher (`session_open` then
`session_send` to the same target keeps arrival order) and connection-scoped work is
cancelled on disconnect while accepted session work (prompts/compaction) continues.
`session_compact` starts compaction in the background and returns `{"started":true}`
immediately (progress/results arrive via events/liveState/`session_inspect`); starting
compaction while streaming aborts only the turn and waits for streaming to stop without
deadlocking on the compaction flag; queued steer/follow-up prompts wait until after
compaction completes instead of running before the summary request; `session_abort` signals cancellation and returns
`{"accepted":true}` immediately on both serve and embedded paths. Embedded
`compact`/`abort` keep the same immediate-return behavior. Session replacement
(new/switch/fork/clone) clears pending prompt queues before aborting so old queued
prompts do not run before switching. All
transports share a 32 MiB wire frame limit with bounded readers and explicit
oversize errors instead of silent disconnects. Each connection has prioritized
byte-budgeted outbound queues (response/control vs bulk snapshot/patch): bulk
frames are dropped with degraded/resync when full, while RPC responses wait up to a
timeout and then close with an explicit slow-client log instead of silently losing
responses. `session_create`/`session_open` responses carry `sessionId`/state/diagnostics only
(no duplicated full `messages`; use the streamed snapshot or paged
`session_messages`). RPC timings/oversize/queue/worker/snapshot-resync events are
logged under `serve` in the debug log. Streaming assistant/tool text travels as linear delta ops (never a full
message per token); each client has a bounded publisher queue with 16ms coalescing
(30–60Hz) and slow clients degrade to a fresh snapshot without blocking the agent.
Clients reject stale-session patches and request a fresh snapshot on revision gaps;
`session_view_request_snapshot` triggers resync. The client main loop never inline-awaits network,
disk, or large parsing (commands/refreshes/prompts run as background tasks), session
switches replace state from snapshots without duplicate `session_messages`, and idle
prompt submissions show a local optimistic user entry reconciled when the
authoritative item arrives (failed prompts remove it and notify; a failed normal idle
prompt also clears the optimistic streaming state, requests a fresh snapshot, and
restores the editor text if the input is still empty). On connection loss
pending requests fail with `dipi serve connection closed`, the TUI shows a persistent
`Connection lost: ... — reconnecting …` notification and automatically retries with
capped exponential backoff (1s, 2s, 4s, 8s, then 10s cap, continuing until success or
exit) while keeping drafts/attachments; when the local serve is gone and
`autoStartServe` allows it the reconnect attempt also starts a detached local serve.
Manual `/reconnect` triggers an immediate retry. Reconnecting reopens the current
session with `session_open` and subscribes with `session_view_subscribe`, reloading
the snapshot/state. Aborting a run stops the current assistant
turn/tool, then continues queued steering (first) and follow-up prompts with fresh
cancel tokens; the final settled state still reports `aborted: true` if any abort
occurred.

Compaction completion is session-scoped: event frames include `sessionId`, the
latest compaction status (`status`, `reason`, `tokensBefore`, `tokensAfter`,
`errorMessage`) is exposed via `session_inspect` and
`session_messages.liveState.compaction`,
and each completed attempt is persisted as a `compaction_result` JSONL entry.
Model/thinking switches and compaction-status persistence failures are surfaced as
errors (and a visible assistant error for compaction status) instead of being silently
ignored. If `/compact` finishes after switching to another session (or after a serve restart),
switching back restores the compaction summary/status and updated context; live
failure/cancellation entries are one-shot transcript history and are not re-shown at
the bottom from persisted error state.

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

The interactive terminal UI is implemented directly with ANSI escapes and raw input
(no external TUI crate): POSIX `termios`/`poll` on Linux/macOS and Windows Console
virtual-terminal raw mode (`ENABLE_VIRTUAL_TERMINAL_INPUT`/`PROCESSING`, `ReadConsoleW`,
UTF-8 output code page, `GetConsoleScreenBufferInfo` sizing) on Windows. Presentation,
layout, keybindings, mouse/paste handling, and fold behavior are identical across
platforms. It provides:

- Alternate screen, raw input, synchronized row-diff updates, terminal resize handling,
  and full terminal-state restoration on exit
- Right-side future content area defaults to 32 columns (shrinking or disappearing on
  narrow terminals to keep at least 64 columns for chat when possible); all remaining
  available width goes to the main content column, whose right edge has a vertical
  `│` border like the sidebar separator. Transcript, editor, autocomplete overlay, and
  separator fit inside that bordered content column. The right sidebar shows the
  **active capabilities** for the current session: only skills actually injected into
  its system prompt (not `disable-model-invocation`, and only when `read`/`bash` is in
  the session tool selection) and connected MCP servers that have active tools in the
  session tool selection — never the full enabled global config. Top-anchored
  collapsible `▾/▸ Skills (N)` and `▾/▸ MCP (N)` groups (with `(none)` when empty)
  show `• name` entries (`• server (N tools)` for MCP); clicking/hovering a group
  header toggles/highlights it, names truncate with `…` on narrow panels, and mouse
  wheel over the right panel scrolls its item list. Data comes from
  `session_inspect.activeSkills`/`activeMcp` and refreshes after load/session switch/reload.
  The default right reserve is no longer a hard cap: dragging can grow
  it larger while preserving the main content floor. Both vertical `│` dividers and
  the horizontal line above the prompt input box are mouse-draggable (vertical line hit
  zones apply only on body rows and expand 2 cells into the non-main side only —
  sidebar side for the left divider, right-panel side for the right divider — the
  horizontal separator is hittable only on its exact 1-cell row; visual line width
  stays 1 cell) and positions persist in the `layout` object of
  `<agent_dir>/tui-state.json` and restore on the next launch. Default sidebar width is
  28 cols at >=100 cols, 24 at >=78, 20 at >=62, and hidden below 62; persisted widths
  clamp to 8–60 (and at most columns-3), right reserve is at least 1, and input height
  is 1..rows-4 (further capped by footer/pending rows). Only `tui-state.json` is
  read; legacy layout files are not migrated. Hovering a draggable line shows the horizontal (`↔`) / vertical
  (`↕`) resize glyph on that row (no Notification Center hint). The transcript reserves
  the rightmost main-content column as a 1-cell scrollbar gutter inside the right `│`
  border; when the rendered chat exceeds the viewport, a dim `│` track and bright `█`
  proportional thumb appear (turning bold cyan on hover/drag), and the thumb can be
  dragged or the track clicked/dragged with the mouse to scroll. The scrollbar is
  hidden when content fits; main-pane text selection excludes the gutter.
- Unattached startup state: opening the TUI without selecting a session keeps the
  normal layout/sidebar/header/editor/footer unchanged, but the center of the
  transcript area shows a title plus `Ctrl+N` (new session), `Ctrl+R` (resume latest)
  and a sidebar-click hint. The editor rejects input while unattached; only sidebar
  session clicks, the heading `+` button, `Ctrl+N`, `Ctrl+R`, `Ctrl+Q`/`Ctrl+C`,
  layout dragging/scrolling and mouse selection are active until a session attaches.
- Session workspace label: `/workspace-name <name>` sets a persistent
  `workspaceName` field in the session JSONL header; `/workspace-name` without an
  argument shows the current value, and `/workspace-name -` clears it. The sidebar
  renders sessions as `<session name> [<workspace name>]` when set (no suffix when
  unset); `session_inspect`, `session_messages`, `session_list`, and `/session`
  expose it, and legacy sessions without the field default to empty.
- Session sidebar list: the `Sessions` heading has one blank row above it, with a
  right-aligned clickable `+` new-session button on the same heading line (precise
  button-column hit area and matching hover highlight, kept clear of the divider
  drag zone); the standalone `+ New session` row was removed and one blank row
  remains between the heading and the first session. Each session occupies a two-row slot and its entire
  slot (title row plus the blank separator row below it) is clickable, making the
  selection target taller/easier to hit. Hovering anywhere in a clickable session slot
  highlights that session row with a subtle gray background (while preserving the
  current/unread emphasis), so the switchable hit range is visible before clicking.
  Rows show `●` for the current session / `○`
  otherwise. While a live session is streaming, the animated Braille spinner
  (`⠋`/`⠙`/`⠹`/`⠸`/`⠼`/`⠴`/`⠦`/`⠧`/`⠇`/`⠏`, one full rotation over 10 glyphs, slowed to 160ms per glyph = every 4th 40ms frame, replacing the old `[streaming]` text) is
  rendered in the footer scanner's active warm amber (`38;5;226`; on reverse-video
  current rows the color is encoded through `48;5;172` so the dots stay amber on the
  row background instead of turning into a yellow cell with dark dots), and a
  `•` unread marker appears after a turn completes; both status icons are right-aligned
  near the sidebar's right edge with 2 columns of trailing padding (reduced only on
  very narrow sidebars), never appended directly to the session title. Unread is
  tracked client-locally in `<agent_dir>/tui-state.json` (never in server state or
  session JSONL; saved via unique atomic owner-private `0600` temp files, with the
  draggable layout stored as `layout: { sidebarWidth, rightWidth, inputRows }`): each session entry stores
  `seenMessages` and `unread` keyed by
  the session id/path. A non-current session is marked unread only after streaming ends/turn
  completion or idle message growth, never from message-count growth during
  streaming/state transitions, and is cleared when viewed. Reopening the TUI restores
  persisted unread marks and detects sessions that gained messages while the TUI was
  closed; sessions with no saved entry are baselined as read on first sight, and a
  seen cursor rebaselines downward when a session is compacted/rewritten. Live
  streaming state is refreshed every 800ms from `session_list` (`liveOnly:true`);
  `/sessions`
  lists sessions from all working directories (newest first) with matching
  `[streaming]`/`[unread]` tags. Unnamed sessions show their first non-empty user
  message truncated to 40 characters, or a local creation-time label `Session MM-DD
  HH:MM:SS` when empty (invalid timestamp -> `Session`; never a session-id/UUID prefix).
- Input editor auto-wraps by display width (CJK-aware) and grows vertically with
  wrapped rows (capped at 8 auto rows; manual separator drag overrides the height).
  Unsent input drafts and pending attachments are isolated per session: switching
  sessions saves the current draft/attachments and restores the target session's own
  draft (empty for a new session); switching away and back preserves each draft.
  `Home`/`End` move within the editor line, `Delete` deletes forward, and `Tab`
  outside autocomplete inserts two spaces. Input editor `@path` file references (an
  `@` at line start or after whitespace, continuing to the next whitespace; CJK,
  slash paths, and unfinished tokens included; `user@host` excluded) are highlighted
  in light orange (`38;5;215`) as display-only spans while the raw text, wrapping,
  cursor/click geometry, copy, history, and submitted content stay unchanged.
  Transcript user prompts render as a
  full-width light-orange (`256-color 215`) background box with padding rows and a
  `>>> ` prompt prefix, clearly separating user turns from assistant replies.
- Transcript follow mode: `PgUp`/`PgDn` scroll 10 rows and mouse wheel scrolls 3 rows
  (wheel over the sidebar scrolls sessions by 3 instead). Scrolling up pins the
  absolute viewport top so new streaming lines grow below without moving visible
  content; scrolling back to the bottom resumes follow-bottom. `Ctrl+G` or `Ctrl+End`
  and clicking the standalone `[↓]` button floating inside the chat window at the
  bottom-right (3 cells wide, padded from the right border and bottom transcript row,
  shown only while scrolled up and suppressed under modals/autocomplete; it is not
  part of the scrollbar gutter, transcript text, or vertical border) jump to the
  latest output; sending a prompt, new/switch session, `/clear`, and scrollbar
  drag-to-bottom also restore follow-bottom.
- New fixed **input footer** belongs to the input box: it sits directly below the
  editor and one blank gap row above the key-hints footer (that gap row is reserved in
  the input-block height), spanning the bordered main-content width with symmetric
  1-cell padding inside both borders.
  Left side is `cwd | status`; right side is `model | <level> | context` (thinking
  level shown as just the value, e.g. `high`),
  with blank flexible middle when both groups fit on one line. The footer uses a
  subtle dark background band (`48;5;236`) and colored fields: cwd cyan
  (`38;5;81`), active status amber (`38;5;220`), Idle muted slate (`38;5;109`),
  model lavender (`38;5;183`), thinking light orange (`38;5;215`), separators dark
  blue (`38;5;60`), and context by occupancy: teal (`38;5;114`) below 70%, amber
  (`38;5;220`) from 70% to below 90%, red (`38;5;203`) at 90%+, slate when unknown.
  Model shows its display `name` when configured (falling back to
  `provider/model-id` only when there is no distinct name); context shows
  `ctx <percent>% <used>/<window>` (or `ctx -`). The top header is branding-only
  (` dipi 0.1.0`); session identification comes from the sidebar, and no attachment
  summary message is shown anywhere.
  On narrow widths the input footer falls back to two lines (left group, then
  right-aligned right group) and compresses in priority order: truncate model, compact
  context to `ctx <percent>%`, preserve cwd tail with a leading `…`, keep status
  icon+label over the scanner, and finally truncate the status label while keeping its
  icon.
- Pending steer/queue prompts: while a turn is streaming, queued steer and queue
  prompts appear as compact full-width orange prompt strips at the bottom of the chat
  window (between the transcript viewport and the input separator), pushing the
  transcript upward; one blank row separates consecutive strips. Each strip is only as
  tall as its wrapped text, starts with a `steer ` / `queue ` type prefix, and has a
  clickable `[✕]` cancel button on the right of its first row. New submissions append at
  the bottom (older strips shift upward); up to 5 pending prompts are shown/submitted —
  a 6th streaming steer/queue submission is rejected with a notification and the editor
  is preserved. Clicking `[✕]` sends `cancel_queue_item` with the type and text and
  removes only that queued item. The old `Pending: N steer · M queue` status notification
  is gone; pending displays clear on session switches.
- Activity status is derived from the **current** assistant/tool state and rendered in
  the input footer as a real pictorial icon + English label, never as a scrollable
  transcript line and never hidden when scrolling up: `💤 Idle` (no active generation
  or tool), `⏳ Waiting for model` (submitted/between turns before content),
  `🤔 Thinking` (streaming thinking blocks), `💬 Generating response` (streaming
  text), `💻 Calling command` / `🔌 Calling MCP request` / `📝 Calling file edit` /
  `⚙ Calling tool` (streaming tool-call arguments or the tool actually running; there
  are no separate executing states/arrows). Real emoji icons replace crude geometric
  shapes. Activity for the latest assistant message/block takes priority over earlier
  completed tool calls in the same multi-turn phase.
- Floating **Notification Center** overlay at the top-right (1-row top margin,
  2-column right margin) covers underlying bars/content without affecting layout or
  hit testing. Notifications are right-aligned gray pills (`48;5;236`) whose width
  follows the text length, wrapped CJK-aware up to 44 columns, with colored 1-cell
  rectangles on both sides (`▌ ... ▐`) and 1-space padding; stacked newest-first with
  one blank row between, so a new notification appears at the top and pushes older
  ones down, and expired/removed ones compact upward. Levels/timeouts: copied
  (`Copied selected content`, green `38;5;114`, 3s), layout/action/status info
  (lavender `38;5;183`, 4s), pending/confirm warning (amber `38;5;220`, 4s), and
  errors (red `38;5;203`, 6s). Same-key updates move to the top and refresh the
  timer. Layout changed/saved messages, action feedback, and the copied notice appear
  here; hovering/dragging dividers or the scrollbar emits no hint notification (the
  drag events and visual divider glyph/scrollbar highlight still work). Action
  feedback (delete/reload/rename/cwd/attach/workspace-name/model/thinking/retry/
  session errors and similar) uses dedicated notification keys
  (`Action`/`Retry`) with success 3s, info/warning 4s, error 6s and does
  not add transcript entries (compaction status is shown in the chat transcript
  instead); long list/help/context/session/attachment outputs
  (`/help`, `/sessions`, `/models`, `/skills`, `/mcp`, `/context`, `/session`) stay
  in the chat transcript, and historical `Entry::Info` rows still render.
- Active status blocks end with an opencode-style 8-cell Knight Rider scanner
  (`🤔 Thinking ■⬝⬝⬝⬝⬝⬝⬝`; `💤 Idle` has no scanner): active cells are `■`, inactive
  cells are `⬝`, with no spaces between cells. Frames advance every 40ms, moving 8
  steps right, holding 9 frames at the right edge, moving 7 steps left, and holding 30
  frames at the left edge; a 6-level warm amber trail fades behind the scanner head
  and inactive dots fade between dim/bright gray levels.
- All remaining UI-generated ellipses keep one space before `…` when preceded by text
  (e.g. child fold summary `Thinking …`, truncated previews like `bash({"cmd …`);
  leading ellipses such as `… N more lines` are unchanged.
- Session snapshot/patch metadata drives the input footer immediately: model name
  (or `provider/id`) and thinking level update on attach/switch snapshots and patches,
  and `/model`/`/thinking` responses update them directly. Session switches clear
  stale context usage, right-panel active skills/MCP, and session label while a
  background `session_inspect` refresh reloads session-scoped aggregates (stale responses
  from another session id are ignored); `/cd`, `/reload`, `/name`, and
  `/workspace-name` also refresh state after completion.
- Switching between sessions preserves live background runs; switching back to a
  session that is still streaming restores its live phase summary, input-footer
  activity icon+label (`💻 Calling command`, `⏳ Waiting for model`, etc.), active tool
  entries, and streaming assistant content from the server live-state snapshot without
  duplicating activity markers (persisted
  tool-call turns are only treated as streaming when unfinished tool calls remain).
- Header shows only app name and version (` dipi 0.1.0`); session name/title is shown in
  the sidebar (including creation-time labels for unnamed sessions). Cwd, model,
  thinking level, context usage, and activity status live in the input footer; all
  transient feedback lives in the Notification Center overlay. Header/footer fields
  are refreshed after session/model/cwd changes; the working
  directory can be changed dynamically without restarting or creating a session via
  `/cd <dir>` (or `/new <dir>` to open a fresh session there) or by asking the agent to
  use the built-in `cd` tool. Cwd is a persisted session attribute in the JSONL header
  (and refreshed system prompt, including the active compaction checkpoint), so resuming
  the session later keeps the modified directory instead of the launch directory.
  `/reload` and fork/open startup also rebuild any existing stored system prompt from
  the current resources/MCP/model state. `/context` prints detailed
  usage/remaining tokens and `/session` includes both cwd and context usage
- Process folding: consecutive thinking/tool/MCP activity since the last assistant text
  is collapsed by default into one summary block per phase, with fixed summary order
  (`files modified · commands · MCP requests · other tools · thinking blocks · tokens`)
  and assistant text displayed below its fold block. `✎ N file(s) modified` counts
  unique normalized paths from successful `write`/`edit` tool results (live
  `Entry::Tool` done or paired non-error `ToolResult`), ignoring partial streaming
  arguments and failed/cancelled edits. Zero-valued categories are omitted from the
  summary (so a later thinking-only phase does not show a spurious `0 files modified`),
  except that an in-flight file tool call with no other statistics keeps the
  `0 files modified` placeholder until its result arrives; `∑ tokens` is always shown
- Transcript user prompts render with a `>>> ` prefix inside a full-width light orange
  background box; main text aligns at column 4 (prompt `>>>` and assistant `●` markers
  at column 0). Prompts exceeding 6 visible lines fold by default to 5 lines plus a
  `    ▸ … N more lines` hint (with `[N image(s)]` when image attachments are hidden);
  clicking the box toggles expansion to the full prompt, persisted per user entry
  until history reload/clear. Activity status is a real icon + label in the fixed input footer; it
  is never rendered as a scrollable transcript text line.
- Process detail indentation and status icons: outer phase fold summary has arrow at
  column 2 and category icon `✎` at column 4 (summary text from 6). Child
  thinking/command/MCP fold rows indent one step deeper: `    ▸ ◌ Thinking …` /
  `    ▸ ◌ Thinking`, `    ▸ ✓ bash(...) [done (82ms)]`, `    ▸ ✗ bash(...) [error
  (82ms)]`, and `    ▸ ⊘ bash(...) [cancelled (82ms)]` (arrow 4, icon 6, name/label 8).
  Successful commands use a green `✓`; failed commands use a light-red `✗` with the
  expanded call text in light red; cancelled commands use a light-orange `⊘` with
  cancelled status/call text. Historical `ToolResult` command/MCP rows use the same
  status icons/colors (`✓` green / `✗` light red / `⊘` light orange) instead of a
  generic `↳`; the `↳` marker remains only for expanded result-title lines. Expanded
  call/result headers align with the child icon: `      ⌘ bash(...)`, `      ◎ mcp(...)`,
  `      ↳ bash result:` (icon 6, name 8). Expanded thinking bodies show a same-color
  `·` dot only on the first rendered line, aligned under the child fold icon, with text
  one space after it aligned with the `Thinking`/`bash` label (`      · thought`);
  continuation/wrapped lines use 8 spaces (`        ...`) and no additional dot.
  Command/MCP output bodies remain plain 10-space-indented text with no vertical bar.
  Cancelled thinking blocks show `    ▸ ◌ Thinking [cancelled]` and their summary/body
  (including the first-line `·` dot) in the same light orange.
- Command/MCP calls are folded during generation too: streaming tool calls show
  `    ▸ ⌘ bash({partial args}) [generating]` by default (not auto-expanded) and share
  a stable fold key with the same call's running/done block. File tool calls
  (`write`/`edit`/`read`) are likewise folded during generation/running as
  `    ▸ ✎ Write file <path> [writing]`, `    ▸ ✎ Edit file <path> [editing]`, or
  `    ▸ ✎ Read file <path> [reading]`; their stable fold key survives transitions
  to `[done (duration)]`, `[error]`, and `[cancelled]` (historical results use
  `[done]`). Expanded command/MCP
  blocks retain a compact header without args/output count — `    ▾ ✓ bash [done
  (82ms)]`, `    ▾ ⌘ bash [running]`, `    ▾ ⌘ bash [generating]` — followed by call /
  result headers and output; clicking the header (or call/result header) collapses it.
  Historical result headers show `    ▾ ✓ bash [done]` / `    ▾ ✗ bash [error]` /
  `    ▾ ⊘ bash [cancelled]`. Collapsed summaries
  keep truncated args/result previews and output line count. Mouse selection copy strips
  UI prefixes from thinking/output rows while preserving content indentation (OSC 52);
  thinking content soft-wrapped by terminal width is rejoined into whole natural
  paragraphs (each visual wrap is concatenated without inserting a newline), while
  source newlines and blank-line paragraph separators are preserved.
- Expanded details follow chronological timeline order (thinking/tool calls/results);
  expanded output wraps without truncation and pairs historical parallel calls/results
  by `tool_call_id`.
- Historical parallel tool calls are paired with their `ToolResult` by `tool_call_id`,
  showing call1 → result1 → call2 → result2 instead of all calls then all results
- Expanded summaries and expanded child headers pin at the top of the transcript with
  blank padding while their own summary/body content is still visible above the
  viewport, and remain clickable to collapse/toggle; once the fold content bottom has
  scrolled above the viewport (later assistant text or the next fold is arriving), the
  old title/child header stops pinning. Pinned child headers work for thinking and
  command/MCP folds (e.g. parent summary + expanded `bash` header stacked above the
  visible output).
- Individual folds toggle silently by clicking summary rows (SGR mouse; no status
  notification); `Ctrl+O` toggles only
  the fold blocks currently visible on screen (outer phase folds plus visible child
  thinking/command/MCP folds), leaving off-screen folds unchanged;
  left-button drag selects screen text without crossing the sidebar separator (`│`),
  copies it with OSC 52 on release, and shows a 3-second `Copied selected content`
  notification in the floating Notification Center; dragging inside the input editor
  selects text with clean copy behavior (no `> `/indent prefix, padding, or extra
  newlines/spaces from soft wrapping; logical input lines keep their newlines), and
  pressing `Backspace`/`Delete` deletes the whole selected editor range at once, and
  plain-clicking text in the editor places the cursor at that character position
  (wrapped continuation rows and CJK cell boundaries included); `Up`/`Down` move
  between multiline
  editor rows first and only trigger input
  history at the top/bottom row (first `Up` shows the newest submitted prompt; `Down`
  past newest restores the saved draft, including an empty draft); `PgUp`/`PgDn`,
  mouse wheel, and the draggable transcript scrollbar scroll the transcript; bracketed
  paste multiline editor
- `/` and `@` autocomplete appears as an overlay list above the input (up to 12 rows,
  up to 50 candidates) covering the bottom transcript rows without shrinking the
  transcript or pushing history upward. Slash completion requires `/` at the start of
  a trimmed line and no whitespace in the current token; `@` starts file completion;
  plain tokens containing `/` or starting with `.` complete by prefix. Enter on slash
  completion accepts and executes; Tab/click accepts into `/name ` without executing;
  file completion inserts the path without `@` and keeps a directory list open.
- CJK/IME-safe cursor, wrapping, truncation, table columns, and horizontal scrolling
  using `unicode-width` display cells
- Markdown rendering: headings, bold/italic/strikethrough, inline code, links, lists,
  blockquotes, horizontal rules, fenced code blocks (verbatim), and pipe tables as
  aligned box-drawing tables that shrink to terminal width and wrap cell content
  across multiple aligned row lines (display-width/CJK aware, preserving alignment
  and never truncating cells with `…`; extremely narrow tables fall back to wrapped
  plain rows). Markdown links render with OSC 8 hyperlinks
  (`ESC]8;;<safe-uri>ESC\` … `ESC]8;;ESC\`) while keeping the visible
  `text (url)` plain-text fallback; only `http://`, `https://`, and `mailto:` URLs
  without control/whitespace characters are emitted (unsafe schemes and injected
  control sequences stay plain text), selection/copy strips OSC 8, and OSC 8 can be
  disabled with `DIPI_OSC8=0` (or `false`/`off`/`no`) for terminals that do not
  handle it
- `Ctrl+J` inserts a newline in the input editor.
- While the agent is streaming, `Enter` sends a **steer** message
  (`streamingBehavior: "steer"`; delivered after the current assistant turn and its
  tool calls, before the next model call), while `Ctrl+E` (`0x05`, legacy single byte
  safe over SSH; never `Ctrl+S`) sends a **queue** message
  (`streamingBehavior: "followUp"` wire name; delivered after the current task
  finishes). When idle both submit normally. The footer switches to
  `Enter steer · Ctrl+E queue` while streaming; pending prompts appear as the
  orange strips described above (no `Pending: N steer · M queue` notification).
  Compatible `Ctrl+Enter` CSI-u/kitty (`ESC[13;5u`, keypad `57414;5u`), xterm
  modifyOtherKeys (`ESC[27;5;13~`), `ESC[13;5~`, and legacy `Alt+Enter`
  (`ESC CR`/`ESC LF`) sequences remain parsed opportunistically; no enhanced
  keyboard protocol is enabled and other extended newline forms are not advertised.
- Session-scoped background RPC responses (model/thinking/context/name/workspace/MCP/etc.)
  are ignored when the user has switched to another session before they arrive.
- Slash commands: `/help`, `/clear`, `/new [dir]`, `/cd [dir]` / `/cwd`, `/sessions [query]`,
  `/resume [n|id|path|query]` (query matches session name, workspace label, cwd, path,
  or id; newest-first), `/delete [n|id|path]`, `/model [pattern]`, `/models`,
  `/thinking [level]`, `/compact [instructions]`, `/context`, `/name` (`/rename`),
  `/workspace-name [name|-]`,
  `/attach` (`/file`), `/detach [n]`, `/session`, `/skills`, `/mcp`,
  `/mcp:<server>:<prompt> [key=value ...|JSON]`, `/copy [selection|message|prompt|code|tool] [n]`, `/reload`, `/reconnect`,
  `/quit` (`/exit`), plus skills (`/name`) and prompt templates. `/copy` copies the
  current selection if present or the latest assistant message by default; `n` picks
  the nth item from the latest (assistant messages, user prompts, fenced code blocks
  without fences, or tool outputs); `/copy selection raw` copies the original
  Markdown/text source for source-mapped assistant/user rows (falling back to screen
  text for unmapped rows). Normal drag/selection copy skips code block decoration
  rows (`╰─ … ─`), strips the `│ ` code prefix, and rejoins wrapped code lines;
  copying uses OSC 52 with a Copied notification.
  `/reconnect` re-establishes the local IPC or remote `--host` connection, reopens
  and subscribes the current session, and reloads messages/live state (including
  pending queues). `/clear` clears
  transcript, pending attachments, fold overrides, and selection and jumps to bottom;
  `/compact` runs in the background; `/model` cycles with no argument or matches
  provider/id/id/name substring; `/detach` numbers images then text (1-based); `/models`
  lists at most 40 with a remaining count. `Ctrl+R` pre-fills `/name ` for renaming,
  `Ctrl+Z`/`Ctrl+Y` undo/redo editor edits, `Ctrl+Left`/`Ctrl+Right` move by word,
  Home/End move to logical line start/end, and `Shift+Left/Right/Up/Down/Home/End`
  select editor text (highlighted; typing/Backspace/Delete replaces/deletes the
  selection; `/copy selection` copies it). `Ctrl+P` cycles the model, `Shift+Tab`
  cycles thinking, `Ctrl+N` creates a new session, `Ctrl+O` toggles visible folds,
  `Ctrl+G`/`Ctrl+End` jumps to bottom,
  `Ctrl+B` focuses the sidebar (Up/Down select, typing filters sessions by name,
  workspace label, cwd, path, or id; Backspace edits; Enter opens the highlighted
  session; Esc clears the filter then leaves focus without aborting or clearing input),
  and
  `Ctrl+Q` quits/detaches; `DIPI_TUI_ESC_TIMEOUT` sets the positive Esc disambiguation
  timeout (default 60ms), and bracketed paste accepts up to 10 MiB.
  `/delete` with no argument asks for confirmation in a styled box with side-by-side
  buttons `[ Cancel ]` and a red `[ Delete session ]` (`Cancel` selected by default;
  `←→/↑↓/Tab` selects, `Enter` activates, `Esc`/`Ctrl+C`/`n` cancels, `y` confirms
  directly; clicking a button selects and activates it), deletes the current session,
  and automatically switches to the most recently active other session (or starts a
  fresh empty session if none remain); `/delete <n|id|path>` keeps deleting an explicit
  saved session directly.
- `Esc`/`Ctrl+C` cancel generation while streaming; when idle `Esc` does nothing
  (it no longer clears the draft, avoiding accidental follow-up aborts), `Ctrl+C`
  clears a non-empty draft, and `Ctrl+Q` or empty `Ctrl+C` quits

## Diagnostics and operations

- `dipi doctor [--agent-dir <dir>] [--socket <path>]` prints `[ok]/[warn]/[fail]/[info]`
  checks for the agent directory (existence/writability), `settings.json`/`models.json`
  parsing, default model resolution and provider credentials (`resolve_for_stream`),
  MCP config validation/count, local serve listening state, persisted token file,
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

## Shared serve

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

## Architecture

```text
crates/
  dipi-ai/      shared message/model/usage/streaming types, provider dispatch and
                    streaming clients (OpenAI completions/responses, Anthropic, Google),
                    cancel token, built-in model catalog
  dipi-session/ session domain crate: JSONL v3 types/store/catalog/catalog path
                    safety, context projection/token estimation, HTML export, and
                    owner-private persistence helpers
  dipi-core/    config/settings, model registry/auth, messages conversion,
                    context/resource loading, compaction, agent runtime
                    (`agent/{mod,types,state,queue,run,tools,compaction,view}`),
                    event shapes, extension host boundary traits
  dipi-session-api/ lightweight transport-neutral session-control DTOs/errors/
                    policy/SessionControl trait (no core/tools/hub/cli deps)
  dipi-hub/     reusable hub engine: SessionHub registry/leases, durable
                    ControlStore, split `control/`, `engine/`, and `rpc/` domains
                    for request/reply/watch/inbox managers, recovery, event
                    broadcaster, transport-neutral v2 RPC dispatch, and the
                    AgentSession runtime adapter
  dipi-serve/   serve daemon library crate: options, prioritized OutQueue,
                    connection/backpressure, local IPC listener, HTTP auth/login
                    routes, WebSocket transport, lifecycle prune/shutdown, and
                    web_auth; depends on dipi-hub/dipi-client/dipi-ai only
  dipi-tools/   built-in tools: read, write, edit, bash, grep, find, ls
                    (+ powershell unavailable-on-Unix error), session_* control
                    tools (default-off), truncation utilities
  dipi-mcp/     MCP config/naming, split client (`client/{mod,types,jsonrpc,stdio,http,session}`),
                    manager with concurrent initialization, model-facing content conversion
  dipi-skills/  skill discovery/frontmatter/formatting/commands and prompt templates
                    (split `frontmatter`/`discovery`/`templates`/`format`)
  dipi-client/  shared client layer used by TUI (and future GUI frontends):
                    CLI args, local IPC, WebSocket client, `RemoteSession` protocol
                    handling, `tui.json` config, shared redacted debug logging,
                    pure `presentation` helpers, split `modes/` (`print`/`json`/`rpc`/
                    `workspace`/`rpc_dispatch/`), and `view_model/` (`types`/`snapshot`/
                    `patch`/`reducer`/`events`)
  dipi-tui/     terminal TUI crate: theme, terminal/input layer, state/model,
                    editor, selection/clipboard, markdown rendering, transcript
                    phases/folds/activity and split `render/` pipeline, `app/{events,
                    input,rpc}/` domain modules, and `run_tui`/`TuiReconnect` runtime.
                    Depends only on dipi-client/dipi-core/dipi-ai; never on
                    `dipi-cli`/`dipi-hub`/`dipi-mcp`/tools/skills
  dipi-cli/     thin binary entry: `main` argument/export/model dispatch and
                    `doctor`; depends on dipi-serve/dipi-tui/dipi-client/dipi-hub.
                    No TUI/server implementation and no legacy compatibility re-exports.
```

The agent loop is provider-agnostic: providers emit normalized
`AssistantStreamEvent`s, tools return structured content blocks, and session
persistence/events sit behind `EventBus`. Extension integration is reserved via
`dipi_core::extensions::ExtensionHost` traits; no extension execution is included.

Planned workspace checkpoint/change-review feature (phase 2: workspace baselines,
diff, Keep/Revert; not yet implemented) is specified in
[`docs/design_workspace_checkpoints.md`](docs/design_workspace_checkpoints.md).
Session-to-session discovery, inspection, messaging, durable request/reply,
watch/inbox delivery, and control through first-class dipi APIs and built-in
tools is implemented per
[`docs/design_session_communication.md`](docs/design_session_communication.md)
(status: implemented).

## Icon

`assets/` contains the self-drawn MIT-licensed pixel-art `pd` dipi icon:
`dipi-icon.svg` source, 16/32/256 PNGs, `dipi.ico` (16/32/256), `dipi.rc`, and the
stdlib generator `generate_icon.py`. The yellow `p` (upper-left) and cyan `d`
(lower-right, 180-degree rotation of the `p`) form a centrally symmetric pair, with
the green dot below `p`'s vertical stroke mirrored by the orange dot above `d`'s
vertical stroke. Windows builds compile `dipi.rc` via MinGW
`windres` (auto-detected; override with `WINDRES`) and link the compiled COFF
resource into `dipi.exe` (`crates/dipi-cli/build.rs`); Linux/macOS builds are
unaffected, and a Windows build without `windres` warns and continues without the
resource. See `assets/README.md`.

## Testing the TUI in a PTY

`scripts/pty_smoke.py` drives a real `dipi serve` + `dipi` TUI pair in a pseudo-terminal
(mock LLM via the agent directory) and verifies startup/unattached hints, Ctrl+N
session creation, streaming prompt + tool call/response, fold expand/collapse via
Ctrl+O, PgUp/PgDn/Ctrl+G scrolling, `/find` search/clear, `/copy message` OSC 52
sequence, terminal resize redraw, serve disconnect (`Connection lost` / automatic
reconnect after restart), and clean Ctrl+Q exit. It runs as part of
`cargo test --workspace` on Unix
(`pty_smoke_tui_startup_stream_scroll_fold_search_copy_resize_reconnect`) and can be
invoked manually with `--bin`, `--agent-dir`, `--home`, `--cwd`, and `--socket`.
Performance benchmark test `performance_benchmarks_long_sessions_first_frame_scroll_stream_folds_and_memory`
covers 1k/5k-entry first-frame render, warm-cache scrolling, streaming-style append,
fold expand/collapse, and RSS growth; run `cargo test -p dipi-tui --lib performance_benchmarks -- --nocapture`
to print the `PERF ...` metrics.
Rendered golden fixtures live in `crates/dipi-tui/tests/golden/` (markdown tables with
CJK, collapsed/expanded folds, and wide/narrow input-footer status lines);
`UPDATE_GOLDEN=1 cargo test -p dipi-tui --lib render_golden_snapshots` regenerates them
after an intentional rendering change.

## Terminal capability detection and degradation

Terminal capabilities are detected at TUI startup from `TERM`, `COLORTERM`, and
`NO_COLOR` and applied to setup/teardown, rendering, and clipboard behavior:

- **Color depth**: `NO_COLOR` (non-empty) or `TERM=dumb` disables color; `COLORTERM`
  containing `truecolor`/`24bit` selects true-color; `TERM` containing `256color`
  uses 256 colors; on Windows, Windows Terminal (`WT_SESSION`/`WT_PROFILE_ID`)
  defaults to true-color and other Windows consoles default to 256 colors without
  requiring `TERM`/`COLORTERM`; other non-Windows terminals map 256/true-color SGR
  to the nearest ANSI 16 palette; monochrome strips color SGR but keeps
  bold/dim/reverse/italic/underline. Override with
  `DIPI_COLOR_DEPTH=mono|16|256|truecolor`.
- **Synchronized output**: emitted (`ESC[?2026h/l`) only when detected/overridden;
  `DIPI_SYNC_OUTPUT=0` disables it.
- **Bracketed paste** (`ESC[?2004h/l`) and **mouse tracking** (`1000/1002/1003/1006`):
  enabled by default except `TERM=dumb`; override with `DIPI_BRACKETED_PASTE=0|1`
  and `DIPI_MOUSE=0|1`.
- **OSC 52 clipboard**: enabled by default except `TERM=dumb` or `DIPI_OSC52=0|false|off|no`;
  when unavailable, copy actions show a clear `Copy unavailable` warning instead of
  emitting clipboard escapes (the selected content remains highlighted). OSC 8 link
  support remains controlled separately by `DIPI_OSC8`.


### Supported terminal matrix

`dipi` targets modern VT-compatible terminals with ANSI 256-color/true-color and
alternate screen support. Capabilities degrade automatically (see above); keyboard
sequences are normalized in the parser (see the key compatibility matrix).

| Environment | Colors | Sync output | Bracket paste / SGR mouse | OSC 8 / OSC 52 | Notes |
|---|---|---|---|---|---|
| Linux: xterm, foot, kitty, alacritty, wezterm, gnome-terminal, konsole | 256/true-color | supported by modern versions; ignored if unsupported | yes | OSC 8 yes; OSC 52 if terminal policy allows clipboard | Primary supported Linux targets; modified arrows/Home/End/PgUp/PgDn and CSI-u/modifyOtherKeys Enter variants parsed |
| macOS: iTerm2 / WezTerm / kitty | 256/true-color | yes (modern) | yes | OSC 8 yes; OSC 52 must be enabled in profile if disabled | Full modifier-key support |
| macOS: Terminal.app | 256 colors | ignored if unsupported | paste/mouse yes; bracketed paste depends version | OSC 8 okay; OSC 52 not supported | Use `Ctrl+E` for queueing and `Ctrl+J` for newline; use `DIPI_OSC52=0` to suppress copy warning |
| Windows Terminal (Windows 10+) | 256/true-color (auto-detected from `WT_SESSION`, no env setup needed) | yes (modern) | yes | OSC 8 yes; OSC 52 policy/version dependent | Bind `ctrl+enter`/`shift+enter` to `sendInput` (`ESC[13;5u`/`ESC[13;2u`) when not forwarded natively; native Windows Console without VT is rejected with a clear error |
| SSH / remote `--host` | server terminal's capabilities; set `TERM=xterm-256color` | depends on local terminal | depends on local terminal | OSC 52 must be allowed locally (ssh forwards output) | Use `--host` WebSocket with token or tunnel; tmux/screen inside SSH should enable extended keys |
| tmux | 256/true-color with `terminal-features`/`terminal-overrides` | recent tmux honors it; older tmux ignores | enable `set -g mouse on`; bracketed paste supported | OSC 52 requires `set -g set-clipboard on` (and local terminal support) | `Ctrl+E`/`Ctrl+J` work without extended keys; extended sequences for Ctrl+Enter are optional compatibility aliases |
| Dumb / `NO_COLOR` | mono (SGR colors stripped) | off | off when `TERM=dumb` | off when `TERM=dumb`; override with `DIPI_*` flags | Useful overrides: `DIPI_COLOR_DEPTH=16`, `DIPI_MOUSE=0`, `DIPI_BRACKETED_PASTE=0`, `DIPI_OSC52=1` |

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

## Transcript safety and copy

Model/user/tool/history/Info text is filtered for terminal safety before display:
C0 control characters are shown as Unicode control pictures (`ESC` -> `␛`, `BEL` ->
`␇`, ...), DEL as `␡`, C1 as `�`, tabs as four spaces, and line breaks as `␊` at the
ANSI boundary. Raw ESC/OSC/CSI from content is never executed (only renderer SGR and
validated OSC 8 links are emitted); editor input drops control characters and
notification text is sanitized. Selection copy decodes control pictures back to the
original control bytes, preserving original content.

## Icon

- Cross-platform coverage: local serve/TUI tests use the platform local-IPC helper
  (Unix socket on Linux/macOS, named pipe on Windows), and a remote-host integration
  test exercises the WebSocket client + detached auto-start helper against the real
  binary. On this Linux environment verification includes Windows cross-compilation
  (`cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` / release
  cross-build); macOS shares the POSIX code path.
- `dipi-tools`: truncation, read/write/edit roundtrip, bash, grep/find/ls, and
  session `cd` working-directory tool schema.
- `dipi-session`: self-contained compatibility session fixture
  (`tests/fixtures/compat-session.jsonl`), store/catalog/context/export unit tests,
  workspace-name/cwd persistence, compaction pruning, fast context token estimate.
- `dipi-core`: compaction/provider/tool/agent unit tests including the projected
  context token-estimate equivalence test; legacy-brand residue check
  (`tests/legacy_brand.rs`).
- `dipi-skills`: frontmatter validation, symlink discovery/collisions, prompt
  templates, read-only load of the machine's `~/.dipi/skills` setup.
- `dipi-mcp`: mock stdio server + mock Streamable HTTP server covering
  initialize, tools/list, tools/call, prompts list pagination/get/arguments/rich
  content/truncation/errors, 404 session reinitialize-once retry/failure, non-ASCII/big
  results, headers/env, timeouts, SSE responses, JSON-RPC errors, crashes, server
  isolation, bounded/redacted instructions prompt lines, and default prompt arg parsing.
- `dipi-session-api` / `dipi-hub`: policy camelCase parsing and DTO serialization,
  ControlStore atomic write/corruption quarantine/single-writer lock/failed mutation
  rollback, group aggregation all/any/quorum/fail-fast, watch/wait/ask/inbox and
  request/reply recovery integration tests (including crash recovery, `server_restarted`
  failure replies, inbox dedup and watch recovery), plus v2 target-addressed protocol
  and tool/policy integration coverage.
- `dipi-client`: protocol response matching/error propagation, connection-close
  pending-request failure, event callback forwarding, host URL parsing/masking,
  `tui.json` defaults/auto-start/token precedence, shared `debug_log` sink
  behavior/redaction, pure presentation helpers, split modes/view-model tests.
- `dipi-serve`: outbox byte budgets/drain/close, HTTP auth/login/session/logout and
  cookie hooks, WebSocket cookie/Bearer/query token auth, SHA1/RFC6455 accept key,
  stalled HTTP timeout, private token permissions, shutdown cancellation, and
  serve option parsing.
- `dipi-tui`: 136 TUI unit tests split into `tests/{editor,selection,markdown,
  transcript,notifications,render,state,sessions,perf,golden}.rs` covering editor/CJK
  cursor, CSI/mouse parsing, row-diff rendering, markdown/tables, fold phases/timeline/
  indentation/wrapping/sticky summaries, historical tool-call pairing, waiting/status
  markers, layout drags/state migration, scroll follow, notifications, footer stability,
  golden snapshots, and the long-session performance benchmark.
- `dipi-cli`: 68 mock-provider/serve/PTY integration tests split into
  `tests/integration/{main,common,cli_modes,providers,sessions,tools,serve,
  serve_control,tui_pty}.rs`: mock OpenAI-compatible, Anthropic, Google and Responses
  APIs; streaming/tool-call assembly, multi-turn built-in tools, session persistence/
  continue, skills + MCP agent flow, retry/timeout/error handling, JSONL framing, RPC
  commands/abort/queue/fork/clone/compact/export, image/stdin input, PTY smoke,
  `dipi serve` UDS/HTTP/WS/shared-session, v2 control store/recovery/watch/inbox/policy
  coverage.
  Run `cargo test --workspace` and `scripts/check_legacy_brand.sh` (also covered by
  the `legacy_brand` test).run `cargo test --workspace`
  and `scripts/check_legacy_brand.sh` (also covered by the `legacy_brand` test).


Sampling parameters: `samplingParams` defaults are overridden by
`samplingParamsByThinkingLevel` for the active thinking level and then by
request-level sampling parameters; protocol fields (model, messages/input,
tools, streaming, token limits, thinking/reasoning/system controls) cannot be
overridden by sampling parameters on any provider.

- Local user prompts sent from the TUI are stored and displayed verbatim; only cross-session Agent messages carry the visible `[dipi session message from ...]` source header.
