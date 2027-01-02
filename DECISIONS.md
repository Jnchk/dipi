# Design Decisions

- Workspace split: `dipi-ai`, `dipi-core`, `dipi-tools`, `dipi-mcp`, `dipi-skills`, `dipi-cli` (binary `dipi`). Provider logic is isolated in `dipi-ai`; agent loop has no provider-specific branches.
- Offline crate environment: only crates already present in the local cargo cache could be used. This forced:
  - custom cancellation token instead of `tokio-util` (and no `tokio::select!`/`#[tokio::test]` macros),
  - custom lightweight YAML/frontmatter subset parser instead of `serde_yaml`,
  - native Rust glob/gitignore/walk logic instead of `ignore`/`globset`,
  - ANSI/termios TUI implementation instead of `ratatui`/`crossterm` (still full alternate-screen interactive UI with raw input, resize, cleanup).
- Provider dispatch is by `Model.api`. Supported streaming APIs: `openai-completions`, `anthropic-messages`, `google-generative-ai`, `openai-responses` (basic). Other provider IDs map to these through the built-in catalog or `models.json`.
- Session files use dipi v3 JSONL shapes; v1/v2 inputs are migrated in memory and rewritten when appended. Unknown message fields are tolerated/normalized (`system.content` null -> `""`, content arrays for user/assistant/toolResult).
- MCP tools are declared directly to the model (effective exposure direct) because the built-in `codemode` extension is out of scope; `enabled: false`, `exposure: "hidden"`, `toolExposure` and `--tools`/`--exclude-tools` are honored. `exposure` metadata is still parsed/recorded.
- Project-local `.dipi/settings.json`, `.dipi/mcp.json`, project skills, prompt templates, `SYSTEM.md`, `APPEND_SYSTEM.md`, and project context files are loaded by default; `--no-approve` (`ResourceLoaderOptions.include_project=false`) disables all of those project resources while user-level resources still load. No executable extensions or shell hooks are loaded from config.
- Compaction on short conversations (`/compact`/RPC `compact`) summarizes all visible messages and uses retain-none (`firstKeptEntryId` = compaction's own ID) rather than erroring "Nothing to compact", so manual compaction is always usable and produces a valid dipi-compatible checkpoint.
- Retry: agent-level exponential backoff (`retry.enabled/maxRetries/baseDelayMs/maxAgentDelayMs`), abortable via `abort_retry`/cancel; context-overflow errors trigger one compaction-and-retry when auto-compaction is enabled.
- Tool selection follows dipi's `defaultTools` `+name`/`-name` semantics; MCP tools remain declared unless `--tools` contains `mcp__` entries or excludes them, and `--no-tools` disables all.
- OpenCode routing headers follow dipi source (`identity.ts`, `opencode-headers.ts`, `model-runtime.ts`): requests targeting provider `opencode`/`opencode-go` or any endpoint on host `opencode.ai` (including custom models.json providers) send `x-opencode-session: <sessionId>` and `x-opencode-client: dipi`; identity User-Agent and OpenRouter/NVIDIA attribution headers are also emitted. Provider/model/session-affinity headers are generated in `dipi-ai::api::request_headers`, with configured/caller headers overriding them case-insensitively.
- Thinking-level clamping matches dipi (`getSupportedThinkingLevels`/`clampThinkingLevel`): hidden levels (`thinkingLevelMap` null) are skipped and unsupported levels move to the nearest higher supported level, then lower, rather than falling back to the highest level.
- Skills and MCP results follow dipi's XML prompt formatting and 20KB middle-truncation + temp file pattern. The current machine's symlinked `~/.dipi/skills` entries are discovered (read-only test).
- Process split: `dipi serve` is the long-lived daemon owning AgentSession/SessionManager/MCP/config per live session; `dipi` TUI is a thin client shell only (connects to the local Unix socket/Windows named pipe or remote `--host` WebSocket endpoint; auto-start is configurable via `tui.json` as documented in the latest cross-platform entry below; never falls back to embedded mode) and exits with a clear error when the daemon is unavailable. `-p`, `--mode json`, `--mode rpc` remain embedded for compatibility/scripts. Local daemon deployment is a `systemd --user` unit (`packaging/dipi-serve.service`) running `dipi serve --socket %t/dipi/serve.sock` with UDS only and no `--http`/TCP listener.
- Serve protocol/transport: newline-delimited JSON over UDS locally; same request/response/session-event frames over WebSocket when `--http <addr>` is explicitly enabled. `SessionEvent` derives serde for typed event transport; TUI helper commands extend the existing RPC command set. Transport is kept separate from session semantics so future WS native clients/adapters reuse it. UDS dir/socket are user-private (0700/0600); manual HTTP requires token auth (`--token`, env, or persisted `0600` token file), supports `/`, `/health`, `/ws` with token validation (query or `Authorization: Bearer`); remote TLS is delegated to SSH tunnels or reverse proxies. Origin allowlist/CSRF hardening and built-in TLS remain future work.
- Serve sessions: hub keeps one live `Arc<AgentSession>` per session id/file and broadcasts events to all subscribed clients; session JSONL writing remains serialized inside the daemon. TUI exit detaches from remote shared sessions (does not auto-abort) while explicit Esc/Ctrl+C aborts; embedded mode still aborts on exit. The browser Web UI was later removed; native Windows TUI/serve, Windows named-pipe IPC, and remote `--host` WebSocket TUI are implemented (see latest cross-platform entry).
- TUI exit cleans terminal state via RAII guard (alternate screen off, cursor shown, raw mode restored) and cancels active generation on exit.
- TUI architecture (`dipi-cli::tui`): raw ANSI/termios renderer with row-level diff (`frame_row_updates`), synchronized-output wrapping, cached transcript formatting, 8ms frame coalescing, and startup/resize-only clear. Input is read exclusively from the raw fd (no mixed buffered stdin) for CSI/SGR mouse/bracketed-paste correctness; all layout/cursor math uses display width via `unicode-width`.
- TUI folding model: consecutive thinking/tool/MCP process since the last user-facing assistant text forms one phase; phases never overlap. Summaries have fixed order with tokens last; `PhaseItem` preserves chronological order for expanded details. Historical parallel calls are paired with `ToolResult` by `tool_call_id`; live `Entry::Tool` updates carry call+status+output together. Expanded output blocks are indented one level under their call (`    ↳`/`    │   ...`), wrap to terminal width without truncation, and long expanded summaries pin at the transcript top with one blank padding row while scrolled off.
- TUI copy is English-only; activity states use explicit category-specific markers:
  `⏳ Waiting for model…`, `◌ Thinking…`, `● Generating response…`, `Calling …` while
  tool arguments stream, and `Executing …` while tools run, with blank-line spacing.
  Footer key hints stay fixed; transient status goes to the header. Thinking text uses
  readable 256-color 183 with no DIM.
- Shared sidebar + file commands: Web UI shows a left sidebar with sessions above files for the session cwd; TUI deliberately shows **Sessions only** (new-session action via clickable `+ New session` row, `Ctrl+N`, or `/new`); TUI Files section/file viewer were removed, while `@` workspace completion and `/attach` remain. File access goes through transport-neutral `list_files` / `read_file` RPC commands implemented in `modes::dispatch_command` so embedded, UDS, and WebSocket clients share one safe implementation: relative sorted listing skips `.git`/`node_modules`/`target`/build dirs (capped at 2000), reads reject paths escaping canonical cwd, binary files, and exceed-512KB content is truncated. TUI sidebar hides below 62 columns; SGR click hit-tests sidebar rows and wheel scrolls the sidebar regions; file viewing replaces the main transcript until Esc/click, while Web UI toggles a file viewer panel with Close.
- Web UI fold rendering mirrors the TUI phase model in JS: process since last user-facing assistant text folds into fixed-order summaries, historical parallel tool calls pair with results by `tool_call_id`, assistant text renders below its fold, details follow chronological `PhaseItem` order, and open state is tracked per phase with an Expand/Collapse all header control. Web composer uses the same horizontal content column as the transcript with model/thinking selectors below the prompt; model options show the model name when available (falling back to `provider/id`, full `provider/id` kept in value/tooltip) and the select width is measured dynamically.
- Session management and file navigation: Web UI session rows expose inline rename and delete actions; rename uses `rename_session` (live hub session via `set_session_name`, otherwise appends a `session_info` entry to the target JSONL under validated session-storage roots), delete uses `delete_session` (rejects active session, validates `.jsonl` under session storage, removes file, and `SessionHub` drops matching live entry). Deleting the active session first rolls over to a new session. Files panels browse one directory at a time with parent (`../`) and directory entries, while `read_file` still resolves relative to session cwd and rejects escapes. TUI exposes rename via `/name`/`/rename` and deletion via `/delete <n|id|path>`.
- Attachments use provider-neutral prompt inputs: Web UI reads pasted/dropped/picked files in-browser; images (png/jpeg/gif/webp/bmp, max 10MB) become base64 `prompt.images` blocks while text files are truncated at 512KB and inlined as `<file name="...">` context (binary files rejected). TUI offers explicit `/attach <path>` / `/detach [n]` with the same image/text handling and sends remaining attachments with the next prompt. State clears after send, session switches, and `/clear`. No server-side upload endpoint is added; attachments travel through the existing authenticated prompt protocol.
- Prompt `/`/`@` completion: backend exposes `search_files` (workspace directories/files, capped and skipping build/VCS/dependency dirs) and `get_commands`; clients filter locally with case-insensitive fuzzy scoring. Typing `/` at line start shows slash commands (built-ins + templates/skills), Up/Down moves selection, Tab inserts `/name `, Enter confirms (TUI and Web UI execute the slash command directly). `@` opens fuzzy file/dir completion and inserts plain relative paths without `@` (matching dipi docs), keeping completion active when entering a directory; plain path tokens containing `/` or starting with `.` complete by prefix. TUI renders a popup above the editor and accepts clicks; Web UI renders a composer menu and supports slash commands client-side (`/help`, `/clear`, `/new`, `/sessions`, `/compact`, `/name`, `/session`, `/model`, `/thinking`, `/attach`, `/detach`, `/files`, `/reload`); unknown slash commands/templates pass through to backend prompt expansion. Standalone ESC with no following byte is now mapped to Esc instead of being dropped.

- Server-owned config resolution: model/credential config is a property of the
  server process, not of a session workspace. `ModelRegistry::load(agent_dir,
  runtime_api_key)` stores the resolved agent dir as its config base; `$HOME`/`~`
  use the server process home/env and `!command` executes with `current_dir =
  agent_dir` and server `HOME`. Values are resolved once at load (no second
  resolution against process cwd). `!command` failures record sanitized
  diagnostics keyed by provider so streaming surfaces the real failure rather than
  `No API key found`. The remote TUI workspace-cwd local-path bug is deliberately
  left out of scope per user decision.

- Application icon: self-drawn 16x16 pixel-art `pd` monogram upscaled crisply to
  32/256; generated with Python stdlib only (SVG/PNG/ICO committed under `assets/`,
  project MIT license). Windows binaries link a `windres`-compiled COFF icon resource
  from `crates/dipi-cli/build.rs` when a MinGW `windres` is found; no build-dependency
  crate or Linux/macOS impact.
- Right sidebar active capabilities: `get_state` exposes `activeSkills` (loaded
  skills injected into the system prompt: model invocation enabled and `read`/`bash`
  selected) and `activeMcp` (connected servers with at least one tool in the active
  session selection); the TUI renders them in the right sidebar as collapsible
  top-anchored groups with column-exact safe hit zones and right-panel wheel
  scrolling, deliberately excluding disabled/failed/unselected global config.
- Jump-to-bottom arrow: replaced the footer text button with a clickable `↓` glyph
  in the bottom-right transcript border cell (outside transcript content, scrollbar
  gutter, and fold rows); its `(row, col)` hit is stored in `bottom_button_hit` and
  checked before divider/scrollbar/selection handling at that cell while scrolled up.
- Operations use explicit subcommands (`dipi doctor`, `dipi serve status|stop`) rather
  than daemon pid files; status/stop connect over the local IPC endpoint and use the
  existing `list_live_sessions`/`shutdown` RPCs. Structured debug logging is a global
  opt-in JSONL sink (`DIPI_DEBUG_LOG`/`--verbose`) with per-line redaction and a
  documented default path (`<agent_dir>/logs/debug.jsonl`).
- Serve/TUI I/O (2026-12-29 rewrite): serve owns a `SessionViewModel` store with
  monotonic `revision`; clients receive atomic `snapshot` frames on attach/switch and
  linear `patch` frames (`base_revision`/`revision`/ops/effects) for updates. Each
  subscriber has a bounded publisher coalescing streaming deltas at 60Hz and degrading
  slow clients to fresh snapshots. The TUI main loop is nonblocking (background
  request tasks), applies snapshot/patch to a local `SessionViewModel`, ignores stale
  session patches, requests a snapshot on revision gaps, and optimistically shows
  idle user prompts until reconciled. Remote connections fire a one-shot close
  callback, fail pending requests, and notify the TUI (`Connection lost`), stopping
  periodic polling.
- Remote auth tokens support CLI `--token`, `DIPI_SERVE_TOKEN`, and `tui.json`
  `token` with `$VAR`/`!command`/`@path` (persisted token file) forms; connection loss
  leaves a persistent Connection notification until `/reconnect` succeeds.
- Secret redaction: shared `dipi_ai::redact::redact_sensitive` strips likely secrets
  from logs/diagnostics/error notifications and server error frames; MCP log lines
  are redacted before writing and `serve` does not print raw HTTP tokens to stdout.
- Transcript control-sequence safety: display sanitization uses Unicode control
  pictures (C0/DEL), replacement for C1, tab expansion, and newline glyphs at the
  final ANSI boundary so raw content cannot inject ESC/OSC/CSI; selection copy
  decodes C0 pictures back to original bytes so copied content matches the source.
- Action feedback notifications: action/event feedback uses Notification Center
  keys (`Action`, `Retry`) with success 3s, info/warning 4s, error 6s TTLs instead
  of pushing transcript `Entry::Info`; compaction is transcript-rendered instead
  (see compaction display decision); long command outputs and historical
  `Entry::Info` remain transcript rows for compatibility.
- Editor `@path` highlight: computed from logical line char ranges (whitespace-
  bounded tokens beginning with `@`) and applied during visual-row ANSI rendering
  only (`38;5;215`), leaving raw editor chars/wrap geometry/copy untouched and
  continuing highlight across soft-wrapped continuation rows.
- OSC 8 links: markdown links carry sanitized URLs in structured `RenderedLine`
  link spans (display-column ranges) rather than embedding escape sequences in
  text, so layout/width/copy logic stays plain; ANSI output wraps link spans with
  OSC 8 open/close only when `DIPI_OSC8` is not disabled. Only `http`/`https`/
  `mailto` targets with no control/whitespace chars are emitted; inline parsing
  strips control chars from link labels/targets. Selection highlighting passes OSC
  through and copy strips it.
- Markdown table cells: columns shrink to terminal width and wrap cell content
  (`wrap_table_cell`) into aligned multi-line rows instead of truncating with `…`.
  Wrapping is display-width aware (CJK/combining), word-aware where spaces exist,
  and columns with wide chars enforce minimum width 2 so borders stay aligned;
  extremely narrow tables keep the wrapped plain-row fallback.
- Long user prompt folding: user entries over 6 wrapped content rows render
  collapsed (5 rows + `    ▸ … N more lines` hint, preserving hidden image-count
  status in the hint) and expand on click per entry index via `prompt_overrides`
  (cleared on history reload/`/clear`). Expanded content is the full prompt for
  normal selection/copy semantics; no entry schema change is required.
- `[done (0ms)]` investigation: direct measurements of the real tools in this
  environment gave write ~17–78µs and read ~13–34µs per call; the event/persist
  chain carries the same `duration_ms` and the value is an `as_millis`
  truncation of a genuinely sub-millisecond operation, not a lost-timing bug.
  Keep the integer `duration_ms` field/event compatibility and format 0 as
  `<1ms` in shared presentation (`format_duration_ms`), applying to file tools
  and other tool duration summaries.
- Session workspace label: stored as `workspaceName` in the session JSONL header
  (header `extra`, rewritten with the existing snapshot persist path), exposed via
  `get_state`, `list_sessions`/`list_live_sessions`, and `/session`, and displayed
  in the sidebar as `<session name> [<workspace name>]` only when non-empty. `/workspace-name -`
  clears it; old sessions without the header field behave as unset.
- Sidebar new-session action: removed the separate `+ New session` row and moved a
  right-aligned `+` button onto the `Sessions` heading row, freeing rows for the
  session list. Hit testing is column-exact for the button (avoiding the divider
  resize hit zone) and hover styling matches the same cell range; narrow sidebars
  keep the button within bounds.
- `read` shares the per-call file-tool fold presentation with `write`/`edit`
  (`is_file_tool`), using `Read file <path> [reading]` active headers while keeping
  read in the other-tool phase count rather than modified files.
- Input keybindings (2026-12-29): enhanced keyboard protocols are intentionally not enabled and `Shift+Enter` is no longer advertised; newline is `Ctrl+J`. Streaming queue is **`Ctrl+E` (`0x05`)** (single legacy byte, unaffected by XOFF/SSH flow control; `Ctrl+S` never bound), with `Enter` steering while streaming and normal submit when idle. `Ctrl+Enter`/`Alt+Enter` extended sequences remain opportunistic compatibility aliases. Footer/help show `Enter steer · Ctrl+E queue` while streaming and `Ctrl+J newline` when idle.
- Compaction result ownership/recovery: server event frames include `sessionId`
  so clients can drop stale-session events. `AgentSession` records the latest
  compaction status in `LiveState.compaction` (unique id/status/tokens/error),
  surfaced by `get_state`/`get_messages`, and appends a `compaction_result` JSONL
  entry after completion (ignored by context building) so switching sessions or
  restarting serve recovers the outcome. Compaction summaries continue to use the
  existing dipi-compatible `compaction` entry, which is automatically projected into
  a `<summary>` user context message on every later model request (no manual
  re-injection).
- TUI snapshot/meta state sync (2026-12-30): `ViewMeta.model` and `thinking_level`
  are applied from every snapshot/patch (and `/model`/`/thinking` RPC replies update
  the footer directly) rather than relying solely on startup `get_state`, avoiding a
  blank model footer (`-`) or stale thinking after attaching/switching sessions.
  Snapshot identity changes clear stale context usage/active skills/MCP/session
  label; snapshots and `/cd`/`/reload`/`/name`/`/workspace-name` successes schedule a
  nonblocking post-completion `get_state` refresh guarded by matching `sessionId`, so
  stale state responses cannot overwrite a newer session.
- Compaction TUI display (2026-12-30): compaction no longer uses Notification Center.
  While running, the transcript bottom shows a leading animated Braille spinner plus
  `Compacting ...` (spinner prefix aligned to the completion `✓` column, animated
  from the cached line without rebuilding transcript layout); input remains editable
  but `Enter`/`Ctrl+E` submission is blocked preserving the draft. The view model
  updates `ViewMeta.compaction`/`is_compacting` on start/end and emits a
  `CompactionSummary` item on success; TUI renders `✓   Compaction complete: <before>
  → ~<after> tokens` (or `tokens before` for history) followed by the full Markdown
  summary. Error/cancel transitions append one chronological transcript entry
  (`✗`/`⊘`) instead of a persistent bottom status, and snapshot reloads do not
  re-show/pin persisted error state. Summary display does not alter context
  injection: the persisted `compaction` entry already feeds subsequent requests.
- `/attach` parsing: single path per invocation. Quoted input (`"..."`/`'...'`)
  extracts the quoted segment (supporting spaces); unquoted input takes the first
  whitespace token and ignores trailing message text. Multi-attachment uses repeated
  `/attach`; no `-- message` or multi-path syntax. Attachment failures use classified
  short messages preserving the real path rather than raw OS error strings.
- Shared client/presentation layer: `dipi-client` is a non-GUI crate holding
  transport/config (`backend`, `ws`, `local_ipc`, `modes`, `cli`, `tui_config`)
  plus pure `presentation` helpers (`command_list`, `markdown`, `tool_summary`,
  `session_text`, `attachments`). `dipi-cli` re-exports the moved modules to
  preserve its public paths and TUI behavior; future GUI frontends depend on
  `dipi-client` rather than duplicating protocol/config/presentation logic.
  Presentation modules contain no ANSI/terminal/GUI toolkit types.
- TUI crate architecture (2027-01-01): terminal UI lives in `dipi-tui` with
  responsibility modules (`theme`, `terminal`, `input`, `events`, `state`,
  `model`, `sessions`, `notifications`, `editor`, `selection`, `clipboard`,
  `markdown`, `transcript/{mod,render/{mod,phase,tool,thinking,prompt,entry},
  activity}`, `app/{mod,events,input,rpc,notifications}`, `render/{mod,ansi,
  layout,footer,sidebar,modal,frame,header,overlays}`, `runtime`) so the
  terminal frontend stays separable from the CLI/serve adapter and no single
  file owns multiple unrelated subsystems. `dipi-tui` depends only on
  `dipi-client`/`dipi-core`/`dipi-ai`; it never depends on `dipi-cli`/`dipi-hub`/
  `dipi-mcp`/tools/skills/session API. `debug_log` lives in `dipi-client` as the
  shared lower-layer logging facility. The only public API of `dipi-tui` is
  `run_tui` and `TuiReconnect`; internal modules and items stay `pub(crate)`.
  `dipi-cli` is a thin binary entry (`main` + `doctor`) with no TUI/server
  implementation and no compatibility re-exports; callers import the owning
  crate directly. Module splitting preserves behavior/layout/text/protocol and
  golden fixtures (`R100`); the architecture is locked by the 136 TUI unit
  tests, `debug_log` tests in `dipi-client`, and the 68-test real-binary
  integration suite (including PTY smoke).

## Known deviations / ceilings

- `grep`/`find` are native Rust implementations (walkdir + regex + glob approximation) rather than spawning `rg`/`fd`; `.gitignore` handling supports common patterns but not the full gitignore spec.
- `read` images are not auto-resized/re-encoded; raw base64 + MIME are sent.
- Sidebar keyboard navigation uses `Ctrl+B` to focus the sidebar (Up/Down move,
  typing filters live, Enter opens, Esc clears filter then leaves focus; works while
  unattached), rendering the selected row with the hover highlight and keeping it
  scrolled into view. Session filters are case-insensitive all-term matches across
  display title/name/workspace label/cwd/path/id; `/sessions [query]` and
  `/resume <query>` reuse the same matcher, with `/resume` fetching the session list
  on demand before falling back to server-side id resolution.
- Attachment send validation lives in shared `dipi-client::presentation::attachments`
  constants (`MAX_IMAGE_BYTES`, `MAX_PROMPT_FRAME_BYTES`, `base64_encoded_len`) and
  runs in `submit_editor` before taking the editor text plus again in `spawn_prompt`;
  rejection preserves input/attachments.
- Pending attachments share the reserved rows above the input separator with pending
  prompts (up to 3 wrapped preview rows, dark band), counted in
  `pending_prompt_rows_now` so transcript/editor/divider geometry stays consistent;
  same-name re-attachment replaces in place and attachment actions use the Action
  notification key.
- Code fences support backtick and tilde fences and display the opening info word
  as a lightweight language label (no syntax highlighting engine); OSC 8 URL
  validation also rejects rendered control pictures so sanitized injection cannot
  become a hyperlink.
- Performance benchmarks are ordinary unit tests with generous debug-time budgets
  and printed `PERF` metrics (1k/5k entries first frame, 30 warm scroll frames,
  10 streaming rebuilds, 100-fold expansion, Linux `/proc/self/statm` RSS delta),
  avoiding extra benchmark dependencies.
- Render golden tests live in `dipi-tui` (`crates/dipi-tui/src/tests.rs`) and compare
  plain-text rendered lines (plus width invariants) against committed
  `crates/dipi-tui/tests/golden/*.txt` fixtures; `UPDATE_GOLDEN=1 cargo test -p dipi-tui
  --lib render_golden_snapshots` rewrites fixtures for intentional rendering changes.
- PTY smoke uses a standalone stdlib Python driver (`scripts/pty_smoke.py`) that
  starts real `dipi serve` + PTY-hosted `dipi` processes with a mock LLM, scripted
  keystrokes, winch resize, serve kill/restart, and output/OSC52 assertions; invoked
  by a Unix-only Rust integration test with a 75s timeout.
- Supported terminal matrix (colors/sync/paste/mouse/OSC8/OSC52 and key notes) is
  documented in README rather than encoded as hard whitelists; behavior relies on
  capability detection plus graceful degradation and documented terminal/tmux
  configuration.
- OSC 8 link capability is part of `TerminalCapabilities` (default on except
  `TERM=dumb`, overridable via `DIPI_OSC8`); when disabled, rendered frame rows have
  OSC 8 sequences stripped (`strip_osc8_sequences`) so the plain `text (url)` remains.
- OSC 52-disabled copy falls back to `DIPI_CLIPBOARD_COMMAND` (`sh -c`/`cmd /C` with
  text on stdin) when configured; failure/absence reports `Copy failed: ...` with a
  redacted error.
- P2 scope evaluations: session tags/pin/archive and configurable keybindings are not
  added (avoid state/config bloat; existing rename/workspace-name/unread and fixed
  documented keybindings cover daily use); image compression/drag-image capture are
  not added (no heavy image dependency; size/raw-base64 validation rejects oversized
  attachments with compress-or-remove guidance, while text attachment truncation is
  unified in shared `load_attachment`).
- Terminal capabilities live in `dipi-client::terminal_caps` (pure detection +
  ANSI degradation); unsupported modes degrade gracefully instead of branching
  throughout rendering: colors degraded post-frame before diffing (so `prev_frame`
  and copy text stay consistent), synchronized output omitted, setup/teardown
  sequences conditioned on caps, OSC 52 copy blocked with a warning.
- `LiveState` deserializes with `#[serde(default)]` so older/partial snapshots
  still attach; reconnect saves the current draft into the per-session map before
  clearing stale state so restore doesn't lose in-progress input or attachments.
- Terminal key handling accepts CSI and SS3 application-mode sequences plus
  rxvt/Linux-console Home/End (`1~/4~/7~/8~`) and modified arrows (`1;2*`,
  `2*`, `1;5*`, `5*`); terminal-specific key forwarding is handled by documented
  tmux extended-keys and Windows Terminal `sendInput` configuration rather than
  changing protocol semantics.
- Editor undo/redo uses snapshot stacks (cleared on submit/programmatic restore),
  word movement treats whitespace as separators, and keyboard editor selection
  lives as logical anchor/focus in `Editor` rendered through the shared ANSI
  selection highlighter and extracted as clean logical text (no UI prefixes);
  mouse clicks clear the logical editor selection.
- Keyboard transcript selection is a modal `Ctrl+T` mode (start at first visible
  transcript row/main-pane columns, arrows/PageUp/PageDown/Home/End extend the same
  `TextSelection` used by mouse drag, Enter finishes-and-copies with the same
  extraction/OSC 52/notice path, Esc/Ctrl+C/Ctrl+T cancels), avoiding extra sticky
  modifiers on ordinary editor keys.
- Keyboard copy uses `/copy [selection|message|prompt|code|tool] [n]` rather than
  new modifier chords; it emits OSC 52 and a Copied notification. Selection copies use
  the existing metadata extraction, assistant/user content comes from entries, tool
  outputs from Tool/ToolResult entries, and code blocks from shared pure
  `markdown::fenced_code_blocks`.
- Transcript search is local to the rendered transcript cache: `/find [--case]
  <query>` computes non-overlapping display-column matches over each rendered line
  (CJK-width aware, case folding per char), highlights the current match in bold
  yellow and other matches in cyan while preserving OSC 8 links/copy metadata,
  scrolls the match to mid-viewport, and `/find-next`/`/find-prev` cycle; `/find`
  clears and session load/`/clear` reset search state.
- Sidebar-focused operations use `Ctrl+N` (new), `Ctrl+R` (rename the highlighted
  session via the `/name ` prompt backed by `rename_session` with `sessionPath`), and
  `Delete` (delete confirmation modal); confirming a non-current deletion removes only
  that file without switching sessions, while non-current streaming sessions are
  refused.
- `Ctrl+U` jumps to the next session marked unread or streaming, scanning
  newest-first order cyclically after the current session and skipping the current
  session itself; when none exists an info notification is shown.
- `/reconnect` re-runs the initial backend connect (local IPC or remote `--host` with
  the same token/config), attaches the current session, clears stale transcript/live
  state, and reloads the full `get_messages` + `liveState` snapshot; connection-loss
  state clears on success.
- `abort` stops the current assistant turn/tool, then continues queued steering and follow-up prompts (steering first) in the same run with a fresh cancel token, matching dipi; the final settled event reports aborted if any abort occurred.
- Built-in model catalog is a curated offline subset, not dipi's full generated catalog or network catalog refresh.
- TUI markdown covers headings, emphasis/strikethrough, inline code, links, lists, blockquotes, horizontal rules, fenced code blocks, and aligned pipe tables, but does not render images, LaTeX, or syntax highlighting inside code blocks.

- Session replacement isolation: `new_session`, `switch_session`, `fork`, and
  `clone_session` abort active generation/compaction and clear queue state before
  replacing the session manager (matching dipi's teardown-before-replace behavior). The
  TUI drops stale queued events when the session id changes during slash/action
  handling; server `EventBroadcaster` deduplicates/unsubscribes and `ConnHandler`
  switches subscriptions on `create_session`/`attach_session` so old-session events
  cannot leak into a new session.
- Desktop GUI removed: `crates/dipi-gui`, `dipi gui`, GUI-only WebSocket client code,
  GUI preferences/binary packaging, and GUI docs are deleted. `dipi-cli` backend is
  Unix-only again; TUI uses UDS and Web UI uses the server's HTTP/WebSocket endpoint.
- Windows x64 build: cross-compiled with the `x86_64-pc-windows-gnu` target and MinGW
  toolchain. Unix-only modules (`backend`, `server`, `tui`) are cfg-gated; MCP stdio
  cleanup uses `taskkill /T /F` on non-Unix; `home_dir` falls back to
  `USERPROFILE`/`HOMEDRIVE+HOMEPATH`. `dipi.exe` supports CLI print/JSON/RPC modes;
  full Windows `serve`/TUI support was later implemented with named-pipe IPC and the Windows Console VT terminal layer (see latest cross-platform entry).

- TUI tool fold rows: phase details keep per-call fold state keyed by transcript entry
  index (`tool_overrides`) with a separate `tool_fold_lines` line-index map so clicking
  a command/MCP fold summary toggles just that call; folded summaries truncate long
  command arguments to one line and expanded views wrap the full command plus output
  (up to 200 lines, then `… N more lines`). Status icons match fold categories except
  `Waiting for model…` uses `⏳` and `Thinking…` uses `◌`.

- TUI context usage display: use the existing server-side `get_session_stats`
  `contextUsage` estimate (same data as Web UI) rather than re-estimating in the
  client. The header keeps the compact occupancy (`ctx <percent>% <used>/<window>`)
  before the model/session fields so it stays visible at typical widths; `/context`
  prints full tokens/remaining/window details and `/session` appends it. The TUI
  marks context dirty on message start/end, tool end, compaction end, and agent
  settle, refreshing once after draining queued events; slash commands/actions refresh
  it alongside `get_state` so model-window and session switches stay in sync.

- TUI text selection: drag selection operates in terminal screen coordinates and
  renders selection by inserting explicit SGR highlight into the final frame rows while
  tracking/restoring active styles (so per-span resets do not break highlight). Selected
  text is extracted from the last rendered frame after stripping ANSI and accounting for
  display-width/CJK cells; lines are trimmed at the right edge. Copying uses OSC 52
  (`ESC ]52;c;<base64> BEL`) via the next render write (no external clipboard command),
  with a 3-second top-right header notice `已复制所选内容` and timed row-diff expiry.
  Mouse left-press/drag/release replaces press-only click handling; clicks without drag
  trigger the existing fold/sidebar click actions on release.

- TUI pane-scoped selection: `TextSelection` captures `(min_col, max_col)` from the
  mouse-down pane (`1..=sidebar_w` for sidebar, `sidebar_w+2..=cols` for main; separator
  at `sidebar_w+1` excluded). Drag/release clamp focus columns to those bounds, and
  multi-row extraction/highlighting uses the pane bounds on intermediate rows rather
  than full width.
- TUI input history and autocomplete overlay: Editor keeps a history index over
  submitted texts and a saved draft; mult-row input moves the cursor first and only
  enters history at the top/bottom line; Down past newest restores the draft (including
  empty). Autocomplete rendering overlays the bottom `min(12, transcript_h)` transcript
  rows via a main-pane-replacing renderer, keeping `transcript_h` constant so history
  does not reflow; candidate filters return up to 50 matches.

- Shared serve session switching: `SessionEntry` retains the `CliArgs` and cwd used to
  create it. ConnHandler intercepts `new_session` and `switch_session`: new sessions
  are built via `runtime::setup` using the source entry's options plus current
  model/thinking/cwd; switching first attaches an existing live entry by id/file
  (canonical path match), otherwise opens the saved session in a new entry. Only the
  requesting connection unsubscribes from the old broadcaster and subscribes to the
  target; the outgoing AgentSession is never aborted and continues in the background.
- TUI history draft: Editor tracks `history_draft` saved when entering history at
  `history_pos = None`; Down at newest restores it and clears browsing (empty draft
  restores empty input). Arrow Up/Down operate on editor rows whenever the cursor can
  move in that direction, entering/leaving history only at line boundaries.

- TUI cwd display: `get_state().cwd` is cached in `workspace_cwd` on state refresh and
  shown in the header as `cwd <display_cwd>` (replacing the `$HOME` prefix with `~`);
  `/session` prints the same value. Missing/empty path segments are omitted so narrow
  headers do not show an empty label.

- Dynamic session cwd: AgentSession owns `cwd: RwLock<PathBuf>` (initialized from
  `AppPaths.cwd`); `set_cwd` resolves `~`/relative paths against current cwd, requires
  an existing directory, updates the lock + SessionManager cwd/header + ResourceLoader
  cwd/reload, replaces existing system-message entries with a rebuilt prompt for the
  new cwd/tools/resources, and emits `SessionEvent::CwdChanged`. Workspace-side RPC
  commands use `session.cwd().await` instead of static `paths.cwd`. The TUI `/cd`/`/cwd`
  command calls `set_cwd` in-place; `/new [dir]` uses the server `new_session` cwd
  override; the built-in `cd` tool is enabled by default and special-cased in
  `AgentSession::execute_tool_batch` to call `set_cwd`.

- Live snapshot for late-attached clients: `AgentSession::emit` updates an in-memory
  `LiveState { streaming, assistant: Option<AssistantMessage>, tools: [LiveToolState] }`
  before broadcasting (AgentStart clears, AgentSettled clears, MessageStart/Update/End
  track assistant, ToolExecutionStart/Update/End track tool entries; ToolResult removes
  tools). `get_messages_and_live_state` reads session history under its lock then the
  live snapshot, de-duplicating an assistant already persisted between append and
  MessageEnd. TUI `load_history` consumes `liveState`/`isStreaming` to append live
  assistant/tool entries, restore `current_assistant` and `streaming`, and mark a
  persisted ToolUse assistant as streaming across the tool-start gap; persisted tool
  results suppress duplicate live tool entries.

- TUI activity-status precedence: running live tools win (category-specific
  Executing/Editing labels); otherwise only a streaming phase shows activity, chosen
  from the latest assistant message's blocks in reverse order (non-empty text ->
  Generating response, non-empty thinking -> Thinking, tool call -> Calling category
  by name). Until content arrives an empty streaming assistant shows Waiting for
  model. Phase-level accumulated tool calls from earlier turns never determine the
  current status.

- Modified-file summary semantics: counts are derived at render flush time from
  actual tool outcomes in the phase, not from assistant tool-call blocks. Paths come
  from successful `write`/`edit` `Entry::Tool` (status done) or paired successful
  `ToolResult` using the originating call arguments; arguments may be objects or JSON
  strings, paths are trimmed, backslashes normalized, `./` and duplicate `/` collapsed,
  and collected in a `BTreeSet` for uniqueness. Partial streaming args, `(unknown)`,
  errors/aborts, and running calls are ignored.

- Session cwd persistence: `SessionManager::set_cwd` updates the in-memory header/cwd
  attribute; `AgentSession::set_cwd` also rebuilds/updates the system message entries
  for the new cwd and then calls `SessionManager::persist_snapshot`, which rewrites the
  session JSONL header+entries when persistence is enabled and the file has been
  flushed (or has conversation). Empty unflushed sessions only update in-memory header
  and write it on first conversation append. Reopening the session file, `-c/--continue`,
  or explicit `--session` therefore restores the session-owned cwd rather than the
  launch cwd.

- TUI content width / future right pane: `layout_widths(cols)` reserves at most 32
  columns on the right (`RIGHT_SPACE_MAX_WIDTH = 32`, reduced so main keeps at least 64
  columns when available), and gives all remaining width to the main content column
  (`main_w = available - reserve`, no separate 100-column cap). All body main rendering
  (transcript, autocomplete overlay, editor/separator) and main-pane mouse selection use
  `main_w`; a `│` border is rendered after the main column on every body row (the
  first column of the capped right region), and remaining right-side body columns stay
  blank for future content. Header/footer remain full-width status bars.

- Session list live/unread state: `list_sessions` now carries a `streaming` boolean
  (embedded modes mark the current session; serve merges `SessionHub::list_live` and
  appends live sessions missing from disk). The TUI polls lightweight
  `list_live_sessions` every 800ms to update streaming/message counts without repeatedly
  parsing all JSONL files; unread is tracked client-side per TUI using seen message
  counts + streaming transitions so multiple clients keep independent unread state.
  Sidebar items use two-row slots to increase click spacing; streaming sessions show
  the full-cycle animated `⠋/⠙/⠹/⠸/⠼/⠴/⠦/⠧/⠇/⠏` Braille spinner (not `[streaming]` text), and unread
  uses a trailing `•`. Unread is only added when a non-current session stops streaming
  (turn completion) or grows while idle; mid-stream message-count growth/state changes
  never add the dot.

- Visible-only `Ctrl+O`: instead of flipping a global `details_expanded` default that
  changes off-screen folds, the key collects fold keys from the latest render's visible
  hit maps (`fold_hit_rows`, `tool_fold_hit_rows`, `thinking_fold_hit_rows`) and writes
  per-block overrides only for those keys. Target direction is expand unless all visible
  folds are already expanded; off-screen blocks and future blocks retain their state.

- Sticky fold title lifetime: `FoldBlockInfo` now stores `content_end` immediately after
  the fold summary + expanded details (before trailing blank/assistant phase text).
  Pinning requires viewport top `< content_end`, so once the fold details bottom leaves
  the viewport the old title unpins even while later assistant text or the next fold is
  visible.

- Per-session input drafts: `SessionInputDraft` snapshots the editor lines/cursor plus
  `pending_images`/`pending_text_files` keyed by current session id (file fallback).
  Switching paths save after the server confirms the switch but before app state is
  refreshed (so the departing key is still current), then the main loop detects the
  session-key change and restores the target draft (or clears input for a new session).
  Editor prompt history stays in `Editor` and remains global; only draft contents,
  cursor, attachments, and history navigation reset are per-session.

- Child sticky headers: `BuiltTranscript` stores `ChildFoldInfo` for expanded thinking and
  command/MCP folds (summary/body range + sticky kind/key). `layout_viewport` pins the
  active outer summary and then the active child header (using the content-area top
  after outer padding), reserves one blank row + summary rows per pinned header, and
  reports kinds so rendered pinned rows map back to the correct click hit map. A child
  unpins when its own content bottom leaves the viewport, independent of the outer
  phase remainder.

- Tool visual states: success/error/cancel use explicit icon+color helpers
  (`✓`/green, `✗`/light red, `⊘`/light orange); cancelled is inferred for error outputs
  containing aborted/cancelled markers and stored as a normalized status. Historical
  `ToolResult` rows use the same status visual as live entries; `↳` is only the
  result-title prefix. Cancelled thinking is detected from `StopReason::Aborted` and
  rendered with a `[cancelled]` label and light-orange summary/body.

- Ellipsis spacing: `truncate_chars` now reserves 2 cells for ` …` (falling back to `…`
  when no text fits) and UI status labels include the space before `…`; leading
  ellipses are left untouched. Web UI `truncateText` matches the same rule.

## Web UI removal (HTTP/WebSocket server retained)

- Per explicit user request, the browser Web UI itself has been removed: embedded
  `web_ui.html`, its `/`/`/index.html` HTML response, and browser-UI tests are gone.
  `GET /` now returns `404 Not Found`.
- The server-side HTTP/WebSocket interface is intentionally retained for future remote
  TUI/remote protocol clients: `serve --http <addr>` / `--listen`, `--token`,
  `DIPI_SERVE_TOKEN`, persisted `<socket>.token`, `/health`, RFC6455 `/ws`, token auth,
  and related integration tests remain. `dipi serve` is still UDS-first for local TUI
  thin clients.
- Supported interactive UI is now TUI only (+ CLI print/JSON/RPC modes). Earlier
  DECISIONS/PROGRESS entries describing the Web UI page/client are historical; the
  transport/protocol decisions remain valid. `export_html` session export remains a
  CLI/RPC session feature, not a browser UI.

- Session sidebar hit area: sidebar rows remain two-row slots (`title + blank separator`),
  but hit mapping covers both rows of each slot via `sidebar_session_hit_rows`, giving a
  2-row click target without overlapping the next session. `+ New session` is moved to
  sidebar line 2 with a blank line above it and line 3 blank below it, matching inter-
  session spacing; small sidebars fall back to the compact layout.

- Thinking body dot: expanded thinking uses `NESTED_THINKING_PREFIX = "      · "` only
  on the first rendered line so the same-color dot sits in the child-fold icon column
  (`◌`/`⌘`/`↳`) and thinking text starts in the label/name column (`Thinking`/`bash`).
  Subsequent and wrapped rows use `NESTED_THINKING_CONTINUATION = "        "` and no
  dot. Every thinking body row records 8-column `copy_prefix_width` so clean copy strips
  UI decoration but preserves content indentation. Command/MCP output lines remain plain
  10-space text without a bar.

- Session-switch status restore: persisted `StopReason::ToolUse` assistant messages are
  marked streaming in `load_history` only when their tool calls lack persisted
  `ToolResult`s. If every call is completed, the phase stays settled and only the
  top-level `Waiting for model …` placeholder renders; additionally, the placeholder is
  suppressed when the latest assistant is already streaming so `Calling command …` and
  `Waiting for model …` never appear simultaneously.
- Sidebar spinner animation uses a full-cycle 10-frame Braille generator
  (`⠋/⠙/⠹/⠸/⠼/⠴/⠦/⠧/⠇/⠏`); the main loop ticks at 40ms whenever the current or any sidebar
  session is streaming, advancing one glyph every 4 ticks (160ms).

- Sidebar session hover feedback: `hover_sidebar_row` records the terminal row under the
  pointer only when it belongs to `session_hit_rows` and is not claimed by divider hover.
  Render checks both rows of each session slot against that hovered row and applies
  `48;5;238` background styling (combined with reverse/bold for current/unread). This
  makes the enlarged two-row click target discoverable without affecting click mapping
  or the draggable divider hit zones.

- Activity status indicator follows opencode's Knight Rider scanner rather than
  fractional block glyphs: width 8 with no spaces (`■` active / `⬝` inactive), 40ms
  frames, bidirectional 8-forward + 9-hold-end + 7-backward + 30-hold-start cycle, and
  a 6-step warm trail mapped to ANSI-256 colors. Activity lines carry
  `activity_indicator` metadata so the scanner is generated at render time with
  `to_ansi_with_frame` instead of invalidating transcript caches; `animation_frame`
  drives the 40ms scanner while existing header/sidebar spinners derive their 80ms
  frame as `animation_frame / 2`.

- Activity status alignment: `activity_status_marker()` places the status icon at
  column 2 and reserves text to column 6, so footer/activity lines keep a visible gap
  from the left sidebar border and from the status label (3 spaces after a 1-column
  icon, 2 after a 2-column emoji-like icon). Scanner blocks follow one space after the
  label.

- Sidebar status markers are right-aligned as a group rather than following the
  session title: reserve `SIDEBAR_RIGHT_PADDING = 2` columns before the sidebar divider
  (shrink adaptively to 1/0 on narrow widths) and `SIDEBAR_FLAG_GAP = 1` column
  between the truncated title and the `⠋`/`•` group. The left `●`/`○` current-session
  marker and title remain left-aligned, while the title truncation budget is computed
  from the available width minus prefix, status group, and right padding so the icons
  stay pinned near the right edge for both short and long titles.

- Activity status spacing refined: keep the 2-column inset from the sidebar border,
  then a single standard space after the icon instead of a fixed column-6 text anchor.
  This avoids both hugging the sidebar divider and an overly wide icon-to-label gap;
  multi-column icons (e.g. `⏳`) naturally place their label one cell further right than
  single-column icons (`◌`).

- Client-local TUI state lives in the generic `<agent_dir>/tui-state.json` object
  (leaving room for future TUI-only fields) with unread persistence, not server
  state or session metadata: unread is a viewer-local fact and server/session JSONL
  must remain reproducible objective state. Store per-session `seenMessages` and
  `unread` keyed by `id:`/`path:`; seed sidebar unread/seen maps on startup, advance the
  seen cursor only for the current/viewed session, preserve non-current cursors, and
  baseline unknown sessions as read to match first-load semantics. Use atomic
  temp-file + rename and prune entries missing from the returned session list.

- Deleting the current session is orchestrated by the TUI before calling the existing
  `delete_session` RPC because `delete_session_file` intentionally refuses the active
  session file: after confirmation, abort streaming, refresh newest-first sessions,
  switch to the most recent non-current session (or `new_session` when none remain),
  load the fallback history, then delete the old path so serve can validate/remove the
  now-inactive entry and prune its live hub state. The confirmation modal defaults to
  `Cancel` to prevent accidental Enter deletion; `/delete <target>` remains a direct
  explicit deletion path.

- Streaming display is centralized in sidebar session rows (plus the transcript activity
  footer); the header no longer renders a streaming/idle status or spinner. Sidebar
  streaming spinner uses the full-cycle Braille glyph sequence
  (`⠋/⠙/⠹/⠸/⠼/⠴/⠦/⠧/⠇/⠏`) at the 160ms-per-glyph cadence, and its foreground is
  overridden at render time with the footer scanner's
  active amber (`ACTIVITY_TRAIL_STYLES[0]`) while preserving the base row style,
  right alignment, padding, and unread marker.

- While streaming, `Enter` maps to `PromptDelivery::Steer`
  (`streamingBehavior: "steer"`) and `Alt+Enter` maps to `PromptDelivery::Queue`
  (`streamingBehavior: "followUp"` to preserve dipi/RPC compatibility); idle both map to
  normal prompt submission. User-facing TUI terminology is `queue` (no `follow-up`
  strings); pending counts render as `Pending: N steer · M queue`, and streaming footer
  hints show `Enter steer · Alt+Enter queue`.

- Sidebar spinner coloring must account for SGR reverse video: current rows use
  `REVERSE` / reverse hover styles, so applying foreground `38;5;226` swaps into a
  yellow background with dark dots. `sidebar_spinner_style()` detects those styles
  and uses background `48;5;172` (footer trail amber) instead, yielding amber dots on
  the reversed row background; normal rows keep foreground `38;5;226`.

- Thinking copy must distinguish terminal soft wraps from source newlines: rendered
  thinking rows within one source line carry `copy_join_previous`, and selection
  extraction concatenates those rows directly (no inserted `\n`), while rows starting a
  source line/paragraph get normal newline separation. Exact `copy_content_ends` values
  let extraction cap at real content width so frame padding is not copied and actual
  trailing spaces at wrap boundaries are preserved.

- Phase summaries omit zero-valued categories (preserving fixed order among present
  groups, with tokens always last). This prevents a later thinking-only phase from
  displaying `✎ 0 files modified` after an earlier phase actually modified files; the
  only zero fallback is an in-flight file tool call with no other statistics, which
  shows `0 files modified` until its result resolves the count.

- TLS/static builds use `rustls + ring` via reqwest's `rustls-no-provider` feature
  rather than `native-tls`/OpenSSL, following `mcp-gateway`: `dipi-ai` installs the
  process-wide ring `CryptoProvider` once (`install_crypto_provider()`) before any
  reqwest client is created (model streaming, MCP HTTP transport, CLI startup).
  Linux production binaries are built for `x86_64-unknown-linux-musl` with release
  `lto = "thin"`, `codegen-units = 1`, and symbol stripping, yielding a fully static
  `static-pie` binary that does not depend on system OpenSSL/libc.

- Default agent data moves to `~/.dipi` (not `~/.dipi/agent`) so dipi is independent
  from dipi's own config; `DIPI_AGENT_DIR`/`--agent-dir` remain overrides.
  Long-lived API keys should not be written as plaintext in `auth.json`/
  `models.json`; provider `apiKey` already supports `!command` and `$VAR`, so config
  can call `systemd-creds decrypt --user` on an encrypted credential file while the
  ciphertext stays in `~/.dipi` mode 0600.

- Session storage remains per-cwd on disk (`sessions/--encoded-cwd--/`) for
  compatibility, but all discovery/resume/list paths scan the whole
  `<agent_dir>/sessions` tree recursively. The interactive TUI opens unselected
  instead of auto-creating or auto-resuming a session: it sends `init_client` with
  launch options/cwd so serve keeps `entry=None` and supports pre-attach
  `list_sessions`/`new_session`/`switch_session`; the same TUI layout renders a
  centered title with session shortcuts while the editor ignores input until a
  session is chosen. This avoids empty-session cleanup rules and keeps new-session
  cwd equal to the launch directory while existing sessions retain their persisted
  cwd. Once created, new/empty sessions persist their JSONL header immediately.
  Unnamed empty sessions are labeled from their creation timestamp
  (`Session MM-DD HH:MM:SS`) because UUIDv7 id prefixes share the timestamp high bits
  for ~65s and looked like identical hashes for new sessions; used sessions still
  prefer the first user message as their sidebar title.

- Sidebar spacing adds one blank row above the `Sessions` heading for visual
  breathing room; `+ New session` and session item/slot hit rows remain shifted
  consistently with the rendered lines.

- The transcript scrollbar occupies a reserved 1-column gutter inside the main
  content area rather than overlaying the last text column or the right border:
  reserving the column keeps wrapping stable when content crosses the viewport
  height and prevents the thumb from hiding characters, while keeping the existing
  draggable right `│` divider and the reserved right panel separate. Thumb size and
  position are derived purely from rendered line count, viewport height, and pinned
  top; pointer drags map track rows back to the top offset with a preserved grab
  offset, and reaching the bottom restores follow-bottom mode. Scrollbar state stays
  transient/client-local (no layout/state persistence) because it reflects the live
  transcript viewport, and main-pane selection excludes the gutter so copy never
  includes scrollbar glyphs.

- Input footer and activity status placement: the metadata/status footer is part of
  the input box (below the editor, above the fixed key-hints footer), with left group
  `cwd | status` and right group `model | thinking: <level> | context`; wide layouts
  use one justified line with a flexible middle gap, and narrow layouts fall back to
  two lines with the priority compression order (model truncation, compact context,
  compact thinking, cwd tail with leading ellipsis, then status label truncation while
  preserving its real icon; the scanner is dropped only at extreme widths). Row count
  is decided with the widest active status so it stays stable across status changes.
  Activity stays icon + English label (never icon-only) with real pictorial emoji
  icons (`💤` Idle, `⏳` Waiting, `🤔` Thinking, `💬` Generating, `💻`/`🔌`/`📝`/`⚙`
  for Calling command/MCP/file edit/tool, with no separate executing arrows/states) and
  remains visible while scrolling. Model display prefers a configured name and falls
  back to `provider/id` when the
  name is absent/equal to the id. The transcript no longer emits activity lines, so
  status transitions do not change transcript height or scroll position.
  Visual polish: the input footer gets symmetric 1-cell left/right padding inside the
  borders (fit/compression uses `main_w - 2`) and a permanent blank gap row below it
  before the key-hints footer, plus a dark background band (`48;5;236`) with
  field-specific colors (cwd cyan, active status amber, idle slate, model lavender,
  thinking orange, separators dark blue, context teal/amber/red by 70%/90% usage
  thresholds). Layout calculations (transcript viewport, scrollbar, editor resize)
  reserve both the input-footer rows and the gap row.
- Header became branding-only (` dipi <version>`) and all transient UI feedback moved
  into a floating Notification Center overlay at the top-right. It is rendered into the
  frame after all normal content (covering underlying bars/right panel) without
  changing layout, scroll, or mouse hit boxes. Notifications are right-aligned gray
  pills (`48;5;236`) sized to their text with colored 1-cell rectangles on both sides
  and 1 blank row between; newest is inserted at the top (older notifications shift
  downward) and removals compact upward. Keys (copied/status) dedupe and move to the
  top; timeouts are copied 3s, layout/action/status info 4s, errors 6s; hover/drag
  divider and scrollbar events still drive dragging and glyph/highlight feedback but
  no longer create hover hint notifications (the Hint notification level/style was
  removed); status message classification maps failed/error/invalid/cannot to red
  6s, pending/confirm/waiting to amber 4s, otherwise lavender 4s. Attachment count
  messages were removed; copied confirmation is English (`Copied selected content`).
  Main loop expiration waits on the earliest notification deadline.

- Queue delivery modes (`steeringMode`, `followUpMode`) are global settings in
  `<agent_dir>/settings.json` rather than per-session persisted state or CLI flags:
  each accepts `"one-at-a-time"` (default) or `"all"`, is validated at settings load
  with an invalid-value diagnostic falling back to the default, and seeds
  `AgentSession` at construction for every CLI/RPC/TUI/serve session. The existing
  `set_steering_mode`/`set_follow_up_mode` RPC commands remain live per-session
  overrides, and `get_state` exposes the effective values.

- Pending steer/queue prompts are surfaced as compact orange strips between the
  scrollable transcript and the input separator rather than only as a count in a
  notification. Their wrapped line rows are reserved in layout (so transcript viewport
  shrinks and content moves up), oldest strips stay above and new submissions append at
  the bottom, up to 5 total; a 6th submission while streaming is rejected locally with an
  error notification and editor kept. Each strip has `steer `/`queue ` type label and a
  clickable right-side `[✕]` button; cancellation uses a new `cancel_queue_item` RPC
  carrying kind+text/string match (the existing clear_queue only clears all, and index
  cancellation would race queue draining). Queue ordering is reconciled from QueueUpdate
  by preserving known items in local order and appending newly arrived unmatched items
  after old ones; the old Pending count notification is removed.

- Final UI polish batch: input separator hit zone reduced to the exact separator row
  (no +/-1 row), restoring selection of the first editor line and cancellation of the
  bottom pending prompt; sidebar streaming Braille spinner slowed to 160ms per glyph
  (4 x 40ms per glyph, full 10-glyph circle) while the input-footer scanner stays 40ms; removed the blank gap row
  between input footer and key-hints footer (INPUT_FOOTER_BOTTOM_GAP=0); fold
  expand/collapse clicks and Ctrl+O no longer emit status/notification messages while
  retaining fold override/event behavior; thinking strength in the input footer shows
  only the value (`high`) without the `thinking:` prefix.

- Input/selection interaction cleanup: removed the idle `Esc` clear-input shortcut so
  accidental repeated `Esc` cannot lead to an abort (streaming `Esc`/`Ctrl+C` still
  aborts, modal/autocomplete `Esc` still closes; idle footer omits `Esc abort`).
  Mouse drag selection inside the input editor now maps across wrapped visual rows to
  contiguous editor character ranges, strips editor prefixes/padding and joins
  soft-wrapped rows on copy exactly like thinking blocks (preserving real trailing
  spaces and logical newlines), uses the full bordered width for editor rows (no
  transcript scrollbar gutter exclusion), and lets `Backspace`/`Delete` remove the
  complete selected input range in one operation.

- Input editor mouse cursor placement: plain clicks on rendered editor rows move the
  editor cursor to the clicked character boundary using the same visual-row geometry
  as selection copy/delete. Prefix clicks map to the visual slice start, padding maps
  to the slice end, wrapped continuation rows map into their logical line offset, and
  double-width CJK characters treat the left cell as before and the right cell as
  after; clicks outside the bordered main content are ignored.

- Input footer vertical spacing tuned back to one permanent blank gap row above the
  bottom key-hints footer (`INPUT_FOOTER_BOTTOM_GAP = 1`) so the input footer sits
  slightly higher instead of touching the footer; spacing remains hardcoded (not a
  configuration option) and the gap still counts in input-block/transcript height.

- Unified TUI state files: layout preferences (`sidebarWidth`, `rightWidth`,
  `inputRows`) now live in the `layout` object of `<agent_dir>/tui-state.json` alongside
  `sessions` unread/seen state, superseding the earlier separate layout file.
  The old separate layout file is no longer read or migrated (only `tui-state.json` is
  authoritative), preserving existing
  session state) before atomically saving the unified file and removing the legacy
  file; if the unified state already carries layout prefs those win and the stale
  legacy file is removed. Resize commits and exit save the unified state atomically.

- Provider/network fault tolerance: `ProviderError` now carries retryability and
  `Retry-After` explicitly; reqwest errors are normalized with their source chain and
  classified retryable unless builder/redirect errors, and the retry flag/delay are
  preserved transiently on `AssistantMessage` (serde-skipped) so the agent loop no
  longer relies only on message substring guesses. Transport phrases like
  `error sending request for url (...)` and `Stream read error` are retryable, as are
  HTTP 408/409/425/429/5xx, timeouts, stream/JSON truncation, and overflow compaction
  requests. Compaction summarization uses the same exponential backoff and emits the
  existing summarization retry events; MCP HTTP body/SSE read failures retry within its
  3-attempt loop.

- Workspace checkpoints (planned, not implemented): follow
  `docs/design_workspace_checkpoints.md` and implement phase 2 directly (workspace-level
  baseline + scan + diff + per-file/all Keep/Revert) without phase-1 tool-level
  snapshots, CoW/overlay/VM sandboxes, or external `git`. Storage is a per-session
  pure-Rust content-addressed snapshot store under `<agent_dir>/checkpoints/`, with
  hardcoded exclude directories/size limits, per-root baselines following session
  cwd changes, token-based conflict detection, and RPC commands shared by embedded
  mode, TUI, and `dipi serve`.

- TUI file-edit fold blocks: `write`/`edit` tool calls/results now get dedicated
  per-call collapsible child folds inside expanded phase details, collapsed by default
  and toggled through the same `tool_overrides`/`tool_fold_lines`/stable-key
  infrastructure as command/MCP folds. Collapsed and expanded rows both show
  `    ▸/▾ ✎ Write file <path> [writing]` or `Edit file <path> [editing]` while
  generating/running; completed rows use `✓ [done (duration)]` (historical results
  `[done]`), `✗ [error]`, or `⊘ [cancelled]` with matching status colors. Expanded
  bodies reuse the existing generic call/output/result renderer unchanged so streaming
  content stays identical to prior behavior.

- Documentation backfill audit (read-only review of earlier commit diffs; no runtime
  changes): earlier docs recorded feature headlines but omitted several concrete
  constraints that are already enforced in code/tests. Captured them in AGENTS/README:
  provider timeout precedence and default 300s SSE/send timeout, generated identity/
  routing/session-affinity headers and case-insensitive caller override precedence,
  thinking-level map hiding/Xhigh-Max gating and default thinking budgets; compaction
  reserve/keep/threshold defaults (16384/20000/90), model-override precedence,
  trigger math, summary request timeout/max-token/tool restrictions, checkpoint file
  operation carrying, concurrency guard and stale-usage rule; `ask_user` 8-option
  cap, single pending question, answer/cancel/id validation and default toolset;
  modified-path normalization including `.`/`..` and the rule that pure text phases
  emit no fold/token summary; transcript follow pin/jump behavior and footer button;
  TUI layout breakpoint defaults, body-row-only divider hits, state migration conflict
  rule, 40-char title truncation, unread cursor rebaseline and 800ms live polling;
  input keybindings, autocomplete trigger/accept rules, slash aliases/arguments and
  10 MiB paste limit; built-in tool truncation/temp-file/shell/env/timeout limits,
  attachment MIME/10 MiB/512 KiB/binary rules, MCP naming/hash/output/log/stdio
  caps, serve HTTP 64 KiB header / 32 MiB WebSocket caps and session eviction env
  defaults, and RPC command coverage. Also noted the known local test-skip rule for
  `load_compat_fixture_session`. These are implementation facts, not new scope; future
  changes must treat AGENTS/README as normative and sync them in the same commit.

- Cross-platform TUI/serve (Linux, macOS, Windows) and `tui.json`:
  - Local IPC stays a byte-stream abstraction: Unix domain socket on Linux/macOS
    (existing paths/permissions) and a Windows named pipe derived deterministically
    from the logical `--socket`/`DIPI_SOCKET` path (`\\.\pipe\dipi-serve-<hash>`,
    or a literal pipe path used directly). This avoids loopback TCP port conflicts and
    keeps the existing JSONL protocol/permissions model; `server` and TUI backend are
    now generic over `AsyncRead + AsyncWrite`, with OS-specific types isolated in
    `local_ipc`. Both modules compile on all platforms.
  - Remote TUI (`--host`) reuses the existing `dipi serve --http` WebSocket endpoint
    rather than adding a second protocol. The client performs a minimal RFC6455
    handshake + text-framed JSONL over `ws://`/`wss://` (mapping `http://`/`https://`),
    sends `Authorization: Bearer <token>`, validates the accept key, handles
    fragmentation/ping/close, and uses `rustls` + `rustls-platform-verifier` (ring
    provider, already in the dependency graph; no aws-lc/OpenSSL/tungstenite added).
    Bare `host:port` defaults to `ws://` port 8765; path defaults to `/ws`.
  - `tui.json` is user-editable TUI config under the resolved agent dir; `settings.json`
    remains serve/agent config, and auto-written runtime state (layout/unread) stays in
    `tui-state.json` so hand-edited config is not mixed with ephemeral state. A missing
    `tui.json` is auto-created with defaults; malformed JSON warns and falls back.
    Fields: `autoStartServe` (default true), `autoStartServeWithHost` (default false),
    optional `host`, optional `token` (`$VAR`/`!command`; CLI/env take precedence).
  - Auto-start policy: without a remote host, the TUI spawns a detached `dipi serve`
    (Unix `setsid`, Windows detached/no-window flags, null stdio) when the local
    endpoint is not listening, waits up to 10s for readiness, and connects; concurrent
    starts rely on serve's already-running check. With `--host`/`tui.json` host, the
    remote endpoint is authoritative and no local serve starts unless
    `autoStartServeWithHost` is true (configurable as requested, following mature
    agent/CLI remote-endpoint semantics).
  - Windows TUI uses the same ANSI renderer and key/mouse semantics via Console VT raw
    mode: save/restore console modes, enable output VT processing and input VT
    processing, set output CP 65001, read `ReadConsoleW` UTF-16 (surrogate aware) with
    `WaitForSingleObject` timeouts, and size from `GetConsoleScreenBufferInfo`.
    Windows Terminal / Windows 10+ is recommended for full VT mouse/paste support;
    POSIX `termios`/`poll` remains on Linux/macOS.
  - Cross-platform tool/runtime helpers: Windows `BashTool` prefers Git Bash if
    present, else PowerShell/pwsh (`-NoProfile -Command`), else `cmd.exe` (`/C`);
    `powershell` tool is implemented on Windows (kept unavailable error on Unix);
    Windows shell children use `CREATE_NO_WINDOW` and timeout/abort uses
    `taskkill /PID /T /F`; config `!command` helpers use `cmd /C` on Windows; MCP stdio
    children use `CREATE_NO_WINDOW`; `~/`, `~/`, `~\\` and `HOME`/`USERPROFILE`/
    `HOMEDRIVE`+`HOMEPATH` are supported across core/tools/skills/MCP/TUI; TUI state
    writes have a Windows replace fallback and honor resolved `--agent-dir`.
  - Tests now use a platform local-IPC helper/generic split instead of raw Unix streams
    so all targets compile; Unix symlink tests remain `cfg(unix)`; integration tests add
    coverage for the remote WebSocket client (including wrong-token rejection) and the
    detached auto-start path. Linux verification includes Windows cross-compile check.


- 2026-12-29 brand/cleanup/MCP updates: the working tree uses dipi-only identity and
  configuration (`DIPI_AGENT_DIR`, `DIPI_SESSION_DIR`, `DIPI_TUI_ESC_TIMEOUT`,
  `DIPI_*` bash env vars, `.dipi/` project config, `dipi/` User-Agent, dipi
  OpenRouter/OpenCode/NVIDIA headers); legacy sessions still load read-only. MCP
  resources and MCP log/stderr-tail plumbing were removed; MCP prompts are fully
  supported (`/mcp`, `/mcp:<server>:<prompt>`, `prompts/list` cache, `get_state.mcpPrompts`,
  prompt catalog, `mcp_get_prompt` tool), server `instructions` are bounded/redacted
  in the system prompt, HTTP 404 session loss reinitializes once and retries, and MCP
  error/result safety remains (20 KiB truncation, redaction, control sanitization).
  Dead code/fields/flags (`--offline`, `--approve`, `--tui-mode`), unused MCP
  resources/log code, and duplicate helpers were removed; shared path/shell utilities
  live in `dipi_ai::util`; zero-residue checks run via `scripts/check_legacy_brand.sh`
  and `dipi-core/tests/legacy_brand.rs`.

- 2026-12-30 memory/leak audit: tool tail truncation must use owned buffers
  (never `Box::leak`), per-tool streaming preview caches must be cleared at tool
  end/settle, remote request pending maps must remove entries on send failure or
  future cancellation, and network/MCP line/fragment caps must be enforced during
  reading rather than after unbounded allocation. Residual bounded-input notes:
  WebSocket client channels remain unbounded for AsyncWrite compatibility and
  session history retains full JSONL entries while attached (idle session eviction
  bounds unauthenticated/abandoned sessions).

- 2026-12-30 transport/memory hardening: `WsStream` now uses bounded duplex pipes
  between the socket and protocol layers instead of unbounded channels, and
  `RemoteSession` uses a bounded outgoing queue with pending-request drop guards so
  slow peers apply backpressure without unbounded memory. Bash streaming preview
  reads only a bounded tail slice per chunk and drops dead `latest_result` clones;
  truncated bash/MCP temp outputs are pruned to the newest 64 files; MCP stdio
  lines and serve WebSocket fragments enforce caps during reading. Compaction now
  prunes the pre-retention `SessionManager` prefix from memory (disk JSONL remains
  authoritative and is lazily loaded for tree/fork/entries) and rebuilds the view
  model transcript from the projected post-compaction context carried in-process by
  `CompactionResult.context_messages` (serde-skipped), aligning live memory with the
  compacted working set.


## Built-in command catalog single source (2026-12-30)

- Built-in slash command metadata (name, description, usage, aliases, completable,
  help_visible) and the `/help` text moved to `dipi-core::commands` so the server, TUI,
  and non-Rust clients can share one definition without a core->client dependency.
  `dipi-client::presentation::command_list` re-exports the completion list and
  `help_text()`; TUI `/help` now prints the shared text.
- `get_commands` prepends built-in entries (`source: "builtin"`, `aliases`,
  `completable`) and adds `helpText` to its response. Existing clients ignore unknown
  fields; the TUI keeps its local completion fallback and dedupes by value (old serve +
  new TUI and new serve + old TUI both remain complete). Dispatch-only commands
  (`/copy`, `/find`, `/find-next`, `/find-prev`) and aliases (`/rename`, `/file`,
  `/exit`) are recorded in the catalog (hidden/non-completable) so the prior
  three-way divergence between completion, dispatch, and `/help` is gone.


## Server-side prompt payload validation (2026-12-30)

- Attachment limits were enforced only in clients (`presentation::attachments`
  `load_attachment` + TUI `validate_prompt_payload_size`); the server accepted any
  image base64 up to the 32 MiB WebSocket frame cap, and embedded/UDS paths had no cap.
- Added shared `presentation::attachments::{max_image_base64_len, base64_decoded_len,
  validate_prompt_images, estimate_prompt_frame_bytes, validate_prompt_payload}` and
  call `validate_prompt_payload` in `modes::dispatch_command` for `prompt`, `steer`, and
  `follow_up` before `parse_images`/submit, covering WS/UDS serve, embedded backend, and
  RPC mode. Limits unchanged (10 MiB raw image, 32 MiB - 64 KiB estimated frame); text
  attachments remain client-side truncation (512 KiB) and are not re-checked on the
  server because `message` cannot distinguish truncated attachment text from a long
  prompt. Error wording: `Image attachment is too large (...)` (server has no client
  filename); TUI keeps its richer client-side message with the filename.


## Browser session auth for the HTTP listener (2A, 2026-12-30)

- Browsers cannot set `Authorization` on `WebSocket` connections and the static Web
  UI is served by nginx, so `dipi serve --http` gains a minimal token→cookie exchange
  (new module `crates/dipi-cli/src/web_auth.rs`, wired in `server.rs`):
  `POST /auth/login`, `GET /auth/session`, `POST /auth/logout`, and `/ws` also accepts
  the `dipi_session` cookie.
- Tickets are 32 random bytes (hex), stored in memory only (serve restart invalidates
  all browser sessions), table capped at 1024 entries with oldest-eviction, and expire
  after 12 hours of inactivity with sliding renewal (validated requests touch
  `last_seen`; `/auth/session` re-issues the cookie's Max-Age). Token comparison is
  constant-time.
- Cookie: `dipi_session=<ticket>; HttpOnly; Secure; SameSite=Strict; Path=/;
  Max-Age=43200`. `/auth/logout` always clears the cookie (`Max-Age=0`) and revokes
  the ticket if present.
- Unchanged: Bearer and `?token=` remain accepted (Windows remote TUI unaffected),
  UDS serves keep their own auth, `/health` stays unauthenticated, other paths still
  404/405, and serve does not host static files. Request parsing now keeps bytes read
  past the header terminator and reads bodies up to 8 KiB only for `/auth/login`
  (oversized bodies get `400`).


## Web `/attach` server-path loader RPC (2026-12-30)

- The Web UI's `/attach <path>` resolves server paths (session cwd) and needs
  images/outside-cwd text, which `read_file` cannot provide (it rejects binaries,
  paths outside cwd, and limits to 512 KiB text). Added `read_attachment {path}`
  to `modes::dispatch_command`, backed by `read_attachment_payload(cwd, path)`
  which reuses `presentation::attachments::load_attachment` (same 10 MiB image
  limit, 512 KiB text truncation, binary/directory/missing errors verbatim) and
  returns `{kind:"image", name, mimeType, data, size}` or
  `{kind:"text", name, content, size, truncated}`.
- Browser-local files still load entirely client-side (File API) with the same
  limits; `read_file` remains unchanged for workspace browsing.

- 2026-12-30 follow-up round: adopted four upstream web-fix patches (command catalog
  single source, server prompt payload validation, browser HttpOnly cookie auth,
  `read_attachment` RPC) preserving protocol compatibility. Windows color detection
  now keys off `WT_SESSION`/`WT_PROFILE_ID` (TrueColor) vs other Windows consoles
  (Ansi256) instead of falling back to Ansi16 when TERM/COLORTERM are unset. The
  jump-to-bottom control is a floating 3-column `[↓]` button inside the transcript
  corner instead of a border glyph, with reserved padding and a rectangular hit box.
  Skill slash commands use the bare skill name (`/name [args]`, completion label
  `name [skill]`) with built-in/template precedence; `/skill:<name>` is removed.
  Delete confirmation uses side-by-side buttons (Cancel default, red Delete, direct
  mouse activation). TUI reconnection is automatic with capped exponential backoff
  (1s..10s cap, local autoStartServe support, drafts preserved). Bash output capture
  uses a polled temp file instead of inherited pipes to eliminate pipe-EOF hangs from
  background children. Selection copy strips code-block decoration/prefix and adds
  `/copy selection raw` via line-level source mapping (mixed fallback to screen text;
  character-level mapping intentionally not implemented). Server transport enforces
  a symmetric 32 MiB frame cap, streams chunked snapshots, paginates `get_messages`,
  dispatches long/read-only RPCs concurrently while keeping control commands
  immediate, makes `abort` return immediately, and replaces silent response drops
  with async bounded sends. Meta-only view patches skip full transcript rebuilds to
  reduce waiting-for-model stalls.

- 2026-12-30 skill/template collision precedence: built-in slash commands keep top
  precedence, skills win over prompt templates with the same name, and
  `commands_json` emits skills first so completion shows `name [skill]` and raw
  `/name` resolves to the skill body. This matches dual-installed bundles (for
  example ponytail ships both `skills/` and `prompts/`) while preventing built-ins
  from being shadowed.

- 2026-12-30 06a completion: per-connection outbound queues use separate prioritized
  byte budgets rather than only frame counts, preserving bounded memory while never
  silently dropping RPC responses (bulk view frames degrade/resync; high frames time
  out and close). Control commands bypass an ordered normal dispatcher so slow
  attachment/mutation work cannot head-of-line block cancellation/answers; long
  read-only RPCs are bounded by per-connection/global worker pools. Compaction and
  abort are start/signal-and-return operations across serve and RPC modes, with
  completion/cancellation observed through events/liveState. Session handshake
  responses no longer duplicate full message history; clients read streamed snapshots
  or paged `get_messages`. Connection-scoped work is cancelable on disconnect while
  accepted session work continues, matching detached shared-serve semantics.

- 2026-12-31 icon symmetry: the pixel `pd` monogram places `p` upper-left and its
  180-degree rotation `d` lower-right, with the two dots below `p`'s stroke and above
  `d`'s stroke respectively, so the whole tile is centrally symmetric while keeping
  the existing palette (yellow `p`, cyan `d`, green/orange dots).

- 2026-12-31 compaction status isolation: compaction runs independently per
  `AgentSession` (separate `is_compacting`/cancel tokens), so concurrent compactions
  across sessions are supported; the TUI filters async `state`/`compaction` RPC
  responses by `sessionId` because a delayed response from a session switched away
  from must never mutate the newly attached session's transcript/status.

## Cross-session control, durable inbox, and serve v2 (2026-12-31)

- Serve protocol v2 is purely explicit-target `session_*`; no legacy attach/current-session
  compatibility layer is kept. TUI/remote TUI/server ship in lockstep. Connection state is
  only launch options/cwd plus an optional `viewed_session_id` for snapshot/patch
  subscription (`session_view_subscribe`); commands never fall back to it. Embedded
  `-p`/`--mode json/rpc` retains its separate single-session command path.
- Split into `dipi-session-api` (serde/tokio/async-trait-only DTOs, errors, policy,
  `SessionControl` trait) and `dipi-hub` (registry/leases, ControlStore, managers,
  recovery, event broadcaster, transport-neutral v2 RPC dispatch, default AgentSession
  runtime adapter; no dependency on dipi-cli). `dipi-cli` is thin transport/auth/TUI
  adapter; `runtime.rs` delegates setup to `dipi-hub::runtime`.
- Cross-session channels are orthogonal: sync control/query RPC; durable async
  `session_request`/`session_reply`/groups; durable async `session_watch`; sync
  multi-target `session_wait`; on-demand short sync `session_ask`; unified durable
  inbox/outbox notifications with `notify:auto|follow_up|steer|none`. Per target only one
  active request at a time, FIFO queued, atomic idle dispatch (`try_start_if_idle`),
  automatic capture of final assistant text unless explicit `session_reply` wins, and
  all/any/quorum group aggregation (multi default continue, single failure semantics,
  fail_fast option).
- Watch/wait share conditions (`idle`, `settled`, `compaction_done`,
  `revision_changed`, `question_pending`), registration baselines (post-baseline error/
  abort sequences only), all/any/quorum aggregation, single fail_fast/multi continue
  default, user abort as `targetAborted`, periodic health polling (default 2s) plus
  event wakeups, and target leases to prevent TTL prune. Watch is one-shot and does not
  persist when already satisfied; notify:none writes durable inbox/result without wake.
  `session_wait` is explicit synchronous wait (tool enabled but default-off); caller
  timeout/cancel never cancels targets. `session_ask` requires target live+idle atomic
  dispatch and cancels only its internal request on timeout/cancel without aborting the
  target or producing later background wakeups.
- Durable state: `<agent_dir>/session-control/` with owner-private Unix modes, PID lock
  with dead/zombie stale-owner reclamation, atomic temp+fsync+rename JSON snapshot,
  corrupt-file quarantine, version check, dedup/idempotency ledger, TTL/capacity GC.
  Persist before accepted/ack/wake; storage errors roll back and return `storage_error`.
  Restart recovery fails already-dispatched active requests with `server_restarted`
  replies, requeues active-not-dispatched/queued requests, reevaluates/ensures watch
  targets, reaggregates groups, and replays inbox/outbox with stable-id marker dedup
  (`[dipi inbox <id>]` so owner wakes are effectively exactly-once). Offline owners keep
  inbox entries without background model turns. Graceful shutdown/SIGTERM releases lock.
- Agent safety defaults: all `session_*` tools registered but default-disabled; explicit
  `defaultTools` wildcard/exact or `--tools` enables. `settings.json` `sessionControl`
  camelCase policy gates Agent actor (`enabled:false` deny, `allowedActions`,
  `allowedTargets` with `*`/id/`cwd:<prefix>`, quotas/limits); User RPC not restricted
  by agent policy but User `session_reply` forbidden. Source headers + optional persisted
  `source` metadata remain user-level content; sync chain/depth and async callback_hops
  reject loops; Agent self-target mutating calls rejected; embedded session tool returns
  explicit unavailable error.
- Queue items: `QueuedPrompt` gains stable UUID id and structured `PromptOrigin`;
  `LiveState`/`QueueUpdate`/`ViewMeta` use structured `steeringItems`/`followUpItems`
  (no text duplicate fields) and cancel targets stable ids.
- Testability: integration tests speak legacy-style commands through a test-only
  translation layer to exercise production v2, while dedicated v2 tests bypass it; new
  integration coverage for v2 rejection of legacy routes, default tools off, request/
  reply (auto capture, explicit structured reply, group any, FIFO), watch timeout/abort/
  recovery and owner wake, wait all/partialFailure/timeout, ask completed/busy/timeout,
  notify:none inbox/ack, policy allow/deny, crash recovery and idempotent replay, PTY
  smoke with v2 TUI, Unix signal graceful shutdown.


## 2027-01-01 Session control audit hardening decisions

- Request ACL identity: keep reply-delivery `owner_session_id` separate from
  `requester_session_id` so an authenticated User may direct replies to an owner
  session without granting that owner Agent control over the request.
- Queue cancel wire naming: the RPC envelope owns top-level `id`, so queue item
  cancellation uses `queueId` (tools accept `queueId` or legacy `id`); queue clear
  returns bounded item objects rather than raw ids so callers can inspect/redact
  cleared prompts without unbounded payloads.
- Revision-change waits: `sinceMessageCount` is an explicit alternate change baseline;
  `revision_changed` satisfies when revision exceeds its baseline OR messageCount
  exceeds its explicit/captured baseline, consistently in watch registration/eval
  and synchronous wait loops.
- Ephemeral asks: synchronous `session_ask` requests are marked `ephemeral` in the
  durable store; restart recovery cancels them (and their group) instead of
  re-dispatching after the caller connection/worker is gone.
- ControlStore durability: mutations write compact JSON atomically and maintain a
  best-effort `state.backup.json`; startup quarantines corrupt primary and falls back
  to a valid backup (restoring the main snapshot), or starts clean if both are
  corrupt. Terminal request/group/watch/inbox/dedup records are retention/count
  bounded; Windows stale locks check process liveness via OpenProcess/exit code.
- TUI protocol discipline: production TUI code names explicit v2 commands directly
  (no legacy command translation layer); reconnect performs a single session open and
  subscribes using the returned canonical session id; failed create-subscription
  cleanup deletes the orphan session.
- Ack semantics: acking a not-yet-delivered inbox entry archives it with
  `delivery_status:"acked"`, and delivery re-checks current store state so it can
  never be auto-injected later.
- Prompt origin provenance: `ToolContext.tool_call_id` carries the active tool call;
  `Requester`/durable request records preserve it, and `PromptOrigin.source_tool_call_id`
  is populated for direct send, request, and ask prompts.

## 2027-01-01 Whole-repository audit hardening decisions

- Provider stream errors: an explicit OpenAI-compatible SSE `error` event is a
  provider failure, never a successful partial response; non-SSE/error body reads use
  the same timeout and cancellation as request sends.
- Compaction continuity: the compaction checkpoint stores the active `SystemMessage`
  so the next request in the same run keeps system instructions.
- Edit fuzzy matching maps normalized match offsets back to the original character
  span and applies the replacement in place; unrelated whitespace/typographic characters
  are never rewritten, and duplicate detection uses the same matching rule.
- Storage privacy: session directories are `0700` and session JSONL plus bash/MCP temp
  dumps are `0600` on Unix rather than relying on umask.
- Bounded I/O: `read` streams lines, `grep` scans line-by-line with a 1 MB cap, `@file`
  reuses attachment caps, and session metadata parsing streams JSONL/header-only lookups.
- Shutdown lifecycle: `shutdown` signals the Hub token; the serve accept loop stops,
  clears queues/aborts active turns and compaction with a bounded settle wait, releases
  ControlStore, removes the socket, and returns normally instead of `process::exit`.
- Session switching in embedded mode synchronizes the agent cwd and reloads project
  resources/MCP/selection for the opened session.
- Concurrency and scope: concurrent bash commands each have an independent abort token;
  TUI ignores stale stats/files/commands responses from another session; `--tools`
  MCP selection modifiers only affect MCP tools; `--models` filters the registry and
  unknown long flags are errors.
- Shared provider HTTP client (`OnceLock<reqwest::Client>`) reuses connection pools/TLS
  sessions; `anyhow` was removed because it was only a `Result` alias.

## 2027-01-01 Second whole-repository audit decisions

- Compaction start reserves `is_compacting` before waiting for the active turn to stop, so its wait loop checks only `is_streaming` (and `abort()` remains the general wait for both streaming and compaction).
- Session-file validation is centralized in `dipi_session::validate_session_file_path`; the hub delete/rename RPC and embedded `modes` helpers share it, rejecting arbitrary files, symlink escapes, non-JSONL files, and files without a dipi session header.
- Attachment RPC reads use the session workspace as a security boundary; missing-file/error strings remain the shared attachment error messages while existing outside paths are rejected after canonicalization.
- Bash output uses a bounded rolling tail (true counts maintained incrementally) plus the live disk file for complete full output instead of a capped in-memory 16 MiB copy; `fullOutputPath` preserves the complete file.
- OpenAI-compatible/Responses usage follows the provider subset semantics: cached tokens are removed from input and billed only at the cache-read rate; totals still use provider `total_tokens` when supplied.
- Control request/watch quota and idempotency decisions move inside `mutate` because snapshot prechecks race under concurrent clients; concurrent duplicate idempotency returns the existing receipt.
- TUI background RPC tags now carry target session identity alongside command-specific context; stale responses are dropped rather than applied to the newly viewed session.
- Remote transport teardown is explicit: `RemoteSession` has a cancel token that wakes/ends both background tasks; `request()` rejects closed sessions; connect/handshake uses a 10s timeout.
- MCP client identity is cancel-aware and closeable through shared references (`close(&self)` uses a mutex-guarded child and kills the process group); manager reload/shutdown closes old clients; process-group drop cleanup is a fallback.
- Session full rewrites use `dipi_ai::util::write_private_file_atomic` (private temp file + fsync + rename, Windows replace fallback) matching ControlStore durability.


## 2027-01-01 Repository structure refactor (no legacy compatibility)

- Extracted session persistence/format/catalog/context/export out of `dipi-core`
  into workspace crate `dipi-session` (`types/store/catalog/context/export/paths`),
  keeping `SessionManager` as its facade; core/client/hub/cli/serve/tui import
  `dipi_session` directly (no `dipi_core::session` shim).
- Split `dipi-core/src/agent.rs` into `agent/{mod,types,state,queue,run,tools,
  compaction,view}` and `dipi-hub/src/{control,engine,rpc}` into domain modules:
  `SessionControl for Hub` now delegates to per-domain handlers, `engine` splits
  recovery/requests/watches/inbox/aggregation/cleanup, and `dispatch_rpc` routes
  command families to `rpc/{session,control,workspace}` handlers sharing
  `params.rs`.
- Moved the serve daemon into workspace crate `dipi-serve`
  (`options/outbox/connection/http/ws/lifecycle/web_auth`, `run_serve` public),
  and reduced `dipi-cli` to `main` + `doctor`; removed `dipi-cli` compatibility
  re-exports (`dipi_cli::tui`, `dipi_cli::server`, `dipi_cli::debug_log`, ...)
  and the `runtime.rs` wrapper per the no-compatibility direction.
- Split `dipi-client` modes into `modes/{print,json,rpc,workspace,response}` +
  `rpc_dispatch/{mod,prompt,session,state,tools,messages,workspace}` and
  `view_model` into `{types,snapshot,patch,reducer,events}` with reducer event
  families and RPC dispatch by command family. Split `dipi-tui` handlers into
  `app/{events,input,rpc}/` modules, transcript renderer into
  `phase/tool/thinking/prompt/entry`, and render pipeline into header/frame/
  overlays/sidebar helpers. Split `dipi-mcp/src/client.rs` and
  `dipi-skills/src/lib.rs` into internal domain modules (no new crates).
- Split test monoliths: `dipi-cli/tests/integration.rs` -> `tests/integration/`
  (`main/common/cli_modes/providers/sessions/tools/serve/serve_control/tui_pty`)
  and `dipi-tui/src/tests.rs` -> `src/tests/{mod,prelude,common,*domain*}.rs`,
  preserving all 68 integration and 136 TUI test names/assertions.
- Dependency direction: `dipi-cli -> dipi-serve -> dipi-hub -> dipi-core ->
  dipi-session -> dipi-ai`; `dipi-cli -> dipi-tui -> dipi-client/dipi-core`;
  `dipi-client -> dipi-session/dipi-core/dipi-ai`; no cycles.

## 2027-01-01 Third whole-repository audit decisions

- Wait/abort loops register and enable the `Notify` waiter before re-checking state, matching the existing compaction wait pattern so completion notifications cannot be lost.
- Destructive session lookup uses exact id/path matches or a uniquely matching prefix (both live and saved catalogs); ambiguity is an explicit error. Live files are still validated against canonical session roots before delete/rename.
- A tool batch with any non-read-only tool executes mutating calls sequentially in model order; read-only-only batches retain parallel execution.
- Persistence is the source of truth before in-memory mutation for model/thinking/session replacement; compaction-status write failures both log to stderr and emit a visible assistant error event.
- ControlStore stale locks are reclaimed by renaming the lock file to a unique quarantine name, re-checking the moved file, and removing it only if still stale; the acquired lock guard cleans up on all early returns.
- `write`/`edit` use a same-directory temp file + fsync + rename (Windows replace fallback) while preserving target permissions where possible; private session/token files keep owner-only helpers.
- Bash live output is streamed via bounded pipe readers to a distinct live temp file capped at 64 MiB with a marker; finalized files retain the separate `dipi-bash-` prefix so pruning never touches active files.
- SSE/MCP/remote-stream caps are hard limits that return structured errors (or stop at matching id for MCP SSE) instead of buffering unbounded data.
- `RemoteSession` defaults to a 300s request timeout with opt-out for intentionally long calls (`session_bash`, `session_wait`, `session_ask`, `session_send`); timeouts drop the pending entry.
- View delivery keeps a single queued delivery state; callback installation and frame delivery share that boundary to preserve snapshot-before-patch ordering even for reentrant delivery.
- WebSocket clients must mask frames and servers must not; upgrade requires `Upgrade: websocket`, `Connection: Upgrade`, and `Sec-WebSocket-Version: 13`, with 426 + advertised version for unsupported versions.

## 2027-01-01 Audit follow-up: system prompt refresh

- System prompt text is treated as derived state: a shared refresh rewrites every active system slot (plain system messages and compaction checkpoint `systemMessage`) after cwd/resource/MCP/model-state changes, rather than appending duplicate system messages.

## 2027-01-01 Fourth whole-repository audit follow-up decisions

- Tool batches refresh cwd per sequential call rather than snapshotting it once before the loop.
- System prompts are refreshed through one helper that rewrites both plain system message entries and compaction checkpoint `systemMessage` slots; callers persist once.
- Bash timeout/abort returns `Ok(ToolResult { is_error: true, .. })` with structured fields so callers keep exit/cancel/timeout/truncation metadata; `rendered_output` preserves the raw output while structured flags drive status.
- Compaction-triggered aborts skip queue draining in the run loop; a `resume_pending_after_compaction` helper claims streaming and runs preserved queued prompts after compaction.
- Attempt outcomes track whether the failed assistant message was already emitted (`finished`) so `abort_retry` persists once without duplicate events.
- Header-only auth is evaluated against the merged effective headers after provider/model header merge; `has_auth`/`is_available` also honor model-level auth headers.
- `RemoteSession` takes/takes the callback under the write lock after setting `closed`, while callback installation checks `closed` under the same lock and invokes immediately if already closed.
- OpenAI Responses tracks finalized tool indices in a set so repeated finalization is idempotent per event stream.

## 2027-01-02 Anthropic tool finalization

- Anthropic streaming state tracks finalized tool indices; `content_block_stop` marks a tool finalized and the end-of-stream sweep only fills in missing ends.

## 2027-01-02 Refusal/safety error messages

- Map provider refusal/safety finish reasons to `StopReason::Error` with a concrete message at the provider boundary, and defensively synthesize a generic error in the agent loop when an error stop carries no message.

## 2027-01-02 Overlapping edit uniqueness

- Exact edit uniqueness counts occurrences allowing overlaps (advancing one character after each match), matching the intent that `oldText` must identify exactly one region.

## 2027-01-02 Grep argument bounds

- `grep` clamps model-supplied `context` (max 100 lines) and `limit` (max 10,000) instead of trusting arbitrary numeric values.

## 2027-01-02 Linear tail truncation

- `truncate_tail` collects lines into a `VecDeque` with `push_front` so 2,000-line previews stay linear and cheap during streaming.

## 2027-01-02 Wait target deduplication

- `control_wait` deduplicates targets by session id before parsing quorum and evaluating conditions; duplicate quorum targets now return `invalid_argument` when the requested quorum exceeds the unique target count.

## 2027-01-02 Remote request deadline scope

- The per-request timeout wraps the whole send+response exchange, including `tx.send`, so slow/full outgoing queues fail within the requested deadline.

## 2027-01-02 Control lock publication

- Publish `control.lock` by writing/syncing a temp file containing the PID and then hard-linking it into place; `AlreadyExists` is the only contention result, preventing two serve processes from both reclaiming an empty lock.

## 2027-01-02 Branched session file publication

- Treat branching like `new_session`: persist the header/file before committing in-memory state; do not defer file creation until the first conversation message.

## 2027-01-02 Context-edit projection ownership

- `dipi-session` owns context-edit message replacement (`apply_context_edit` / `project_entry_messages`); compaction calls that helper instead of keeping a copy.

## 2027-01-02 Bounded line reader ownership

- Put byte-capped line reading in `dipi_ai::util` in sync and async forms; callers keep only their own cap constants and overflow policy.

## 2027-01-02 MCP definition lookup

- Build `McpManager::tool_definitions()` once per `build_tool_definitions` call and look up active tools in that list.

## 2027-01-02 Bash live output writer

- Pipe reader tasks update the in-memory preview and forward capped chunks to an async writer task; the writer closes the file before the live file is renamed to final full output.

## 2027-01-02 Pruned history preview cache

- Keep `pruned_last_assistant_text` in `SessionManager` during history pruning; live preview lookup walks in-memory entries and falls back to that cache without disk access.

## 2027-01-02 No-op mutation elision

- `ControlStore::mutate` still clones/validates the candidate but only persists when the candidate differs from current state (`StoreState` and records derive `PartialEq`).

## 2027-01-02 Control loop read paths

- Add `ControlStore::with_state` for targeted reads; request/inbox/watch loops clone only active/pending records. `live_summary` uses `get_state` + cached last assistant text + queue counts/question flag instead of `get_messages_and_live_state`. Watch background polls run at `watch_poll_interval_ms` while event notifications still trigger immediate evaluation.

## 2027-01-02 Group cancellation semantics

- Single-request cancellation triggers `aggregate_group_in_state`; aggregation tracks cancelled separately from errors but treats both as non-success (all mode: partialFailure/cancelled/failed; quorum reaches completed only with no unsuccessful members).

## 2027-01-02 Queued prompt continuation on error

- Unify aborted and failed error settlements: when not compacting, drain the continuation queue and continue the same run with a fresh cancel token and cleared result error; otherwise finish with the error.

## 2027-01-02 Per-request run summary correlation

- Capture the initial prompt's `origin.request_id` at run start, attach it to `LastRunSummary`, and store request-tagged summaries in a bounded 64-entry queue consumed by `take_request_summary(request_id)`.

## 2027-01-02 Separate abort slots

- `abort_slot` owns the turn cancel token and `compaction_abort_slot` owns compaction; scope-specific signals cancel only their slot and `signal_abort` cancels both. Automatic compaction awaits no longer overwrite the turn slot, and the run loop checks cancellation immediately after auto-compaction.

## 2027-01-02 Fifth whole-repository audit scope

- Treat explicit structured flags (provider `retryable`/`retry_after_ms`, provider stop reasons, policy actions) as authoritative instead of re-deriving them from strings; bound untrusted tool/provider/config inputs (grep/find/ls limits, session JSONL lines, session-id scans, path normalization, thinking budgets); keep session replacement, queue limits, watch inbox durability, request slot/group aggregation, and MCP shutdown state consistent across live/restarted sessions. All 20 findings will be fixed one per commit with regression tests and synced docs.

## 2027-01-02 Structured provider retry flag

- Agent auto-retry now trusts `AssistantMessage.retryable` only; message-text heuristics are not allowed to re-enable retries for permanent provider errors.

## 2027-01-02 Structured compaction failures

- `generate_summary` returns a structured `SummarizationError` preserving `retryable`/`retry_after_ms`; `compaction_retry_delay_ms` centralizes backoff plus capped `Retry-After` delay for compaction retries.

## 2027-01-02 OpenAI Responses stop mapping

- Share `map_stop_reason`/`apply_stop_reason` across streaming and non-streaming Responses paths so incomplete/failed status, block reasons, and provider error text produce the same typed stop reason and message.

## 2027-01-02 Anthropic non-streaming thinking

- Reuse the existing `thinking_delta`/`signature_delta` handlers for non-streaming Anthropic JSON content blocks so both transport paths produce identical thinking content.

## 2027-01-02 Thinking budget clamping

- Pass configured thinking budgets into compaction summary requests; Anthropic computes `budget_tokens` clamped to `min(requested, max_tokens-1)` (minimum 1024) and disables thinking when `max_tokens <= 1024`, keeping `max_tokens` within `model.max_tokens`.

## 2027-01-02 Responses session affinity

- Align OpenAI Responses affinity header behavior with OpenAI-compatible requests: OpenRouter sends `x-session-id`, explicit compat enables `session-id`/`x-client-request-id`, and non-OpenRouter defaults send none.

## 2027-01-02 Error-body abort propagation

- Retain the aborted error from `read_response_text` on non-success responses; only timeout/read failures fall back to an empty error snippet while preserving the HTTP status classification.

## 2027-01-02 Fuzzy edit overlap detection

- Reuse the overlapping match counter for normalized fuzzy content; non-overlapping `str::matches` could accept ambiguous edits.

## 2027-01-02 Grep EOF handling

- Treat `read_capped_line` `None` as EOF directly; the unterminated final line is already processed in the `Some(had_newline=false)` iteration.

## 2027-01-02 Find/ls limit clamp

- Share a 10,000 cap for model-supplied `find`/`ls` limits; defaults remain 1000/500 and results still truncate at 50KB.

## 2027-01-02 Path normalization root clamp

- For `ParentDir`, pop only a preceding normal component; ignore above `RootDir`/`Prefix` and retain `..` when no normal component exists.

## 2027-01-02 Session line cap

- Share `MAX_SESSION_LINE_BYTES` between catalog scanning and session loading; oversized header lines produce an invalid-session error while later oversized lines are skipped like malformed JSON lines.

## 2027-01-02 Shared session file listing

- Expose `dipi_session::list_session_files` from the catalog walker and use it in hub runtime lookup, avoiding duplicate traversal code that followed directory symlinks.

## 2027-01-02 Session replacement state reset

- Treat `LiveState` and stored system prompts as session-derived state: restore model first, then rebuild resources/system message, and reset live state whenever the active session changes.

## 2027-01-02 Pending queue limit paths

- All production queueing paths go through `try_push_steering`/`try_push_follow_up`; unbounded `push_*` helpers remain test-only conveniences.

## 2027-01-02 Watch notify=none inbox records

- `NotifyMode::None` is a wake policy, not an inbox suppression: `create_watch_inbox` always creates the owner record and delivery_status handles no-wake semantics.

## 2027-01-02 All-cancelled group status

- Check all-cancelled before mode-specific aggregation so any/all/quorum groups report `cancelled` with a complete group result, result text, and inbox notification.

## 2027-01-02 Reply action policy

- Treat `reply` as a first-class policy action alongside send/request/watch/wait/inbox so policy denial happens uniformly at control entry.

## 2027-01-02 Request slot clear semantics

- Rename/interpret the finalize flag strictly as `clear_slot`: active timeout keeps it false until the terminal-slot pass at settle; target-cleanup fails closed and clears it true.

## 2027-01-02 MCP close pending drain

- Mark `closed` and drain `pending` oneshot senders with a closed error at the start of stdio `close`; reader-task abort cannot notify pending callers by itself.


## 2027-01-02 Fifth audit verification

- Verified all 20 audit remediation commits with fmt, clippy `-D warnings`, full offline workspace tests, legacy brand check, Windows GNU all-targets check, static musl release build, atomic deployment to `~/.me/bin/dipi`, and push to origin/master.

## 2027-01-02 Sixth whole-repository audit scope

- Audit focuses on cross-layer consistency gaps left after the first five passes: server-owned session selection options versus remote TUI startup, destructive-session queue ordering, registry-vs-provider auth acceptance, config reference resolution in model/auth/MCP entries, provider request parameter precedence, TUI session-scoped async results and optimistic prompt reconciliation, inbox wake/busy/truncation policy, derived system/view state on model changes, token resolver parity, and client frame-limit error handling. One commit per finding with unit/functional tests and synced docs.


## 2027-01-02 Explicit session selection in session_create

- Connection launch options describe defaults for new sessions, so selection fields (`session`, `continue_session`, `resume`, `fork`, `session_id`, `no_session`, `name`) are cleared unless present in the request's own `options`. Attached TUI startup sends its full launch args as request options and thus preserves embedded setup selection semantics; subscribe-failure cleanup deletes only sessions that cannot have pre-existed.


## 2027-01-02 Delete cleanup ordering

- Use the same discard-before-abort ordering as session replacement for live deletion: clear queues, abort, then clear again, because abort continuation drains queued prompts into a fresh turn.


## 2027-01-02 Shared provider auth header acceptance

- Provider clients share `has_auth_header` covering the same four auth header names as `ModelRegistry`; an absent API key errors only when no auth header is present, and bearer/key injection still respects existing headers case-insensitively.


## 2027-01-02 Shared provider secret resolution

- API keys and access tokens in `auth.json` both go through `resolve_provider_secret` so command/env resolution, diagnostics, and `api_key_errors` behavior stay identical.


## 2027-01-02 Model config reference resolution

- Resolve model and override `baseUrl`/`headers` with `resolve_value_checked` and report context-tagged diagnostics; skip failed override fields rather than applying raw helper text. `resolve_value_checked` returns an error for undefined environment variables so callers surface actionable diagnostics instead of empty strings.


## 2027-01-02 Sampling parameter sandboxing

- Centralize sampling param insertion in `apply_sampling_params`, which skips a reserved list of protocol keys across provider request bodies; apply `samplingParams`, `samplingParamsByThinkingLevel`, and request `sampling_params` in the same precedence order everywhere.


## 2027-01-02 Session-keyed TUI async callbacks

- Tag TuiMsg attachment results with `current_session_key()`; if the active session changed, fold the result into `session_input_drafts` for the originating key. Treat prompt/answer_question RPC results as session-scoped alongside other per-session slash responses.


## 2027-01-02 Indexed optimistic prompt tracking

- Keep `optimistic_entry_indices` keyed by `op_id` alongside `optimistic_pending`; removals adjust indices and fallback removal only considers entries not mapped to view items. Snapshots and `/clear` reset optimistic state because they rebuild/empty the transcript.


## 2027-01-02 `/compact` background dispatch

- `/compact` uses `spawn_session_bg("slash_compact", ...)` so the existing session-scoping and result-handling paths apply; an empty active session warns instead of spawning.


## 2027-01-02 Inbox offline deferral flag

- Persist `deferred_offline` on `InboxRecord` (set on first delivery attempt while owner is absent); on owner resume with `wake_on_resume()==false`, transition pending offline messages to `delivery_status="held"` without delivering. Unread/ack/read state remains queryable.


## 2027-01-02 Inbox retry classification

- Classify only transient contention strings (`queue_full`, `busy_compacting`, `busy_streaming`, `already_streaming`) as retryable; any other delivery error goes to `delivery_failed`.


## 2027-01-02 Bounded inbox wake prompt

- `inbox_prompt` always uses `InboxRecord.preview`; when `truncated` is set it adds an explicit `session_inbox_read` pointer with `inboxId`, keeping auto-injected user messages bounded by `maxInlineResultBytes`.


## 2027-01-02 Explicit workspace name clearing

- Clearing `workspaceName` requires an explicit `name: null`, `""`, or `"-"`; omitting `name` or sending a non-string is a validation error so accidental clears fail loudly.


## 2027-01-02 Model changes are derived-state updates

- Treat model selection like cwd/resource changes: rebuild and persist the system prompt after updating the model, and emit `ModelChanged { model }` so view-model snapshots/patches and TUI local meta stay consistent.


## 2027-01-02 Unified remote token resolution

- Resolve all token sources through one loop using `read_token_file` or `dipi_mcp::resolve_config_value`; errors keep the source label and continue to lower-precedence sources. Token file paths use `dipi_ai::util::expand_tilde`.


## 2027-01-02 Local reject for oversized client frames

- Client serialization returns `Result<String, String>`; the writer fails the matching pending request by id and continues, keeping server wire frames always valid requests.


## 2027-01-02 Fail-closed MCP config resolution

- Treat unresolvable server `cwd` like failed command/args/url resolution: emit `failed to resolve cwd` and skip the server. Validate timeout as positive finite and convertible to milliseconds without u64 overflow.


## 2027-01-02 Sixth audit verification

- Verified all 17 audit remediation commits with fmt, clippy `-D warnings`, full offline workspace tests, legacy brand check, Windows GNU all-targets check, static musl release build, atomic deployment to `~/.me/bin/dipi`, and push to origin/master.


## 2027-01-02 Seventh whole-repository audit scope

- Repository hardening audit pass covering provider transport/streaming/redaction, agent compaction/queue coordination, tool file/env safety, session storage/projection/resolution, hub/serve live-session and option boundaries, MCP stdio transport, and TUI footer sanitization.
- Chosen fixes: redaction must preserve JSON escapes and redact all >=32-char opaque runs plus Google/client-secret keys; provider HTTP must not follow cross-host redirects; non-SSE bodies are bounded; provider SSE errors carry explicit retryability and stop consumption; Anthropic header-only bearer auth derives `x-api-key` without the bearer prefix; provider/compaction errors are redacted before persistence/emission; bash builds env from `vars_os`; write/edit follow symlink targets; session header IDs must be valid; pruned-history rewrites fail closed instead of truncating; migration flag clears only after successful rewrite; session resolution prefers exact IDs and falls through non-session direct files; live-entry creation reuses existing entries and only rewrites changed system prompts; serve ignores client config/root overrides and validates live metadata mutations; compaction start coordinates flags/tokens; settlement never strands queued prompts; `no_mcp` persists across reloads; empty compaction summaries fail; TUI footer sanitizes cwd/model/context; MCP stdio writes honor timeout/cancel and close kills before taking stdin.


## 2027-01-02 Redaction raw-span handling

- `redact_json_fields` keeps raw input spans for non-sensitive strings so escaped JSON is never decoded/re-encoded; only sensitive values are replaced, preserving the original key spelling. Line redaction treats all >=32-char opaque token runs as secrets and includes `x-goog-api-key`, `client_secret`, and `secret` keys.


## 2027-01-02 No provider redirect following

- Build the shared reqwest client with `Policy::none()`; cross-host redirects must fail as provider errors rather than replaying credentials/prompt data to an unconfigured host.


## 2027-01-02 Bounded provider response bodies

- Read non-streaming/error HTTP bodies incrementally with explicit byte caps (16 MiB normal, 64 KiB error) under the existing timeout/abort selection; reject overflow with a non-retryable provider error and keep error snippets bounded to 500 chars.


## 2027-01-02 Uniform-run exclusion in opaque token redaction

- Only >=32-char runs containing at least two distinct characters are treated as opaque secrets; uniform runs are ordinary repeated text and remain visible to truncation logic.


## 2027-01-02 SSE terminal/error control flow

- `consume_sse` callbacks return `SseFlow`; terminal provider events stop reading immediately. Structured provider error objects are classified by explicit `type`/`code`/`status` before falling back to `ProviderError::new`, and MCP HTTP SSE stops on the matching JSON-RPC response.


## 2027-01-02 Anthropic header-only bearer extraction

- When deriving the Anthropic API key from merged headers, use `x-api-key` verbatim or strip a case-insensitive `Bearer ` prefix from `Authorization`; keep any caller-provided auth headers unchanged.


## 2027-01-02 Redact provider/compaction errors at the boundary

- Redact provider error messages in `stream_model`, registry-resolution failures in agent/compaction paths, and summarization error messages in `generate_summary` so no secret reaches emitted events or persisted session/compaction records.


## 2027-01-02 OS-string bash environment

- Build bash child env maps from `vars_os()` and pass `OsString` keys/values to `Command::envs`; managed `DIPI_*` keys are removed via `OsStr` and session override values are inserted as OS strings.


## 2027-01-02 Symlink-preserving file writes

- Before atomic replacement (`write`/`edit`), resolve the full symlink chain relative to each link's parent; dangling links resolve to their target path. The link itself is never renamed over.


## 2027-01-02 Validated session header IDs

- Treat `SessionHeader.id` as untrusted input: validate with `assert_valid_session_id` in `SessionHeader::from_value`, and validate again before deriving default export filenames so `session_id` can never contain path separators or traversal segments.


## 2027-01-02 Fail-closed pruned rewrites

- `SessionManager::rewrite_file` reloads pruned history via `try_load_all_entries` and propagates errors instead of writing a partial file. `persist_entry` only clears `migrated` after `rewrite_file` succeeds.


## 2027-01-02 Exact-first session resolution

- `resolve_session_path` ranks exact header-ID matches before prefix matches and continues to ID scanning when a direct path exists but is not a valid session file. `find_session_by_id` matches only exact IDs; create a fresh session when an explicit `--session-id` has no exact persisted match.


## 2027-01-02 Reuse live entries before setup

- `Hub::build_entry` checks for an existing live entry matching explicit session/session-id/continue/resume selection before constructing a new AgentSession; explicit names are applied to that entry. System prompt refresh compares serialized values before mutating/persisting.


## 2027-01-02 Server-owned hub storage roots

- `Hub::launch_dirs` uses `HubInner.agent_dir` plus server env/agent settings only; `build_entry` forces `args.agent_dir` to the server directory and clears `args.session_dir` so client payloads cannot redirect model/config resolution or destructive session roots.


## 2027-01-02 Validate live metadata mutation files

- Before `session_rename`/`session_set_workspace_name`/`session_set_cwd` mutate a live session by ID, validate its stored session file with `validate_session_file_path` against server session roots; fileless `--no-session` entries remain allowed.


## 2027-01-02 Compaction start coordination

- Never hold `is_streaming=true` while waiting for compaction. `submit`/`prompt` wait for `is_compacting` to clear before CAS claiming streaming; `send_with_mode` while idle+compacting queues the prompt and returns `WaitingCompaction`. `start_compaction` stores its cancel token synchronously and loops turn-abort + bounded wake each 10ms until streaming stops; `run_compaction_internal_marked` accepts the caller's token.


## 2027-01-02 Atomic run settlement and queue draining

- `submit`/`prompt` acquire `dispatch_lock` around streaming checks, queue pushes and CAS start transitions. Settlement holds that lock while checking/draining steering/follow-up queues and ignores `result.error` when deciding to continue queued prompts (compaction still preserves queues via its resume path).


## 2027-01-02 Persist no-mcp policy on sessions

- Store `no_mcp` on `AgentSession` from `AgentSessionConfig`; `reload_resources` must not load/connect MCP servers when set and should replace any manager with an empty one.


## 2027-01-02 Reject empty compaction summaries

- Treat empty/whitespace summary text as a non-retryable compaction failure after stop-reason/tool-call validation; do not call `finalize_compaction` or prune history.


## 2027-01-02 Footer terminal-safety boundary

- Sanitize footer fields (`cwd`, `model`, `thinking`, `context_full`/`compact`) with `sanitize_control_chars` and map newline to `␊` in both app content construction and footer render/fit/truncate helpers; never emit raw user/config control bytes.


## 2027-01-02 Bounded MCP stdio writes and close ordering

- Wrap stdio stdin lock acquisition and write/flush in timeout + cancel selection; clean pending entries on failure. In `McpClient::close`, mark closed and SIGTERM the process group before bounded stdin shutdown, then bounded child lock/wait/kill.


## 2027-01-02 Seventh audit verification

- Verified all 20 audit remediation commits with fmt, clippy `-D warnings`, full offline workspace tests, legacy brand check, Windows GNU all-targets check, static musl release build, atomic deployment to `~/.me/bin/dipi`, and push to origin/master.


## 2027-01-02 Eighth whole-repository audit scope

- Repository hardening pass covering agent run settlement/retry events, session replacement model state, system-prompt refresh semantics, model registry resolution, provider error classification/redaction, MCP HTTP transport bounds, skills parsing/prompt rendering, search traversal, control-store retention, and TUI paste/view state.
- Chosen fixes: compare system prompt content/sections ignoring generated timestamps so no-op refresh never rewrites; drain queued prompts during startup-failure settlement under the dispatch lock; emit each failed/overlapped assistant stream message-end and AutoRetryEnd exactly once; reset model/thinking to defaults when a switched session has no saved change; resolve live `session_open` queries exact-first with ambiguity errors; treat failed provider baseUrl resolution as unset instead of empty; bound MCP SSE requests with an overall timeout and disable redirect following; quote redacted non-string JSON values; XML-escape skill command attributes; treat `$0`/`${0:-...}` as missing args; parse YAML double-quote escapes with a single scanner; match gitignore directory patterns at any depth and prune ignored traversal; ignore empty pastes and drain oversized pastes until the terminator; use group `finished_at` for GC retention; clear stale TUI session file/name fields when view meta omits/clears them; clear optimistic entries when compaction replaces the view; check permanent status/code before retryable type labels in provider errors.


## 2027-01-02 System prompt refresh ignores timestamps

- Compare serialized system-message objects without the top-level `timestamp` field; identical derived prompts are a true no-op, while changed content still writes a fresh message with a new timestamp.


## 2027-01-02 Startup failure settlement drains queues

- Fold startup checks into the run loop so failures emit the error assistant and fall through to shared settlement; pending steering/follow-up prompts are drained under the dispatch lock and retried or the run settles cleanly.


## 2027-01-02 Single failed-attempt assistant events

- Track whether the current attempt's assistant message events were already opened/closed (`message_closed`); overflow compaction and retry paths reuse that state, and retry abort paths return the original failed assistant with the outcome marked finished and no pending retry notification so outer error handling never emits duplicates.


## 2027-01-02 Eighth audit addendum scope

- Additional hardening decisions: evict only specific expired entries under the entries lock; acquire Hub/ControlStore ownership before touching/binding the serve socket; resolve viewed-session delete targets with the connection cwd and non-empty session-id selection; move unsubscribe to the ordered dispatcher; reject oversized bulk frames as undelivered instead of ignored error responses; compare lengths without truncation in constant-time equality; make stale-lock reclaim content/inode-checked and ownership-aware on drop; restrict embedded session validation to configured session roots; include bounded `firstMessage` in live session lists; exclude the trailing newline from bounded frame limits or allow one delimiter byte; redact MCP errors at the boundary; poison/close stdio transport when a partial write cannot complete; ignore server-initiated JSON-RPC requests in response matching; run long embedded RPC commands concurrently so control commands process; use bounded stdin line reads in embedded RPC; store/refresh the negotiated MCP protocol version in HTTP transport; reject non-regular files in workspace `read_file`; propagate print/JSON output failures as non-zero exits; normalize Windows drive/UNC path roots without popping prefixes.


## 2027-01-02 Session switch resets model/thinking defaults

- Before replacing in-memory session state, `switch_session` resolves the opened session's model from its saved projection/registry, falling back to `default_model_with_settings`; thinking restores the latest session `thinking_level_change`/header value or `resolve_session_model_settings`, clamped to the selected model.


## 2027-01-02 Exact-first live session open

- `open_session_from_launch` uses `find_live_unique`, returning an error on ambiguous prefixes and preferring exact id/file matches; the old first-prefix `find_live` helper is removed.


## 2027-01-02 Skip failed provider baseUrl resolution

- Provider-level `baseUrl` resolution failure yields `None` (diagnostic only), matching model-level/override behavior so built-ins keep catalog URLs and new models use the default endpoint.


## 2027-01-02 Eighth audit addendum 2 decisions

- Clamp read limits/use saturating offsets and handle zero limit; preserve per-line endings in mixed-ending edits; strip one trailing CR before grep matching; resolve relative session cwd against process cwd once; keep original message content while validating non-empty; align session loader line skipping with catalog header rules; track cut-line total length for bash partial diagnostics; parse quoted segments inside template tokens and escapes; apply context edits in fast token estimation; require provider terminal SSE markers; install fresh cancel tokens for post-loop continuation; merge headers case-insensitively; persist/emit clamped thinking alongside model changes; carry structured compaction cancellation; reserve reasoning control keys; pad/omit cells for wide chars under overlays; always set editor copy content bounds including empty rows; rebaseline in-memory seen counts downward after compaction.


## 2027-01-02 Overall MCP SSE request timeout

- Wrap `consume_sse` for MCP HTTP responses in `tokio::time::timeout(timeout_ms)`, recording `RpcFailure::Timeout` on expiry instead of relying only on per-chunk idle timeouts.


## 2027-01-02 No redirects for MCP HTTP

- Build the MCP HTTP reqwest client with `Policy::none()`, matching provider redirect safety.


## 2027-01-02 Quote redacted non-string JSON values

- Sensitive JSON keys whose values are not quoted strings are replaced with `"<redacted>"` (including null/number/bool) to preserve valid JSON.


## 2027-01-02 Escape skill command XML attributes

- Reuse `escape_xml` for `<skill name=... location=...>` attributes in `expand_skill_command`.


## 2027-01-02 Prompt-template `$0` is missing

- Template substitution treats argument index 0 as absent in both simple and defaulted placeholders.


## 2027-01-02 Single-pass YAML escape decoding

- Replace chained string replacements with a character scanner over double-quoted scalars to preserve escape ordering and unknown escapes.


## 2027-01-02 Directory-aware gitignore matching

- Replace the flat pattern list with a cached per-directory rule matcher that evaluates ancestor and nested `.gitignore` files in order, handles anchored/dir-only/no-slash rules against path components, and is used in `WalkDir::filter_entry` to prune ignored directories.


## 2027-01-02 Ignore empty bracketed pastes

- Empty paste events do nothing; only non-empty pastes insert into the editor.


## 2027-01-02 Permanent metadata wins in provider errors

- `provider_error_from_value` collects explicit classifications across type/code/status with permanent false dominating retryable labels.


## 2027-01-02 Resolve delete targets for viewed guard

- Skip empty/null id fields when selecting delete target; resolve target through `resolve_session_path_unique` using connection launch dirs and canonicalize both target and viewed file before comparison.


## 2027-01-02 Preserve Windows drive/UNC roots in path normalization

- Parse drive/UNC prefixes separately from path segments; `..` clamps at the root and output reattaches the prefix.


## 2027-01-02 Per-line ending restoration in edit

- Record original line terminators in order and reapply them between normalized new-content lines; build output via `restore_line_endings` instead of `had_crlf` global replacement.


## 2027-01-02 Require terminal SSE markers

- Change `consume_sse` to return `SseFlow`; provider stream functions check for terminal flow/finish markers and return retryable transport errors on premature EOF.


## 2027-01-02 Persist clamped thinking with model selection

- Shared `apply_model_selection` persists model+thinking changes, updates memory, and emits ThinkingLevelChanged when clamping alters the level.


## 2027-01-02 Classify compaction cancellation structurally

- Add `SummarizationError.cancelled` with a `cancelled()` constructor; `CompactionEnd.aborted` and abort/error sequence counters read that flag instead of scanning message text.


## 2027-01-02 Reserve reasoning sampling keys

- Extend `RESERVED_SAMPLING_KEYS` with `reasoning_effort` and `enable_thinking`.


## 2027-01-02 Preserve width when overlaying over wide characters

- Overlapping wide characters are replaced by spaces for their cells outside `[start_col,end_col]` and covered by the replacement inside; the character itself is not emitted to avoid splitting a double-width glyph.


## 2027-01-02 Always mark editor copy prefix end

- Render sets `copy_prefix_ends[row] = main_x + 3` unconditionally for editor rows; `copy_content_ends` still only applies when content width is positive.


## 2027-01-02 Rebaseline in-memory unread cursor downward

- Replace `p.max(session.message_count)` with the observed `session.message_count` in `observe_session_unread`, matching `sync_tui_state_with_sessions` compaction rebaseline behavior.


## 2027-01-02 Bracketed paste drains overflow

- Keep reading until the 201~ marker after storing the 10 MiB cap instead of returning the remaining bytes to the input loop.


## 2027-01-02 Retain finished request groups by finished_at

- Group GC uses the later of finished_at and created_at so long-running groups retain the full terminal window after completion.


## 2027-01-02 Clear stale TUI session metadata on view apply

- View meta and snapshot application always replace session file/name with incoming values (clearing on identity changes).


## 2027-01-02 Clear optimistic prompt state on transcript rebuild

- Compaction rebuilds and snapshots reset optimistic entry indexes/pending markers.


## 2027-01-02 Pointer-safe prune eviction

- prune_inactive computes candidates from a snapshot but removes only matching Arc pointers from the current vector under the lock.


## 2027-01-02 Acquire serve store lock before socket operations

- Hub construction acquires the ControlStore lock before socket unlink/bind; bind failures release it.


## 2027-01-02 Serialize view unsubscribe with subscribe

- Remove session_view_unsubscribe from the control lane so it runs behind queued subscribes in order.


## 2027-01-02 Reject oversized bulk frames at enqueue

- try_send_bulk returns false before incrementing pending when serialization exceeds the frame/budget; broadcaster degrades and resyncs.


## 2027-01-02 usize-width constant-time comparison

- Length difference is XORed as usize, avoiding u8 truncation for 256-byte length deltas.


## 2027-01-02 Advisory flock control lock on Unix

- Unix lock uses flock on an open handle with inode re-verification; drop unlinks only its own path file.


## 2027-01-02 Validate embedded session files against server roots only

- Do not add the active session parent directory to validation roots.


## 2027-01-02 Include firstMessage in live session_list

- Reuse cached preview metadata to populate firstMessage for live entries.


## 2027-01-02 Exclude line delimiter from bounded frame limit

- read_bounded_line checks payload bytes excluding the trailing newline.


## 2027-01-02 Redact MCP error text centrally

- Mcp RpcFailure Display, manager, and JSON-RPC parsing redact sensitive content before exposing errors.


## 2027-01-02 Poison stdio transport after partial write

- Cancelled/failed stdio writes close/poison the transport so partial JSON-RPC lines cannot corrupt later requests.


## 2027-01-02 Ignore server-initiated stdio messages

- parse_stdio_response rejects messages with a method field.


## 2027-01-02 Run embedded RPC long requests off the inline loop

- bash and get_mcp_prompt spawn tasks with abort tokens in embedded RPC mode.


## 2027-01-02 Bound embedded RPC stdin reads

- Use read_bounded_line with MAX_WIRE_FRAME_BYTES and recover after oversized frames.


## 2027-01-02 Send negotiated MCP protocol version

- Store initialize protocolVersion per HTTP/stdio transport and reuse it for subsequent requests.


## 2027-01-02 Reject non-regular workspace read targets

- workspace read_file checks metadata.is_file() before opening.


## 2027-01-02 Propagate print/JSON stdout failures

- print returns nonzero on writes/flushes; JSON event callbacks track failures and fail the run.


## 2027-01-02 Saturate read offset/limit arithmetic

- Use saturating_add/clamped limits and handle zero limit without a continue hint.


## 2027-01-02 Strip CR from grep lines

- Trim a trailing carriage return per CRLF line before matching and output.


## 2027-01-02 Resolve relative session cwd once

- Add normalize_session_cwd using process cwd as base for relative inputs across session operations.


## 2027-01-02 Preserve session tool message whitespace

- arg_content_str validates non-blank messages without trimming for send/ask/request.


## 2027-01-02 Align session loader with catalog rules

- Require valid header before other lines and skip malformed/invalid-UTF-8 lines only after the header.


## 2027-01-02 Track recent bash line lengths

- CaptureState keeps a bounded queue of completed line lengths plus current line length for cut-line diagnostics.


## 2027-01-02 Quote segments inside template tokens

- parse_command_args supports embedded quotes and unquoted backslash escapes.


## 2027-01-02 Context-edit-aware fast token estimate

- Project entries with context_edit replacements when edits exist instead of raw entry sums.


## 2027-01-02 Fresh cancel token for all continuations

- Post-loop settlement continuation installs a new token and clears run_aborted.


## 2027-01-02 Case-insensitive header merging

- insert_header_ci/merge_json_headers replace keys ignoring ASCII case across provider/model/override scopes.


## 2027-01-02 Remove orphaned modes test file

- Delete unreferenced `crates/dipi-client/src/modes/tests.rs`; current modes tests live with their modules.


## 2027-01-02 Eighth audit verification

- Full verification matrix and static-musl deployment completed; all findings are addressed with regression coverage and synchronized docs.


## 2027-01-02 Ninth whole-repository audit scope

- Chosen fixes: publish the retry cancel token before emitting `AutoRetryStart` and recheck cancellation before sleeping; emit `AutoRetryEnd` exactly once from the retry loop and remove the outer duplicate; propagate `--name` persistence errors in embedded CLI and new hub sessions; ignore empty `DIPI_AGENT_DIR`/`DIPI_SESSION_DIR` env values; preserve the first two UNC path components as a protected root during lexical normalization; escape XML attributes in prompt file/context markup via a shared helper; reject non-regular files in read/edit/grep; check cancellation inside read/ls loops; trim array session tool target IDs and request target IDs; strip unquoted YAML inline comments before scalar parsing; sanitize/redact/bound MCP prompt labels and roles; serialize MCP HTTP 404 reinitializations with a lock and session recheck; require matching JSON-RPC ids on single MCP HTTP responses; include `resource_link` descriptions; pass the resolved env map into MCP `!command` helpers; redact object/array sensitive JSON values as whole values keeping valid JSON; create debug log files owner-private with shared home/tilde expansion; retain failed TUI prompt attachments for restoration; save TUI state with unique private atomic temp files; require markdown closing fences to be at least as long as the opener with only trailing whitespace.


## 2027-01-02 Publish retry cancel token before retry events

- Create `retry_cancel` and store it in `abort_retry_slot` before emitting `AgentEnd`/`AutoRetryStart`, and clear the slot once the retry delay finishes without cancellation. A synchronous event-bus callback calling `abort_retry` now cancels immediately instead of waiting out the full backoff.


## 2027-01-02 Single AutoRetryEnd authority

- Remove `AttemptOutcome.retried_attempt` and the outer `AutoRetryEnd` emission; the retry loop now emits exactly one terminal event for exhausted errors, resolve failures, aborts during a retried request, and successes.


## 2027-01-02 Propagate startup session-name persistence errors

- Embedded CLI `--name` setup checks `append_session_info` and returns nonzero on failure; Hub `build_entry` uses `set_session_name(trimmed).await?` for new sessions.


## 2027-01-02 Ignore empty agent/session dir env values

- Add `dipi_core::config::env_path(name)` filtering empty `OsString` values and use it for `DIPI_AGENT_DIR`/`DIPI_SESSION_DIR` resolution in config, hub runtime/hub, CLI, and doctor.


## 2027-01-02 Ninth audit addendum decisions

- Install the run cancel token under `dispatch_lock` before spawning; capture the session id/file before standalone bash execution and skip persistence if the session was replaced; increment `error_seq` on compaction credential failures; emit thinking before text in the OpenAI non-streaming fallback; ignore null `error` fields; use saturating `Retry-After` conversion; reconcile TUI optimistic prompts using the sent message text and restore attachments on failure; offset modal/autocomplete/fold hit maps by pane columns and reject zero session indexes; record single undo snapshots for autocomplete/Tab; enforce request status/cancel policy and skip self-owner target checks for watches; reject malformed pre-header session catalog lines; resolve live delete targets with launch cwd, abort/clear matched live sessions, and require both canonicalizations to succeed; check request idempotency before target liveness; keep `session_file = None` for non-persisted branches; send `init_client` before attached remote session creation.


## 2027-01-02 Protect UNC share roots in path normalization

- Track the first up-to-two UNC path components as `protected_unc_root`; `..` only pops components above that root, clamping `//server/share/../x` to `//server/share/x`.


## 2027-01-02 Share XML escaping across prompt markup

- Move `escape_xml` into `dipi_ai::util` (re-exported by `dipi-skills`) and apply it to `@file` and TUI pending-file `<file name>` attributes plus `project_instructions path` attributes.


## 2027-01-02 Reject non-regular files in file tools

- Check `std::fs::metadata(...).is_file()` in `ReadTool`, `EditTool`, and explicit-file `GrepTool` before opening/reading, matching workspace `read_file` safety.


## 2027-01-02 Check cancellation inside read and ls scans

- Load `cancel.is_cancelled()` each loop iteration in `ReadTool` line scanning and `LsTool` directory iteration, returning `Operation aborted` promptly.


## 2027-01-02 Trim session tool array target IDs

- Trim string/object entries in `parse_targets` and `parse_request_targets`, rejecting blank string targets; message content remains untrimmed.


## 2027-01-02 Strip YAML inline comments before scalar parsing

- Add quote-aware `strip_yaml_comment`; apply before empty-value detection and inside `parse_yaml_scalar`, so `true # comment` is boolean true and `"text" # comment` yields unquoted text.


## 2027-01-02 Sanitize and bound MCP prompt metadata

- Add `sanitize_prompt_label` for server/prompt/argument labels in catalog lines and `prompts_json` (redaction, whitespace collapse, char cap), use bounded `clean_prompt_text` for titles/descriptions, and sanitize/collapse/cap prompt message roles to 64 chars in `prompt_result_blocks`.


## 2027-01-02 Serialize MCP HTTP 404 reinitialization

- Add `reinit_lock` and `reinit_epoch` to `HttpTransport`; after a 404, acquire the lock and only run `http_reinitialize` when no other request has completed a reinitialize since the failure was observed.


## 2027-01-02 Require matching id on MCP single-object HTTP responses

- Non-array responses in `normalize_batch_response` now return a transport error unless `id` equals the requested numeric id.


## 2027-01-02 Preserve MCP resource_link descriptions

- Render `resource_link` blocks as `[Resource <uri> "<name>" (<mime>) - <description>]`, omitting absent mime/description.


## 2027-01-02 Pass resolved env to MCP `!command` config helpers

- Apply all entries of the `env` map to the `shell_command` before `.output()` in `resolve_config_value`, matching `$VAR` lookup behavior.


## 2027-01-02 Redact whole JSON object/array sensitive values

- Scan balanced braces/brackets (ignoring delimiters inside JSON strings and escapes) for sensitive-key container values and replace the full span with a quoted `<redacted>`.


## 2027-01-02 Owner-private debug logs and complete home expansion

- Open debug log files with mode 0600 and reset permissions on Unix, create new parent directories with `ensure_private_dir`, and resolve home via HOME/USERPROFILE/HOMEDRIVE+HOMEPATH with `expand_tilde_with_home`.


## 2027-01-02 Reconcile optimistic TUI prompts using sent message text

- Store the full sent message as the optimistic pending match key when text attachments are present (raw editor text remains the optimistic display), and remove indexed optimistic entries by op id rather than rechecking display text.


## 2027-01-02 Restore drained TUI attachments on prompt failure

- Add `PromptDraftBackup` keyed by prompt op id in `TuiApp`; `spawn_prompt` stores drained pending images/text files, failure results restore them (appending newer pending attachments after restored ones) and restore editor text if empty, while success/stale handlers remove the backup.


## 2027-01-02 Save TUI state with unique private atomic writes

- Replace the fixed `.json.tmp` write/rename with `ensure_private_dir` for newly created parents and `dipi_ai::util::write_private_file_atomic` (unique temp, fsync, rename, 0600).


## 2027-01-02 Require proper markdown closing fences in TUI

- Track `(fence_char, fence_len)` while rendering; close only on same char with count >= opening length and empty trailing content, otherwise render the line as code content.


## 2027-01-02 Install run cancel token before spawning

- Add `install_run_cancel_token` and call it under `dispatch_lock` immediately after atomically setting streaming true; pass the token into `run_loop_with_prompt(s)`. Covers submit, send_with_mode, try_start_if_idle, prompt, and compaction continuation.


## 2027-01-02 Guard standalone bash persistence by session identity

- Capture `session_id` and `session_file` before executing bash and skip appending its result when either changed while the command ran.


## 2027-01-02 Count compaction credential failures in error_seq

- Increment `error_seq` in the early `resolve_for_stream` error branch of compaction so observers see the failed compaction.


## 2027-01-02 Emit thinking before text in OpenAI fallback

- Process reasoning fields before content in the non-SSE `choices[0].message` conversion to keep `[Thinking, Text]` order.


## 2027-01-02 Ignore null provider error fields

- Filter `.get("error")` values with `!v.is_null()` in OpenAI-compatible, Google, and OpenAI Responses streaming paths so `"error": null` never becomes a synthetic provider error.


## 2027-01-02 Saturate Retry-After millisecond conversion

- Use `saturating_mul(1000)` in `header_retry_after`; downstream retry delay still clamps to the configured maximum.


## 2027-01-02 Offset delete confirmation hits by main pane x

- Add `main_x` when recording `delete_confirm_hit_rows` so visible Cancel/Delete buttons match click columns with a visible sidebar.


## 2027-01-02 Reject zero indexes in resume/delete

- Use `checked_sub(1)` for numeric `/resume` and `/delete` arguments and notify an error on `None`, never spawning an RPC for index 0.


## 2027-01-02 Replace full token on autocomplete acceptance

- Extend the splice end past the cursor to the end of the whitespace-delimited token and consume one following space when the completion inserts a trailing space.


## 2027-01-02 One undo snapshot per autocomplete/Tab action

- Call `editor.record_undo()` before autocomplete line splice and replace two `insert_char` calls for Tab with `insert_str("  ")`.


## 2027-01-02 Restrict autocomplete overlay clicks to main content

- Check main-content column bounds before handling `autocomplete_hit_rows`; out-of-pane clicks fall through to sidebar/right panel handling.


## 2027-01-02 Restrict modal and fold hits to their panes

- Gate question option hits to the centered modal box x-range, return after any sidebar click even without a session hit, and require main-content x before fold/prompt fold toggles.


## 2027-01-02 Clear autocomplete on session identity change

- Call `clear_autocomplete()` in the `identity_changed` reset block of `apply_view_snapshot` before restoring the new session draft.


## 2027-01-02 Enforce policy on request status and cancel

- Add `policy_action_allowed` checks at the start of both control methods; `enabled:false` and action allowlists now forbid them like other control actions.


## 2027-01-02 Skip target policy for implicit Agent watch owner

- Only apply `policy_target_allowed` to the notify owner for non-Agent requesters; Agent self-ownership is not a watched target.


## 2027-01-02 Require valid first session header in catalog

- Return `None` from `parse_session_info_limited` on malformed/invalid-UTF-8 pre-header content; only skip invalid lines after a valid session header is parsed.


## 2027-01-02 Require both canonical paths before live-file match

- Replace `Option` canonicalization equality with an explicit `(Ok(a), Ok(b)) => a == b` match plus exact string equality.


## 2027-01-02 Resolve session_delete paths before live lookup

- If `find_live_unique(&target)` misses, resolve the target with launch dirs/cwd via `resolve_session_path_unique` and retry live lookup by resolved path. Also abort/clear matched live entries inside `remove_live_by_file`.


## 2027-01-02 Check request idempotency before target liveness

- Perform the preflight idempotency-key lookup immediately after policy action check, before validation/owner/target resolution; keep the same lookup inside `ControlStore::mutate` for concurrent duplicates.


## 2027-01-02 Reject branching non-persisted sessions

- Return an explicit error from `create_branched_session` when `!self.persist`, leaving in-memory state unchanged and avoiding a non-existent `session_file`.


## 2027-01-02 Send init_client for attached remote sessions

- Factor `init_remote_client` and call it at the start of `create_remote_session` before `session_create`; unattached init reuses the same helper.


## 2027-01-02 Ninth audit verification

- Full verification matrix and static-musl deployment completed; all 42 distinct findings are addressed with regression coverage and synchronized documentation.


## 2027-01-02 Tenth whole-repository audit plan

- Adopt focused commits for the 20 planned findings and 4 addendum findings: preserve local user prompts without cross-session headers and reconcile optimistic entries by `clientOpId`; clear/hide pre-`/clear` view items; avoid chmod on existing shared directories; match `/model` exact identifiers before substrings; inherit current model/thinking/cwd for delete-current fallback sessions; replace stale hub lease guards; verify opened target session ids; replay original request group mode; resolve relative rename paths before live lookup; keep redacted JSON valid; clamp configured per-model thinking levels; propagate abort status from retry entry; sanitize MCP command metadata; reject conflicting MCP transports; reject idle embedded steer/follow_up; report any failed multi-message print/JSON prompt; signal grep boundary omissions; accept case-insensitive Bearer; build session trees iteratively; and addendum items for `WsStream` teardown, workspace-name rollback, HTTP startup cleanup, and MCP stdio EOF ordering.


## 2027-01-02 Keep User session_send prompts verbatim

- Only Agent senders prepend `[dipi session message from ...]`; User prompts stay verbatim so local TUI input and optimistic reconciliation match. User ask envelopes use the header token `user`.


## 2027-01-02 Reconcile optimistic prompts by clientOpId

- Store `clientOpId` in prompt origin metadata, expose it as optional `ViewItemKind::User` field, and prefer op-id matching in TUI patch reconciliation with text fallback for legacy/snapshot entries.


## 2027-01-02 Hide cleared view items until snapshot

- Track cleared view item ids per TUI session; `/clear` adds all current view ids and patch sync skips them while retaining the view model revision, resetting on the next snapshot.


## 2027-01-02 Only chmod newly created socket/token directories

- `ensure_private_parent_dir` creates missing parents with 0700 and accepts existing directories unchanged; endpoint/token files stay owner-private 0600.


## 2027-01-02 Exact-first TUI model query

- `/model` query matching evaluates exact provider/id, id, and name matches first, then id substrings, then name/combined substrings, matching the server registry's priority.


## 2027-01-02 Inherit current settings when delete starts fresh session

- Build `session_create` args through one TUI helper (`new_session_request_args`) used by both `/new` and the delete-current fallback, preserving active model/thinking and current workspace cwd.


## 2027-01-02 Lease guards track entry identity

- `LeaseGuard::is_for` compares the guarded entry by `Arc::ptr_eq`; `sync_leases` keeps guards only when they match the resolved entry and otherwise installs a fresh lease.


## 2027-01-02 Verify target session id when lazily opening a file

- `ensure_live_target` checks the opened entry state id against the requested id, logs a redacted mismatch diagnostic, and removes only entries opened by that mismatched call.


## 2027-01-02 Replay stored request group mode

- On idempotency hits (early snapshot and transactional recheck), parse `group.mode` and return it, falling back to `spec.mode` only if the stored value is invalid.


## 2027-01-02 Resolve relative rename paths against launch cwd

- `session_rename` path-only lookup normalizes relative queries against the connection launch cwd before `find_live_unique` and `resolve_session_path_unique`, matching delete/open path resolution.


## 2027-01-02 Redact valid JSON documents semantically

- Detect complete valid JSON inputs and run a raw-span-preserving JSON walker: sensitive keys replace their value with `"<redacted>"`, non-sensitive strings are redacted on decoded content and re-encoded only when changed, and whitespace/escapes stay intact; non-JSON text keeps the existing field/line passes.


## 2027-01-02 Clamp configured per-model thinking levels

- `resolve_session_model_settings` passes configured per-model levels through `Model::clamp_thinking`, matching the default-level path.


## 2027-01-02 Early retry-loop cancellation propagates abort flag

- Both retry-loop entry cancellation paths store `run_aborted = true` before returning, preserving settlement semantics for aborts that race the outer run loop checks.


## 2027-01-02 Sanitize MCP command metadata through prompt catalog

- `get_commands` consumes `McpManager::prompts_json()` as the single sanitized representation for MCP prompt command names/descriptions/sourceInfo/arguments.


## 2027-01-02 Reject MCP configs with both transports

- `validate_server` rejects entries with both non-empty `command` and `url`; `resolve_servers` defensively skips such configs with a diagnostic so transport selection is unambiguous.


## 2027-01-02 Embedded RPC queue commands share explicit state semantics

- `steer`/`follow_up` RPC handlers call `AgentSession::send_with_mode` instead of direct queue pushes, so idle rejection (`not_streaming`), pending limits, and disposition handling match serve v2.


## 2027-01-02 Aggregate print/JSON prompt failure status

- Print and JSON modes collect every prompt result in the plan; any aborted/error result marks the process exit status 1, and print mode reports each failed prompt's error to stderr while still showing the final successful output if any.


## 2027-01-02 Track omitted grep lines explicitly

- `push_grep_output` returns whether the line was omitted; grep ORs that into truncation so `truncate_head` seeing exactly max bytes cannot suppress the omission notice at the boundary.


## 2027-01-02 Case-insensitive Bearer parsing for /ws

- `bearer_token` splits the trimmed Authorization header on whitespace, compares the scheme via `eq_ignore_ascii_case("bearer")`, and requires exactly one non-empty token credential.


## 2027-01-02 Iterative session tree traversal

- `get_tree_value` uses an explicit frame stack to build child arrays bottom-up and move each finished node into its parent, preserving order/fields/labels with linear memory and no recursion depth limit.


## 2027-01-02 Cancel WebSocket bridge tasks on drop

- `WsStream` stores a `CancelToken` passed to reader/writer tasks; each blocking read/write selects on cancellation and `Drop` signals it (writer skips close frame when cancelled).


## 2027-01-02 Roll back workspace label on write failure

- Capture the prior header extra before mutating; on `persist_snapshot` error restore it (or remove the key) and return the persistence error.


## 2027-01-02 Centralize serve failed-startup cleanup

- `cleanup_failed_serve_startup` stops the hub, releases the ControlStore lock, and removes the Unix socket; invoked after dropping the local listener on HTTP token/listener startup failures.


## 2027-01-02 Serialize stdio pending insertion with EOF teardown

- Reader teardown sets `closed` then drains pending under the pending lock; `request_value` checks `closed` while holding the pending lock immediately before inserting the oneshot sender, preventing post-EOF stranded requests.


## 2027-01-02 Count session_ask toward pending-request quota

- Inside the ControlStore transaction that records the ephemeral ask request, Agent requesters are checked against `max_pending_requests_per_session` over non-terminal requests; User RPCs remain unrestricted.


## 2027-01-02 Tenth audit verification

- Full verification matrix and static-musl deployment completed; all planned/addendum and follow-up findings are addressed with regression coverage and synchronized documentation.

## 2027-01-02 Topic-based documentation layout

- Keep `README.md` as a concise entry point (overview, build, quick start, minimal configuration) and move detailed behavior into subject-named files under `docs/` so documentation is discoverable by filename without a long link index in the README. Existing design documents remain alongside the new reference docs.

## 2027-01-02 Eleventh whole-repository audit planned

- Chose high-impact correctness, secret-handling, data-integrity, protocol, lifecycle, and concurrency findings across every crate for one-problem-per-commit remediation; smaller performance/style observations remain outside the selected report scope.

## 2027-01-02 Reject non-streaming error payloads

- Non-streaming JSON fallbacks share the streaming error contract: HTTP-200 error payloads and Responses failed status return `ProviderError` so `stream_model` applies redaction and retryability propagation.

## 2027-01-02 Surface provider refusal/reasoning content

- Provider safety/refusal content is surfaced through normal text blocks where possible and explicitly forced to `StopReason::Error` with a non-empty message; Anthropic redacted thinking data is kept in `thinking_signature` with `redacted: Some(true)` for request round-tripping.

## 2027-01-02 Normalize sensitive field names and harden line scanning

- Field sensitivity uses a lowercased separator-stripped name; line scanning recognizes newline/bracket boundaries and colon-header keys so secret values do not leak through JSON encoded strings or tab-separated forms.

## 2027-01-02 Uniform provider auth and URL route rules

- One auth-presence check suppresses generated credentials across providers; Azure selects `api-key`; URL building appends endpoint paths before query strings; Anthropic affinity derives its default format from the target just like other APIs.

## 2027-01-02 Do not chmod existing directories; clamp tilde paths

- Directory privacy is applied only on creation, avoiding EPERM or surprise permission changes on existing shared roots; tilde expansion strips all leading separators before joining to home.

## 2027-01-02 Track line terminators through edit spans

- Each normalized newline carries its original terminator; replacements consume covered old terminators in order and inserted newlines inherit the previous/default ending.

## 2027-01-02 Bound edit inputs and details

- A hard 16 MiB read cap prevents multi-hundred-MB edit allocations; 50 KiB detail caps keep persisted tool results small while marking truncation.

## 2027-01-02 Stop gitignore ancestors at repo root

- Ancestor traversal climbs from the search root only to the nearest `.git` marker; non-repository searches apply only the root `.gitignore`, preserving nested ignore behavior without global leakage.

## 2027-01-02 Truncate grep context at enqueue time

- Since context output is always truncated to 500 chars, storing the preview immediately keeps the deque bounded without changing output.

## 2027-01-02 Read entry timestamps and preserve model identity

- Entry timestamps live on `SessionEntry.timestamp`; projection parses that RFC3339 value instead of looking inside fields, and only non-empty assistant model metadata overrides model history.

## 2027-01-02 Protect session files and export the full path

- Canonical and normalized path comparison rejects exporting over the active JSONL; full path entries are projected without context-edit truncation for archival output.

## 2027-01-02 Fail-closed branch creation

- `create_branched_session` consumes `try_load_all_entries()` errors instead of falling back to the pruned tail and commits metadata only after the branch file is written.

## 2027-01-02 Only cancel watches owned by deleted sessions

- Observed-target deletion marks targetClosed on pending watches instead of cancelling the whole watch, preserving continue-mode behavior and final notices.

## 2027-01-02 Treat blank idempotency keys as absent

- Normalize keys with trim/filter before dedup checks and record storage so callers cannot accidentally coalesce requests.

## 2027-01-02 Resync tick runs even while degraded inputs arrive

- Degraded input handling discards the patch but falls through to `publisher_tick`, keeping resync responsive under load.

## 2027-01-02 Guard inbox transitions by current ack state

- Centralize delivered marking with acked/status guard and guard retry/held mutations so delivery cannot resurrect acked notifications.

## 2027-01-02 Cancel listeners and connections on hub shutdown

- A shared shutdown token drives HTTP accept termination and local/WS connection cancellation bridges; signal registrations fan into one shutdown future.

## 2027-01-02 Chain handshake leftovers into WebSocket readers

- Reuse bounded buffered bytes instead of discarding them: server reads via chained Cursor+socket, client wraps streams with a prefix cursor.

## 2027-01-02 Reject invalid UTF-8 and bound/merge HTTP headers

- Parse local/WS frames with `from_utf8`, close WS text violations with 1007, enforce post-terminator header size, and merge duplicate headers except Content-Length.

## 2027-01-02 Resolve serve agent dir before subsystems

- One shared helper feeds hub/config/debug-log paths, and init_client uses `normalize_path` with the process cwd to prevent self-relative duplication.

## 2027-01-02 Separate run streaming state from standalone error messages

- Streaming flags come from AgentStart/TurnStart/AgentSettled; persistence failures are fatal to the current run's continuation and preserve queued prompts by requeueing.

## 2027-01-02 Transactional cwd updates

- Persist failure after cwd mutation rolls back header/self/resources and rebuilds the system prompt from the old cwd.

## 2027-01-02 Guard queue pushes with dispatch lock and streaming check

- Avoid re-entrant deadlock by splitting locked helpers; reject idle pushes so delivery retries when streaming ends.

## 2027-01-02 Gate outgoing frames on pending state

- Writer checks pending map membership just before serializing each frame, preventing late side effects after local timeout.

## 2027-01-02 Bound content indices and saturate counters

- Only exact-append indices create blocks; larger indices are ignored; all client view-model increments saturate.

## 2027-01-02 Check attachment content before truncation

- Bounded readers include the overflow byte for NUL inspection and reject empty image payloads before base64 encoding.

## 2027-01-02 Resolve delete targets exact-first and clear rename context

- Ambiguous prefixes error before spawning deletion; session identity/switch operations reset rename_target.

## 2027-01-02 Preserve RenderedLine metadata across presentation transforms

- Prepend updates link columns; search highlight copies all copy/source flags; style constants are always full ANSI sequences.

## 2027-01-02 Require explicit modifier for Ctrl+Enter CSI-u

- Missing modifier means plain Enter; `13;1u` also maps to Enter; Ctrl modifier bit must be present for Ctrl+Enter.

## 2027-01-02 Flush shutdown response before connection cancellation

- Send shutdown response, wait for outbox drain (bounded 1s), then cancel hub/connections so graceful shutdown is observable by callers.

## 2027-01-02 Preserve CSI-u compatibility for explicit modifiers

- Only no-modifier Enter CSI-u sequences map to Enter; `13;1u` stays unrecognized per existing key matrix tests.

## 2027-01-02 Eleventh whole-repository audit verification

- Full verification matrix and static-musl deployment completed; all planned/addendum findings, follow-up shutdown response drain, CSI-u compatibility correction, and Windows warning cleanup are addressed with synchronized documentation.

## 2027-01-02 Twelfth whole-repository audit scope

- Audited the whole workspace with the twelfth pass list kept to concrete reproducible cases across provider parsing, path helpers, MCP transport/retention, hub control cancellation/delete ordering, serve HTTP/WS framing, doctor diagnostics, model auth resolution, client WebSocket state, and TUI modal input. Each finding is fixed as a separate commit with a focused regression.

## 2027-01-02 Start each Anthropic block once

- The non-streaming fallback runs the normal block setup for every content item, so `redacted_thinking` relies on that shared path instead of starting a second block.

## 2027-01-02 Keep refusal deltas in one block

- Track an open refusal text block alongside text/thinking blocks and close it through the shared open-block path so streaming deltas accumulate into one visible/content block.

## 2027-01-02 Share tilde expansion for skill paths

- Skill path resolution delegates to the shared tilde helper so repeated separators and platform home rules match every other path consumer instead of using a local join.

## 2027-01-02 Treat null JSON-RPC error as absent in MCP

- Shared non-null error checks across stdio and HTTP/SSE keep successful responses accepted when servers serialize `"error": null`, while only `error` without `result` stays ignored as a notification/invalid frame.

## 2027-01-02 Retry MCP HTTP notifications like requests

- Notification POSTs share the request retry policy for transport errors and retryable statuses without changing timeout/error classification, and rebuild headers per attempt so session/protocol state stays current.

## 2027-01-02 Prune temp outputs after creating the new file

- Write the new truncated output first and then prune to the 64-newest cap so the freshly created file is included in the retained set and the directory never retains 65 files.

## 2027-01-02 Bridge connection cancellation into control waits/asks

- RPC control handlers convert `CancelToken` into the watch receiver expected by `SessionControl::wait/ask`; serve keeps worker futures alive briefly after connection cancel so cleanup runs (bash kill, wait terminal status, ephemeral ask cancellation).

## 2027-01-02 Fail malformed Content-Length explicitly

- Missing Content-Length still means zero for bodyless requests, but a present header that does not parse as `usize` is an error so callers cannot silently ignore malformed request framing.

## 2027-01-02 Count terminator in HTTP header cap

- Enforce the 64 KiB header block cap against total bytes including the terminating CRLFCRLF so the boundary is unambiguous and exact.

## 2027-01-02 Doctor checks MCP resolution, not just parsing

- The MCP check consumes `resolve_servers` diagnostics and displays resolved server names, matching startup behavior so invalid references fail the check instead of printing `[ok] MCP`.

## 2027-01-02 Empty runtime API key is absent

- A runtime key only overrides configured credentials when it has non-whitespace content, keeping `has_auth` and actual provider auth consistent.

## 2027-01-02 Modals own mouse input

- While a modal is open, only mouse-up activates modal controls through `handle_click`; all other mouse events are swallowed so overlay state cannot mutate transcript selection or layout drags behind it.

## 2027-01-02 Cap client WebSocket handshake headers before parsing

- Check total header bytes including terminator immediately when the terminator is found, matching serve-side HTTP request limits instead of checking only before header completion.

## 2027-01-02 Track fragment state in client WsStream

- Keep fragmented data in an `Option` so continuation requires an open message, new data frames cannot replace buffered fragments, and protocol violations emit close 1002 before ending the reader task.

## 2027-01-02 One WebSocket payload path for serve

- Serve WS routes complete text/fragmented messages through one helper that validates UTF-8 and emits parse errors, while invalid opcode/fragment transitions close with 1002 and oversize remains bounded by the shared 32 MiB limit.

## 2027-01-02 Commit live delete mutations after file removal

- File removal is the irreversible storage step; only after it succeeds (or the file is already absent) does `session_delete` discard queued prompts, abort the run, and drop the live entry.

## 2027-01-02 Twelfth whole-repository audit verification

- All 16 findings are fixed with focused regression tests and synchronized docs; Windows cross-check, static-musl release build/deployment, legacy-brand check, clippy, and full workspace tests passed.
