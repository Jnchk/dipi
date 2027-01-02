# AGENTS.md — Project-wide working agreements

These are reusable requirements derived from user feedback. They apply to all future
changes in this repository unless the user explicitly overrides them.

## Scope and safety

- **Supported platforms (Linux, macOS, Windows)**: the terminal TUI, `dipi serve`,
  local IPC, remote `--host` client, and embedded CLI/RPC modes must build and work on
  Linux, macOS, and Windows with identical TUI presentation, layout, keybindings,
  mouse/paste semantics, fold behavior, and JSON protocol. Do not regress a platform
  when changing shared code; add cfg-specific code only at OS boundaries.
- **TUI-only interactive scope**: the browser Web UI page/client (`web_ui.html` and
  `/` HTML response) was removed per user request; the TUI is the only interactive UI
  for now. **Retain the `dipi serve` HTTP/WebSocket server interface** (`--http`/
  `--listen`, `--token`, `/health`, `/ws`, token auth) for remote TUI clients
  and remote protocol access; do not reintroduce a browser Web UI page/HTML unless
  explicitly requested.
- External reference repositories and running system services are read-only. Never
  modify or restart existing services (`mcp-gateway` port 8930, nginx/systemd) or
  running `dipi` processes; do not modify the real `~/.dipi` configuration/session
  files in tests. `dipi`'s own agent directory defaults to `~/.dipi`
  (`DIPI_AGENT_DIR` / `--agent-dir` override); do not store API keys as plaintext in
  config files — reference environment variables or `!command` helpers (e.g.
  `systemd-creds --user` encrypted credentials).
- All tests must use temporary directories/HOME/ports (20000+ preferred) and mock
  providers/MCP servers; never call paid or real model APIs.
- Do not add `todo!()` / `unimplemented!()` or placeholder implementations on core paths.
- Keep extension-system boundaries modular; do not hardcode extension logic into the
  agent loop.

## TUI look, language, and layout

- **All TUI UI text must be English** (summary labels, progress/status messages, hints,
  errors, notifications). Content produced by models/users may be any language. The
  copy confirmation is English too: `Copied selected content`.
- **Header/input-footer split**: the top header is a branding bar showing only
  ` dipi <version>` (app name and version); it never shows session name, cwd, model,
  thinking level, context usage, activity status, attachments, or transient hints.
  The active session is identified only by the left sidebar. Cwd, model, thinking level,
  and context usage live in the dedicated fixed **input footer** that is part of the
  input box: directly below the editor and above the retained key-hints footer, using
  the bordered main-content width. The key-hints footer stays fixed at the bottom and
  no longer carries activity status on the right. Do not show any attachment summary
  message (no `📎 N attachment(s)`) in the header, footers, or notifications.
- **Notification Center**: all transient UI feedback lives in one floating overlay
  anchored top-right, independent of layout and covering underlying bars/content (it
  never shifts transcripts, sidebars, footers, or hit boxes). It uses margin 1 row from
  top and 2 columns from right, a dark card background (`48;5;236`), and notification
  pills right-aligned with width determined by their text length (CJK-aware wrapping,
  max pill width 44 clamped to terminal). Each pill is
  `▌ <text> ▐` with 1-cell colored rectangles on both sides and 1-space padding; a
  1-column blank gap separates stacked notifications. Active notifications are stacked
  newest-first: a new notification appears at the top and pushes older ones downward;
  when one expires/is removed, remaining ones compact upward preserving order.
  - Levels/colors/timeouts: Success `38;5;114` (copied notice, 3s); Info
    `38;5;183` (layout/action feedback/status messages, 4s); Warning `38;5;220`
    (pending count, confirmations, 4s); Error `38;5;203` (failed/error messages, 6s).
    Status-message classification uses Error when the lowercased text contains
    `failed`, `error`, `invalid`, `cannot`, or `unable`, Warning when it starts with
    `Pending:`, `Confirm`, `Waiting for your answer`, or `Deleting session`, and Info
    otherwise. An empty status message removes the Status pill. Do not emit hover/drag
    hint notifications for draggable scrollbar/dividers.
  - Repeated updates of the same key replace the existing notification and move it to
    the top. Notification overlay content is non-interactive; underlying mouse hit
    testing/scroll/editor behavior is unchanged.
  - Layout changed/saved messages, transient `status_message` feedback, and the
    copied notice (`Copied selected content`) all render here. Hover/drag divider and
    scrollbar events remain active for dragging and visual feedback, but emit no
    `Drag to ...` notification hints.
  - Action feedback (delete/reload/rename/cwd/attach/workspace-name/model/thinking/
    retry/session switch errors and similar success/info/warning/error messages)
    goes through Notification Center keys (`Action`, `Retry`) preserving levels/TTLs
    (success 3s, info/warning 4s, error 6s) and must not add `Entry::Info` transcript
    rows. Compaction progress/results/failures are shown in the chat transcript
    instead (see compaction display rule below). Long list/help/context/session detail
    outputs (`/help`, `/sessions`, `/models`, `/skills`, `/mcp`, `/context`,
    `/session`, attachment lists) remain transcript `Entry::Info` rows; historical
    `Entry::Info` entries still render for compatibility.
- **Input footer fields and responsive layout**: the input footer sits directly below
  the editor, followed by one permanent blank gap row before the key-hints footer
  (that gap row is part of the input-block height and counts toward the transcript
  height calculation). The footer has symmetric 1-cell horizontal padding inside the
  bordered main content
  (occurring in the left and right border gaps); fitting and compression use the
  remaining inner width (`main_w - 2`). Left group is `cwd | status`; right group is
  `model | <level> | context` (thinking displays only the level value, e.g. `high`,
  without a `thinking:` prefix; cwd uses the existing `~`-shortened display; model
  shows its configured display `name` when it differs from the id, otherwise falls
  back to `provider/model-id`; context uses `ctx <percent>% <used>/<window>` and shows
  `ctx -` when unavailable).
  - Colors: paint all input-footer rows with a subtle dark background band
    (`48;5;236`); cwd `38;5;81`; active status text `38;5;220`; Idle `38;5;109`;
    model `38;5;183`; thinking level `38;5;215`; separators `38;5;60`; context
    dynamically colored by usage: `38;5;114` below 70%, `38;5;220` from 70% to
    below 90%, `38;5;203` at 90%+, and `38;5;109` when unknown. Do not render the
    input footer in the same plain DIM gray as the key-hints footer.
  - Wide widths: single line, left group flush-left, right group flush-right, with a
    blank flexible middle and at least 2 cells gap. Decide height using the widest
    active status so the row count does not jump on status changes.
  - Narrow widths (full groups + max active status do not fit): two-line fallback
    inside the input footer: line 1 left group (left-aligned), line 2 right group
    (right-aligned). Never use more than 2 rows.
  - Compression priority when still too narrow: truncate model first (trailing `…`),
    compact context to `ctx <percent>%`, keep cwd tail with a leading `…`
    (e.g. `…/workspace/dipi`), keep status icon + label over the scanner (drop scanner
    only as a last resort), and finally truncate the status label while preserving its
    real icon. Never overflow horizontally.
- **Activity status is real icon + label**: status is fixed in the input footer (never
  a scrollable transcript line, never hidden by scrolling). Use real pictorial/emoji
  icons, not bare geometric fake icons (do not use `◌`/`◎`/`✎`/`●`/`▶` for activity
  status); each active state is `<icon> <label> <scanner>` while settled/idle is
  `💤 Idle` without a scanner. There are no separate executing statuses/arrows; tools
  actually running keep the corresponding Calling status:
  - `💤 Idle` (no generation or tool running)
  - `⏳ Waiting for model` (immediately after submit / between turns before content)
  - `🤔 Thinking` (streaming thinking blocks)
  - `💬 Generating response` (streaming assistant text)
  - `💻 Calling command` / `🔌 Calling MCP request` / `📝 Calling file edit` /
    `⚙ Calling tool` (streaming tool-call arguments or tool actually running)
  - Status precedence: a running tool entry wins; otherwise only streaming phases show
    activity, chosen from the current latest assistant message's blocks in reverse order
    (text → Generating, thinking → Thinking, tool call → Calling category). Earlier
    completed tool calls accumulated in the same multi-turn phase must never mask a new
    assistant's thinking/content status. Settled phases show `💤 Idle`.
- **Show an explicit initial state** immediately after prompt submission before any
  model event arrives (`⏳ Waiting for model` + scanner in the input footer), and again
  while waiting for the next model response after tool execution.
- **Activity status Knight Rider scanner** (opencode-style): each active input-footer
  status block is icon + one space + label followed by exactly one space and 8
  character cells with no spaces between them, using active `■` and inactive `⬝`.
  Frame advance is 40ms; bidirectional path is 8 forward positions, 9-frame right-edge
  hold, 7 backward positions, 30-frame left-edge hold (54 frames per cycle). A 6-step
  warm amber trail (`226/220/214/172/136/94`) fades behind the moving head and inactive
  `⬝` glyphs use a dim gray ramp (235..240). Render the scanner dynamically from the
  cached activity state using the current animation frame; never rebuild the cached
  transcript just to animate it. Do not use `…` in the input-footer status block.
- **Ellipsis spacing**: every remaining UI-generated `…` preceded by text keeps one
  space between the text and the ellipsis (e.g. child fold summary `Thinking …`,
  truncated previews `text …`); leading ellipses like `… N more lines` are unchanged.
  Do not alter model/user content.
- **Tool/command and thinking status colors**: successful commands/tools use `✓` in
  green (`GREEN`); failed commands/tools use `✗` in light red (`38;5;203`) with the
  expanded call text also light red; cancelled commands use `⊘` in light orange
  (`38;5;215`) with cancelled status/call text, and cancelled thinking uses the same
  light orange for its `Thinking [cancelled]` summary/body. Historical `ToolResult`
  command/MCP summaries use the same status icons/colors as live entries (not `↳`);
  `↳` is reserved for result-title lines. Errors remain distinguishable from
  cancelled/aborted outcomes (`Operation aborted`, `Command aborted`, `cancelled`).
- **Add whitespace between distinct elements**: blank lines around fold summary blocks,
  thinking paragraphs, tool calls/outputs, assistant text, progress markers, and phase
  boundaries. Avoid duplicate blank lines and avoid elements sticking together.
- **Transient failure retries**: provider/network failures must not abort a run on
  the first transient error. Classify `ProviderError` with an explicit `retryable`
  flag and preserve it through `ProviderError -> AssistantMessage -> agent retry`:
  reqwest send/body/decode/source-chain errors, DNS/connect/TLS/handshake failures,
  timeouts, stream read/EOF/invalid-JSON errors, HTTP 408/409/425/429/5xx, and
  overloaded/rate-limit/service-unavailable responses are retryable. Permanent errors
  (missing API key, unsupported API type, builder/redirect errors, non-retryable 4xx)
  fail immediately. Use the configured exponential backoff
  (`retry.maxRetries/baseDelayMs/maxAgentDelayMs`, defaults 3/2000/60000), honor
  `Retry-After` up to the max delay, keep aborts working via cancel/`abort_retry`, and
  apply the same retry policy to compaction summarization requests. Backoff is
  `baseDelay * 2^(attempt-1)` capped at `maxAgentDelayMs` (never below the base
  delay), and `Retry-After` is honored capped to the same maximum; retries emit
  `AgentEnd {will_retry:true}` / `AutoRetryStart` / `AutoRetryEnd`; OpenAI-compatible
  SSE `error` events must surface as provider errors (never partial success), while compaction
  retries emit `SummarizationRetryScheduled` / `SummarizationRetryAttemptStart
  {source:"compaction"}` / `SummarizationRetryFinished`. A context-overflow error
  triggers one automatic compaction-and-retry (`reason:"overflow"`) when auto
  compaction is enabled; aborted requests and permanent errors are not retried. MCP
  HTTP calls retry transport/status/body/SSE-read failures as well (3 attempts, 100ms
  delay); tool/MCP errors remain tool results so the agent loop can continue.
- **Global queue delivery modes**: `steeringMode` and `followUpMode` in
  `<agent_dir>/settings.json` are global settings for all sessions, each accepting
  `"one-at-a-time"` (default; drain one queued prompt per loop iteration) or `"all"`
  (drain all currently queued prompts of that kind together in order). Invalid values
  fall back to `"one-at-a-time"` with a settings diagnostic. `AgentSession::new`
  initializes its queue modes from `Settings`; existing runtime RPC setters
  `set_steering_mode`/`set_follow_up_mode` remain available as per-session overrides
  and `get_state` reports the active modes. Steering still takes priority over the
  follow-up queue.
- **Pending steer/queue prompt strips**: while streaming, pending steer/queue messages
  render as compact full-width orange prompt strips (`PROMPT_STYLE` / `48;5;215` dark
  bold text) at the bottom of the chat window, between the transcript viewport and the
  input separator. They reserve rows (pushing the transcript viewport upward) rather
  than overlaying it. Each strip has no blank padding rows inside; text wraps CJK-aware
  to the main content width with a 6-column `steer ` / `queue ` prefix and a clickable
  ` [✕]` cancel button right-aligned on the first line; one blank row separates
  consecutive strips. New pending prompts append at the bottom (older ones shift up).
  Show/submit at most 5 pending prompts total: a 6th streaming steer/queue submission
  is rejected with an error notification (`Cannot queue: pending limit reached
  (max 5)`) and keeps the editor/attachments intact. Per-prompt cancel sends
  `cancel_queue_item {kind:"steer"|"queue", text}` (text-based removal avoids index
  races) and the server emits QueueUpdate. Remove the old `Pending: N steer · M queue`
  notification text; clear pending state on session switches/load_history and resize
  layout calculations (transcript viewport, scrollbar, divider hit row, editor max
  rows) for the reserved pending rows.
- **Footer bars**: always keep the fixed key-hints footer at the bottom (plus
  streaming abort hint); it holds no activity status and no bottom-jump text button.
  The input footer above it keeps the icon+label activity status always visible
  regardless of transcript scroll; transient status messages belong in the
  Notification Center overlay, not replacing either footer or the header.
- **Transcript scroll follow and jump-to-bottom**: `PgUp`/`PgDn` scroll the transcript
  by 10 rows per keypress and mouse wheel scrolls by 3 rows (a wheel over the sidebar
  scrolls the session list by 3 rows instead). Scrolling up pins the absolute viewport
  top (`scroll_pin_top`) so newly arriving transcript content grows below without
  moving the visible lines; scrolling down to or past the maximum top restores
  follow-bottom mode. `Ctrl+G` or `Ctrl+End` (CSI `1;5F` or `1;5~`) and clicking the
  standalone `[↓]` button floating inside the chat window at the bottom-right
  (3 columns wide, 1 cell bottom padding and at least 2 cells right padding from the
  right border; rendered only while not following and suppressed under
  modals/autocomplete) jump to bottom and resume following. The button is outside
  transcript text, the scrollbar gutter, the right border, and fold hit rows; its
  rectangular hit area is column-exact and clicks there take precedence over
  transcript selection/fold hits. Submitting a prompt, creating/switching sessions,
  `/clear`, and scrollbar drag-to-bottom also restore follow-bottom mode.
- **Main content width and right reserve**: the right sidebar region defaults to
  **32 columns including its vertical border** (no longer a hard cap — users may drag
  it wider while the main content floor is preserved); all remaining available width
  goes to the main content column (no fixed 100-column main cap). On narrow terminals
  the reserve shrinks/disappears to keep at least ~64 columns for main content when
  possible. Body rows render a gray right `│` border immediately after the main
  content column, matching the sidebar separator style on the left; the columns beyond
  it hold the right sidebar: current-session **active** capabilities only (data from
  `session_inspect.activeSkills`/`activeMcp`), i.e. skills injected into the system prompt
  (`!disable_model_invocation` and `read`/`bash` selected) and connected MCP servers
  with active tools in `selection.mcp_active` — never all enabled config items. Top
  groups `Skills (N)` / `MCP (N)` use `▾`/`▸` and are clickable (column-exact hit
  outside the right divider's 2-column hit zone) to collapse/expand, hover highlights
  the header, names truncate with `…` for narrow widths, empty groups show `(none)`,
  and mouse wheel over the right panel scrolls its rows; reload/session changes
  refresh it. Transcript rendering reserves the rightmost 1 column
  of the main content area as a scrollbar gutter inside that border (transcript wrapping
  uses the remaining width), while editor lines, input separator, autocomplete overlay,
  and cursor clamping use the bordered content width; the input footer uses the
  bordered main-content width, while header and key-hints footer remain full-width
  status bars.
- **Mouse-draggable layout**: SGR mouse tracking includes motion (`1003`) for hover.
  Both vertical `│` dividers and the horizontal line above the input are draggable.
  Vertical divider hit zones expand two columns into the **non-main side only** (left
  divider: border + two sidebar columns; right divider: border + two right-panel
  columns), so clicks on main content near a border never start a resize; the
  horizontal input separator is hittable only on its exact 1-cell visual row (never on
  the first editor row or the last pending-prompt row, so copying the first input line
  and canceling the bottom-most pending prompt both work). Hovering a
  draggable line still replaces the glyph at the pointer with `↔`/`↕`, and hover/drag
  events still update this state, but no Notification Center hint is emitted. Vertical
  divider hit-testing only applies on body rows (`y` from 2 through `rows - 1`, never
  the header or footer). Default sidebar width is 28 columns at `cols >= 100`, 24 at
  `cols >= 78`, 20 at `cols >= 62`, and hidden below 62 columns. Sidebar width clamps
  to 8–60 columns (and at most `cols - 3`), right reserve defaults to 32 columns,
  right width is at least 1 and capped so main content keeps the 64-column floor when
  possible, and input height is 1..rows-4 rows (further capped by input/footer/pending
  rows); all persist in the `layout` object of `<agent_dir>/tui-state.json`
  (version 1, atomic temp-file+rename writes). The separate legacy layout file is
  not read or migrated; only `tui-state.json` is authoritative.
- **Transcript scrollbar**: render a 1-column vertical scrollbar in the rightmost main
  content column (inside the right `│` border), visible only when the rendered
  transcript exceeds the transcript viewport height. Use a dim gray `│` track
  (`38;5;238`) with a proportional bright `█` thumb (`38;5;250`, minimum 1 row,
  bottom-aligned when following bottom), turning `BOLD_CYAN` on hover or drag. Mouse
  press on the thumb starts a drag preserving the grab offset; press on the track jumps
  the thumb center to the pointer and continues dragging. Dragging maps the pointer row
  (clamped to the track) back to the transcript top; dragging to the bottom resumes
  follow-bottom mode. Hover/drag still highlights the thumb and drives dragging, but no
  `Drag to scroll` hint notification is emitted; the footer stays unchanged. Scrollbar presses take precedence over text selection/click, the
  scrollbar gutter is excluded from main-pane text selection bounds, and autocomplete
  overlay rows hide the scrollbar column and are excluded from scrollbar hit testing.
  Scroll state is transient (not persisted).
- **Per-session prompt input drafts**: sessions must not share the editor or pending
  attachment state. Before switching sessions (sidebar click, `/resume`, Ctrl+N,
  `/new`), save the current session's editor draft (text + cursor) and pending
  images/text files; after the session key changes, restore that session's draft or
  clear the editor/attachments for a new session. Switching away and back must restore
  each session independently, and prompt history navigation state resets on restore.
- **Prompt input wrapping and transcript prompt box**: the input editor wraps by
  terminal display width (CJK-aware) and auto-grows up to 8 rows (manual height override
  from the horizontal divider wins). Transcript user prompts use a `>>> ` prefix and a
  full-width light-orange background box (`48;5;215` with dark bold text, padding rows
  above/below) so each prompt separates chat turns visually. User prompts longer than
  6 visible content rows (CJK-aware wrapped lines, including the image-attachment
  status line) collapse by default to 5 rows plus a `    ▸ … N more lines` hint
  (adding `[N image(s)]` when the image row is hidden, shrinking words on narrow
  widths); clicking any prompt box row toggles expansion for that entry index
  (`prompt_overrides`), reset on history reload/`/clear`. Expanded prompts render the
  full wrapped content for selection/copy; collapsed prompts only contain visible rows.
- **No default max-turn cap**: `maxTurns` is optional; by default conversations run
  naturally until the model finishes or the user aborts/stops.
- **Abort/queue semantics**: aborting the current assistant turn/tool stops that turn
  (assistant persisted with aborted stop reason), then queued steering prompts are
  drained first and followed by queued follow-up prompts, continuing the same run so
  queued messages are never stranded; each continuation gets a fresh cancel token so
  a later abort still works, and the final `AgentSettled { aborted }` remains true
  if any abort occurred. With no queued messages abort settles immediately.
- **Readable contrast on dark terminals**: do not use dark ANSI magenta/purple + DIM for
  thinking; use a readable light color (currently 256-color `183`). Avoid overly dim
  low-contrast text for important content.
- **Owner-private data files**: session directories are created `0700` and session JSONL files, bash live/full-output temp files, and MCP full-output temp files are created `0600` on Unix (`dipi_ai::util::ensure_private_dir` / `write_private_file` / `append_private_line`); never rely on default umask for files containing prompts, tool output, or secrets.
- **Secret redaction for logs and errors**: use `dipi_ai::redact::redact_sensitive`
  before writing logs/diagnostics/error text: Authorization/X-API-Key headers,
  Bearer tokens, `token=`/`token:` query/field values, API keys/access tokens
  (`apiKey`, `api_key`, `token`, `access_token`, `password`, `client_secret`), JSON
  `data` payloads, data-URI `;base64,` payloads, and long (>=32-char) opaque
  token/base64 runs become `<redacted>`. MCP log lines are redacted before writing;
  setup diagnostics, remote server error frames, CLI/server stderr diagnostics,
  transcript Info entries and Notification Center/status text are redacted so
  errors remain copyable without leaking secrets. `dipi serve` never prints the raw
  HTTP token to stdout (points at the token file / `--token` instead). Keep
  attachment base64 out of logs.
- **Supported terminal matrix**: README documents the support matrix for Linux terminals,
  macOS (iTerm2/WezTerm/kitty and Terminal.app), Windows Terminal, SSH/remote, tmux, and
  dumb/`NO_COLOR` modes with capability degradation and tmux/Windows Terminal key
  configuration; keep it synced with parser/capability changes.
- **Terminal capability detection/degradation**: shared
  `dipi_client::terminal_caps::{TerminalCapabilities, ColorDepth, degrade_ansi_colors}`
  detects `TERM`/`COLORTERM`/`NO_COLOR` with `DIPI_COLOR_DEPTH`, `DIPI_SYNC_OUTPUT`,
  `DIPI_BRACKETED_PASTE`, `DIPI_MOUSE`, `DIPI_OSC52`, and `DIPI_OSC8` overrides
  (`TERM=dumb` disables color/sync/paste/mouse/OSC52/OSC8). On Windows, after
  `NO_COLOR`/`TERM=dumb`/`DIPI_COLOR_DEPTH` handling, Windows Terminal
  (`WT_SESSION`/`WT_PROFILE_ID`) defaults to `TrueColor` and other Windows consoles
  default to `Ansi256`, so model/thinking/footer colors work without setting
  `TERM`/`COLORTERM`. When `osc8=false`,
  rendered frames strip OSC 8 sequences while preserving visible plain link text. TerminalGuard setup/teardown only emits
  bracket-paste/mouse modes when enabled; render omits synchronized-output escapes
  when disabled, degrades SGR colors to ANSI16 or strips color for mono while
  preserving non-color attributes, and copy actions use `DIPI_CLIPBOARD_COMMAND`
  (piped via `sh -c` / `cmd /C`) as an optional fallback when OSC 52 is disabled,
  reporting `Copy failed: ...` if neither is available or the command fails. TuiApp defaults to `TerminalCapabilities::full()`
  for unit tests; `run_tui` applies env detection.
- **Transcript terminal-control safety**: all model/user/tool/history/Info content is
  sanitized before terminal output: C0 controls render as Unicode control pictures
  (`ESC` -> `␛`, `BEL` -> `␇`, etc.), DEL -> `␡`, C1 -> `�`, tabs expand to four
  spaces, and newlines become `␊` at the final ANSI boundary; raw ESC/OSC/CSI from
  content is never emitted (only renderer-generated SGR/OSC 8 sequences and validated
  links). Editor input drops control characters on insert/paste, notification text
  is sanitized, and selection copy decodes C0 control pictures back to the original
  content bytes (so copy preserves source content while display stays safe).
- **CJK / IME correctness**: all cursor columns, wrapping, truncation, padding, and
  horizontal scrolling must use terminal display width (`unicode-width`), not Unicode
  scalar/byte counts. Keep the cursor visible and leave room for IME preedit.
- **Avoid screen flicker**: render via row-level diff; never clear the whole screen per
  frame; clear only on startup/resize; wrap updates in synchronized-output escapes;
  cache transcript formatting; coalesce/ throttle redraws (currently 8ms frame interval,
  sidebar spinner 160ms) while keeping streaming summaries fresh.
- **Input handling**: read stdin consistently from the raw fd (do not mix buffered
  `std::io::stdin()` with `poll`/`libc::read`), so escape sequences and mouse reports never
  leak as literal characters. Support `DIPI_TUI_ESC_TIMEOUT` (positive milliseconds,
  default 60ms), SGR mouse press/release/drag/motion/wheel reports, PgUp/PgDn
  scrolling, bracketed paste (up to 10 MiB; without a 201~ terminator it ends at 2s
  timeout), and left-click on fold summary rows. `Home`/`End` (`CSI H`/`F` or
  `1~`/`4~`, plus Shift variants `1;2H`/`1;2F`) move within the current editor
  line; `Delete` deletes forward; `Ctrl+Z`/`Ctrl+Y` undo/redo editor edits,
  `Ctrl+Left`/`Ctrl+Right` (`CSI 1;5D`/`1;5C`) move by word,
  `Shift+Left/Right/Up/Down` (`CSI 1;2C`/`D`/`A`/`B`) select editor text with
  visual highlight (typing/newline/Backspace/Delete replace or delete the
  selection; `/copy selection` copies it; undo stack records each edit and clears
  on submit);
  `parse_escape` accepts SS3 `ESC O A/B/C/D/H/F`; CSI parser accepts xterm
  `1;5C/D` and rxvt `5C/D` for Ctrl+Left/Right, rxvt `2A/B/C/D`/`1;2A/B/C/D` for
  Shift+arrows, rxvt `7~/8~` and SS3 `H/F` for Home/End, and `5~/6~` for
  PgUp/PgDn. Enhanced keyboard protocol is intentionally not enabled; `Ctrl+J`
  inserts a newline (extended/CSI newline forms remain parsed opportunistically but
  are not advertised or relied on). `Ctrl+E` (`0x05`) is the primary streaming queue
  key (single legacy byte, safe over SSH; `Ctrl+S` must not be used); compatible
  `Ctrl+Enter`/`Alt+Enter` extended sequences remain parsed as aliases.
  `Ctrl+P` cycles the model, `Shift+Tab` cycles thinking level, `Ctrl+R` pre-fills
  `/name `, `Ctrl+N` starts a new session, `Ctrl+G`/`Ctrl+End` jumps to bottom,
  `Ctrl+O` toggles visible folds, and `Ctrl+Q` quits/detaches. `Tab` outside an active
  autocomplete inserts two spaces. Skill slash commands use the skill's bare name
  (`/name [args]`; completion label `name [skill]`); `/skill:<name>` is no longer
  accepted; built-in commands win name collisions, and skills take precedence over
  prompt templates with the same name (skills are emitted first in `get_commands`).
  `Esc` aborts generation only while streaming; when idle `Esc` is a no-op and must not
  clear/cancel the editor input (still closes autocomplete and cancels modal dialogs).
  Idle `Ctrl+C` clears a non-empty draft; empty `Ctrl+C` quits. The idle footer omits
  `Esc abort`; the streaming footer keeps it.
  Up/Down: multiline cursor movement happens first; history is entered only when the
  cursor is on the first line (Up) or last line (Down). First Up shows newest history
  while saving the current draft; repeated Up walks older and wraps from oldest back
  to newest; Down walks newer and past newest restores the saved draft exactly
  (including an empty draft = blank input).
  Autocomplete (`/` and `@`) overlays the bottom transcript rows above the editor
  (up to 12 visible items, up to 50 candidates) without shrinking/reflowing the
  transcript or shifting history rows. Slash completion opens only when the trimmed
  line starts with `/` and the current token has no whitespace; `@` opens file
  completion at the token start; plain tokens containing `/` or starting with `.`
  complete by prefix. `Enter` on slash completion accepts and executes the command;
  `Tab`/click accepts into `/name ` without executing; file completion inserts the
  path without `@` and keeps a directory completion open. Editor rows highlight
  `@path` tokens (an `@` at line start or preceded by whitespace, extending to the
  next whitespace; includes CJK, slash paths, unfinished tokens, spans soft wraps,
  multiple tokens; excludes `user@host`) in light orange (`38;5;215`) via display
  spans only — underlying editor text/wrap/cursor geometry/copy/submission remain
  raw characters with no style escapes. Slash aliases are
  `/file`=`/attach`, `/rename`=`/name`, `/exit`=`/quit`; `/workspace-name <name>`
  sets a persistent session `workspaceName` JSONL header field (`/workspace-name`
  shows current, `-` clears), exposed in `session_inspect`/`session_messages`/
  `session_list` and `/session` and shown in the sidebar as
  `<session name> [<workspace name>]` when set (no suffix when unset; legacy
  sessions default empty); `/compact [instructions]`
  runs the RPC in the background; `/clear` clears transcript, pending attachments,
  fold overrides, and selection and jumps to bottom; `/copy selection raw` copies the
  original Markdown/text source for source-mapped assistant/user transcript rows
  (falling back to screen text for unmapped rows); normal selection copy skips code
  block decoration rows (`╰─ code ─`/`╰─ end code ─`), strips the 4-column `  │ `
  copy prefix (including outer transcript prefix width), and joins wrapped code
  continuation rows with `copy_join_previous`; `/model [pattern]` cycles with no
  argument or matches `provider/id`, id substring, or name substring; `/thinking
  [level]` cycles or validates/clamps; `/detach [n]` uses 1-based image-then-text
  numbering. `/models` prints at most 40 models plus a remaining count.
  **Steer/queue semantics**: while streaming, `Enter` submits with
  `streamingBehavior: "steer"` (delivered after the current assistant turn/tool calls
  before the next LLM request) and `Ctrl+E` submits the
  follow-up queue with `streamingBehavior: "followUp"` (delivered after the current task
  finishes); when idle both submit a normal prompt. `Ctrl+E` is a single legacy byte
  (`0x05`) unaffected by terminal flow control; `Ctrl+S` is never bound. Compatible
  `Ctrl+Enter` CSI-u/kitty (`ESC[13;5u`, keypad `ESC[57414;5u`), xterm
  modifyOtherKeys (`ESC[27;5;13~`), `ESC[13;5~`, and legacy `Alt+Enter`
  (`ESC CR`/`ESC LF`) sequences remain parsed opportunistically. User-facing TUI
  terminology calls the follow-up queue **queue**, never `follow-up`; pending prompts
  render as the strips described above (never as a `Pending: N steer · M queue`
  notification), and streaming footer hints show `Enter steer · Ctrl+E queue`
  (idle/newline hint shows `Ctrl+J newline`). Keep wire/RPC `followUp`/`follow_up`
  names.
- **Markdown support**: render headings, bold/italic/strike, inline code, fenced code
  blocks (verbatim content), links, lists, blockquotes, horizontal rules, and pipe
  tables as aligned box-drawing tables with display-width-aware columns, alignment
  (`:---`, `---:`, `:---:`), auto-shrink to terminal width, and narrow-width fallback.
  Table cells wrap by display width (word-aware for spaces, char-level for CJK/long
  words, combining-mark safe) into multiple aligned row lines; never truncate cell
  content with `…`. Preserve per-line left/center/right alignment, column borders,
  and equal display width for every table row line; columns containing wide
  characters keep a minimum width of 2, and only genuinely too-narrow tables fall
  back to wrapped plain `a | b` rows. Inline/block markup must not leak raw markers
  like `**`, backticks, or `|---|`. Markdown links emit OSC 8 hyperlinks
  (`OSC 8;;<uri> ST` visible text `OSC 8;; ST`) around the visible link spans on
  supported terminals, preserving the plain `text (url)` fallback and keeping
  `RenderedLine.links` display-column metadata independent of visible text so
  copy/selection uses only plain text. Only sanitized `http`/`https`/`mailto` URLs
  without control/whitespace chars generate OSC 8 (`sanitize_osc8_url`); unsafe
  schemes and control sequences in link targets/labels stay plain text. OSC 8 can
  be disabled with `DIPI_OSC8=0|false|off|no`; selection highlighting must pass OSC
  sequences through without counting columns and copy strips them.
- **Model questions (`ask_user`)**: provide a built-in `ask_user` tool (included in
  the default toolset) so the model can ask for confirmation or missing information.
  `question` is required and trimmed non-empty; optional `options` accepts at most the
  first 8 non-empty strings (or objects with `label`/`text`), and blank entries are
  dropped. Only one question may wait at a time (a second call returns an error tool
  result); question id is the tool call id. Answers trim to a non-empty string unless
  `cancelled=true`; empty answers, id mismatches, and no-pending-question answers are
  RPC errors. The tool result is `User answered: <answer>` or an error
  `Question cancelled by user`; aborting/cancelling the run resolves the pending
  question as cancelled. TUI must show a modal/popup with the question and selectable
  options; the **last option is always the user's own free-text input**
  (`✎ Other (type your own answer)`). Support keyboard selection (Up/Down, Enter;
  `Esc` first leaves/clears custom input mode, then cancels), typing/pasting a custom
  answer, and mouse clicks; persist the pending question in `LiveState` so
  reload/attach reopens it; answer via the `answer_question` RPC.
- **Mouse text selection and copy**: support left-button drag selection over rendered
  screen rows (SGR button-event tracking `1000` + `1002` + `1006`), confined to either
  the sidebar pane (left of the sidebar separator) or the main content pane (between
  the left sidebar separator and the right content border, excluding both `│` borders,
  the scrollbar gutter column, and the reserved right region) based on the press
  position, so selection never crosses `│`, grabs the scrollbar, or copies from the
  other pane. Selections starting on input-editor rows include the full bordered
  main-content width (editor rows have no scrollbar gutter). Highlight selected text
  with display-width-aware colors, copy normalized selected text via OSC 52 on mouse
  release, and show an English `Copied selected content` notification in the floating
  Notification Center for 3 seconds. Plain click without drag keeps existing
  fold/sidebar click behavior. Input-editor copy uses the same clean metadata as
  thinking blocks: strip the `> `/two-space line prefix, exclude frame padding,
  preserve real trailing spaces, and join soft-wrapped visual continuation rows
  without inserting newlines while preserving logical newlines. After a finished
  selection inside the input editor, `Backspace` and `Delete` delete the entire
  selected editor range in one action (selections outside the editor clear normally
  and perform the usual editor edit). A plain click without drag inside an input
  editor row places the text cursor at the clicked character boundary: clicks on the
  prefix map to the visual slice start, clicks past visible text map to the slice end,
  wrapped continuation rows map to their logical line offset, CJK left/right cells
  map before/after the character, and clicks outside the bordered main content are
  ignored.
- **Session sidebar list**: the left sidebar lists sessions with one blank row between
  items and one blank row above the `Sessions` heading. The new-session action is a
  right-aligned `+` button on the `Sessions` heading line itself (no standalone
  `+ New session` row); its clickable region is the precise rendered button columns
  (kept clear of the two-column divider drag zone) with matching hover background,
  and one blank row remains between the heading and the first session. Each session occupies a two-row slot whose **entire slot is clickable**
  (title row + its blank separator row) to enlarge the selection target. Hovering over
  any clickable row of a session slot highlights that session row with a subtle
  background (`48;5;238`, combined with reverse/bold for current/unread) so the
  clickable range has immediate visual feedback. Each row shows
  `●` for the current session / `○` otherwise. When `workspaceName` is set, the
  sidebar title renders as `<session name> [<workspace name>]` before truncation;
  unset renders only the session name. While a session is streaming show the
  animated Braille spinner (`⠋`/`⠙`/`⠹`/`⠸`/`⠼`/`⠴`/`⠦`/`⠧`/`⠇`/`⠏`, one full rotation over 10 glyphs, not `[streaming]` text, 160ms per glyph = every 4th 40ms animation frame)
  at the **right edge** of the sidebar row, colored with the input-footer scanner's
  active warm amber (`38;5;226`; reverse-video current rows use the reverse-aware
  `48;5;172` background encoding so dots stay amber on the row background rather than
  becoming a yellow block with dark dots) while keeping the spinner glyphs/rotation
  unchanged; show
  `•` for an unread session there too
  (spinner then `•` when both); reserve a right margin of 2 spaces before the sidebar
  divider (adaptive 1/0 only when the sidebar is too narrow), keep at least one space
  between the title and status group, and never append status icons directly after
  the session name. Unread is client-local and persisted by the TUI in
  `<agent_dir>/tui-state.json` (never in serve state or session JSONL). This is the
  generic top-level TUI state object (so future TUI-local state can be added beside
  `sessions`); currently `version: 1`, `sessions` keyed by `id:<id>` / `path:<path>`
  storing `seenMessages` + `unread`, and `layout` storing `sidebarWidth`, `rightWidth`,
  `inputRows` (the former separate layout file is no longer migrated or read). On startup seed sidebar appearance from the file; a
  persisted entry whose current `messageCount` exceeds `seenMessages` (and is not
  currently streaming/current) becomes unread, and persisted unread flags are restored.
  Sessions with no saved entry are baselined at their current count as read. While the
  TUI is open, a non-current session becomes unread only when streaming ends (turn
  completion) or messages grow while already idle — never on message-count growth or
  transient state transitions during an active stream. Viewing/switching to a session
  clears its unread flag and advances its `seenMessages` cursor; at startup/refresh
  missing entries are pruned when sessions disappear and updates are written atomically
  via temp file + rename. A session still streaming at reconnect shows only the spinner
  until it finishes, then gets persisted unread if not current. Spinner ticks whenever
  the current or another listed session is streaming. The header must not show a
  streaming/idle status word or spinner (it shows only app name/version); streaming
  state is displayed only in the sidebar session rows (and input-footer activity
  status while a turn runs).
  Poll `session_list` (`liveOnly:true`) every 800ms so background session streaming state updates
  without restarting; `session_list` entries include `streaming` and `/sessions`
  prints `[streaming]`/`[unread]` tags too. A persisted `seenMessages` cursor
  rebaselines downward when a session is compacted/rewritten; current sessions advance
  the cursor and clear unread, while non-current entries mirror the in-memory unread
  flag and missing entries are pruned. The TUI display title prefers a trimmed session
  name, then the first non-empty user message truncated to 40 characters
  (`chars().take(40)`), then local creation time `Session MM-DD HH:MM:SS` (invalid
  timestamps fall back to `Session`). When no session is selected, keep the
  same sidebar/header/editor/footer structure but render the centered unattached
  title/shortcuts in the transcript area and reject editor input. Session lists scan all working-directory
  folders under `<agent_dir>/sessions` recursively (newest first), so every launch cwd
  sees the same sessions; unnamed sessions show first user message, or a
  creation-time label (`Session MM-DD HH:MM:SS`) when empty — never a session-id/UUID
  prefix that stays identical across newly created UUIDv7 sessions.
- **Application icon assets**: `assets/` holds the self-drawn MIT-licensed pixel-art
  `pd` icon (`dipi-icon.svg`, `dipi-icon-16/32/256.png`, `dipi.ico`, `dipi.rc`,
  `generate_icon.py`). Keep icon generation stdlib-only and do not introduce
  third-party restricted artwork; `crates/dipi-cli/build.rs` embeds the ICO resource
  into Windows `dipi.exe` via MinGW `windres` when building Windows targets without
  affecting Linux/macOS builds or adding heavy build dependencies.
- **Focus/terminal cleanup**: restore raw mode, cursor visibility, mouse tracking,
  bracketed paste, and leave alternate screen on exit (RAII guard); cancel active work
  cleanly on exit.

## Collapsible process, phases, summaries, and status

- Thinking and tool-call/command/MCP processes are **collapsed by default**; default view
  shows only concise summary info plus final assistant text.
- **Phases split on user-facing text**: consecutive process activity since the last
  user-facing output forms one collapsible block; assistant text is displayed **below**
  its fold block. Later process activity starts a new, non-overlapping fold block.
- **Summary order is fixed left-to-right**; zero-valued categories are omitted from
  the summary (a thinking-only or later text phase must never emit a spurious
  `✎ 0 files modified`), except that an in-flight file tool call with no other stats
  keeps a `0 files modified` placeholder until its result arrives:
  1. modified files (`✎ N file(s) modified`, shown when > 0): count unique normalized
     paths only from successful `write`/`edit` outcomes (`Entry::Tool` status `done` or
     paired `ToolResult` with `is_error=false`); accept object or JSON-string
     arguments; trim paths, normalize backslashes to `/`, resolve `.`/`..` segments
     while preserving absolute `/` roots, collapse duplicate `/`; ignore partial
     streaming args, `(unknown)`, running/aborted/failed calls, and pending calls
  2. commands (`⌘ N command(s)`, shown when > 0; `bash`/`powershell`)
  3. MCP requests (`◎ N MCP request(s)`, shown when > 0; `mcp__*` and MCP resource
     tools)
  4. other tools (`⚙ N other tool(s)`, shown when > 0)
  5. thinking blocks (`◌ N thinking block(s)`, shown when > 0)
  6. tokens (`∑ N tokens`) **always last when a process fold is emitted**
- A pure text-only assistant phase with no process activity emits no fold block at all
  even when it carries token usage; tokens alone never create a summary. Use correct
  English singular/plural labels and compact token formatting (`1.2k`, `1.2M`).
- **Expanded details must follow the chronological timeline**, not grouped by type:
  interleave thinking, tool calls, tool executions/results, and statuses in the order
  they actually occurred. Do not show all thinking first and tools afterwards.
  Historical parallel tool calls must be paired with their matching `ToolResult` by
  `tool_call_id` (render call1 → result1 → call2 → result2 …) instead of listing all
  calls and then all results; preserve a fallback for results without matching ids.
- **Fold blocks can be expanded/collapsed at any time**:
  - Left-clicking a summary row toggles that individual block;
  - `Ctrl+O` expands/collapses only fold blocks currently visible on screen (outer
    phase folds plus visible child thinking/command/MCP/file-edit folds); off-screen
    blocks and their overrides stay untouched;
  - Expanding/collapsing folds emits no status/notification message; keep the toggle
    state/event behavior but display nothing;
  - Expanded details show thinking, tool call arguments/statuses, outputs/errors;
  - Summary arrows clearly indicate state (`▸` collapsed / `▾` expanded).
- **Long expanded blocks and child folds keep headers reachable only while content is
  visible**: when scrolling/expanding pushes an expanded outer fold summary and/or an
  expanded child thinking/command/MCP/file-edit header above the viewport while its own
  summary/body still intersects the viewport, pin each header at the top of the
  transcript area with one blank padding row above it (outer then child, multiple sticky
  headers if both are active). Pinned headers remain clickable to collapse/toggle. Once
  that fold/child content bottom has scrolled above the viewport (so later assistant
  text/next fold content is arriving), stop pinning the old header. Do not duplicate a
  header when its original summary row is already visible.
- **Thinking blocks fold individually**: inside an expanded phase fold, each thinking
  block defaults to a one-line child fold row one step deeper than the outer phase fold:
  `    ▸ ◌ Thinking …` while streaming, `    ▸ ◌ Thinking` when complete, and
  `    ▸ ◌ Thinking [cancelled]` in light orange when aborted (outer phase fold arrow at
  column 2 / icon at 4; child fold arrow at column 4, circle at column 6, label at
  column 8). Clicking the row toggles that individual thinking block; stable per-block
  keys preserve state when `Thinking …` transitions to `Thinking`. Expanded thinking
  body lines show a same-color `·` dot **only on the first rendered line**, aligned with
  the child fold icon column (`◌`, column 6); thinking text starts one space after it and
  aligns with the `Thinking`/`bash` label column (column 8): `      · content...`.
  Continuation and wrapped rows use 8 spaces (`        ...`) with no dot. Cancelled
  thinking uses the same dot/body in light orange.
  Always keep the fixed input-footer activity status (`🤔 Thinking` + scanner) visible
  while thinking is streaming, including when the expanded thinking child fold row also
  shows `Thinking …`; do not suppress it or duplicate it as a transcript text line.
  Expanding an outer phase fold by click does not auto-expand its thinking
  children; `Ctrl+O` toggles only visible fold blocks (including visible thinking child
  rows) as described above.
- **Process/tool indentation and expanded command/MCP/file-edit blocks**: outer phase
  summary has fold arrow at column 2, `✎` category icon at column 4 and summary text
  from column 6. Child thinking/command/MCP/file-edit fold rows are
  `    ▸ ✓ bash(...)` / `    ▸ ✗ bash(...)` /
  `    ▸ ⊘ bash(...)` (arrow column 4, status/category icon column 6, name/label column
  8). Historical `ToolResult` command/MCP rows use the same `✓`/`✗`/`⊘` status icons
  and colors as live entries; `↳` is used only for result-title lines. Collapsed
  summaries preview truncated command/args + output line count. Streaming tool calls
  (`generating`) are folded by default just like running/done blocks and use the same
  stable key across `generating → running → done` transitions. **When expanded, keep a
  compact header without args/output-count note**: `    ▾ ✓ bash [done (82ms)]`,
  `    ▾ ✗ bash [error (82ms)]`, `    ▾ ⊘ bash [cancelled (82ms)]`,
  `    ▾ ⌘ bash [running]`, `    ▾ ⌘ bash [generating]` (historical results use the same
  status icon + `[done]` / `[error]` / `[cancelled]`), followed by
  `      ⌘ bash(...)` / `      ◎ mcp(...)`, `      ↳ bash result:`, and plain
  10-space-indented output lines with **no vertical bar**. Clicking the header/call/result
  line collapses the block again. File tools (`write`/`edit`/`read`) calls/results are
  folded per-call as child folds by default even inside an expanded phase: collapsed
  and expanded headers keep the full `    ▸ ✎ Write file <path> [writing]` /
  `    ▸ ✎ Edit file <path> [editing]` / `    ▸ ✎ Read file <path> [reading]` form
  while streaming (generating) or running; completed states use the normal status
  icon/color (`✓` `[done (duration)]` / `[done]` for historical results, `✗`
  `[error]`, `⊘` `[cancelled]`). Tool timing is measured with `Instant` in the
  agent loop and stored as integer `duration_ms` (truncated `as_millis`); a
  0ms value is genuine sub-millisecond timing and must render as `<1ms`
  (`format_duration_ms`) — never literal `0ms` — while historical `duration_ms`
  remains compatible. `read` still counts as an other tool in phase
  summaries (never as a modified file). Expanded
  file-edit folds keep the same header and render the existing generic streaming
  call/output/result body unchanged; stable per-call keys preserve expansion across
  generating → running → done. Other non-command/non-file-edit tool calls/results stay
  inline with the same icon-column-6 / name-column-8 headers and 10-space output body. Thinking bodies are
  the exception: their first-line `·` dot aligns with the icon column and body text with
  the label column as described above; command/MCP output bodies still have no bar.
- **Clean text copy for code/thinking/output**: selection copy strips UI decoration
  prefixes (code block fence rows carry `copy_skip` and are omitted; code content
  rows carry `copy_prefix_width` including the outer `● `/`  ` prefix),
  from thinking and tool output rows (indent/bar/prefix tracked per rendered line via
  `copy_prefix_width`), preserving the content's own internal indentation; copied text
  must be plain content, not UI scaffolding. Thinking content soft-wrapped by terminal
  width must be rejoined into whole natural paragraphs: mark wrap-continuation rows
  with `copy_join_previous` and concatenate them without adding newlines, while keeping
  source newlines/blank-line paragraph separators; track exact thinking content width
  (`copy_content_ends`) so frame padding is excluded without trimming real trailing
  spaces inside a wrapped line. Other selections keep normal extracted text.
- **Expanded tool/command/MCP calls and results wrap** to terminal display width
  (no truncation with `…`); keep indent/prefix alignment on continuation rows and handle
  CJK display width correctly. Only collapsed summaries/previews may compact content.
- **Per-call command/MCP/file-edit output folding**: inside expanded phase details,
  `bash`/`powershell`, MCP, and file tools (`write`/`edit`/`read`) calls/results are
  individually collapsible rows that are collapsed by default (`▸`/`▾`); clicking
  toggles that call. Long commands are truncated in the collapsed summary but expanded
  view shows the complete command plus wrapped output; file tool rows show the full
  path plus active `[writing]`/`[editing]`/`[reading]` status and keep the same header
  when expanded while reusing current streaming content; other tools stay inline.
- Streaming summaries/status indicators refresh continuously (throttled but frequent)
  as events arrive; usage/tool counts update live when data is available.

## Providers, compaction, tools, attachments, and transport limits

- **Operations (`dipi doctor`, `dipi serve status|stop`, debug logs)**: `dipi doctor`
  reports `[ok]/[warn]/[fail]/[info]` checks for agent dir writability, settings/
  models parsing, default model + provider credentials, MCP config, local serve/token
  file, terminal capabilities, and debug-log status; exits nonzero only on `[fail]`.
  `dipi serve status|stop` control the local daemon via `session_list` (`liveOnly:true`) and `shutdown`
  (exit 1 when not running). Structured debug logs are off by default, enabled by
  `--verbose` / `DIPI_DEBUG_LOG` to `<agent_dir>/logs/debug.jsonl`, `stderr`, or a path,
  emit JSONL (`ts/level/component/event/fields`) and always pass through
  `redact_sensitive`; `--verbose` no longer only implies startup chatter.
- **Server-owned config/credential resolution**: `ModelRegistry::load(agent_dir, api_key)`
  resolves API keys and config values only from the server agent dir (resolved
  `--agent-dir`/`DIPI_AGENT_DIR`, default server home `~/.dipi` on Linux
  `/home/xxx/.dipi`, Windows `C:\Users\xxx\.dipi`) and the server process
  environment/home. `$HOME`/`${HOME}`/leading `~` use the server home; `!command`
  runs with `current_dir = agent_dir` and `HOME` set to the server home, and
  `provider_api_key` never re-resolves against the process cwd. Session workspace
  cwd never affects credential/config resolution (remote TUI local-path workspace
  cwd remains an independent deferred issue). Failed `!command` resolution keeps a
  sanitized diagnostic (exit status + control-stripped/redacted stderr) in registry
  diagnostics and surfaces in `resolve_for_stream` errors instead of the misleading
  `No API key found`.
- **Provider request timeouts**: provider requests use `retry.provider.timeoutMs` when
  set, otherwise `httpIdleTimeoutMs`; the default is 300000ms and the literal string
  `"disabled"` disables the timeout. The same timeout bounds initial HTTP sends and
  SSE idle waits (zero/non-positive values effectively disable it). Compaction
  summarization uses a fixed 300s timeout. Request `max_tokens` is clamped to the
  model's `max_tokens` when supplied.
- **Provider HTTP client reuse**: provider requests share one `OnceLock<reqwest::Client>` (`dipi_ai::api::shared_http_client`) so connection pooling/TLS sessions are reused instead of constructing a client per request.
- **Provider streaming**: all providers must emit streaming events incrementally inside the SSE callback (Google must not buffer raw chunks until stream end). OpenAI-compatible SSE `error` events are errors, never partial success.
- **Provider headers and auth defaults**: central `request_headers` emits identity
  `User-Agent: dipi/<version> (<os>; rust; <arch>)`; OpenRouter targets also get
  `HTTP-Referer: https://github.com/Jnchk/dipi`, `X-OpenRouter-Title: dipi`, and
  `X-OpenRouter-Categories: cli-agent`; NVIDIA targets get
  `X-BILLING-INVOKE-ORIGIN: dipi`; OpenCode targets (provider `opencode`/`opencode-go`
  or host `opencode.ai`) get `x-opencode-client: dipi` and, with a session id,
  `x-opencode-session: <sessionId>`. Session-affinity headers follow the API/compat
  fields (`sendSessionAffinityHeaders`, `sessionAffinityFormat`) and are added in
  dipi's precedence order; configured/caller headers override generated values
  case-insensitively. Anthropic adds `anthropic-version: 2023-06-01` when absent and
  adds `x-api-key` and `authorization: Bearer <key>` independently when each is
  absent (the key may also be supplied via either auth header); Google adds
  `x-goog-api-key` only if absent; SSE endpoints default `accept: text/event-stream`
  only when `accept` is not already set.
- **Thinking clamp and budgets**: non-reasoning models support only `Off`; a
  `thinkingLevelMap` null entry hides that level; `Xhigh` and `Max` are only supported
  when the map explicitly provides a non-null entry for them. An unsupported requested
  level clamps to the next higher supported level, then the next lower level, then
  `Off` if none exists. Default thinking budgets are `minimal=1024`, `low=2048`,
  `medium=8192`, `high=16384` (overridable via `settings.thinkingBudgets`); missing
  model/thinking configuration falls back to `medium` clamped by the model.
- **Compaction settings**: `compaction.enabled` defaults true; `reserveTokens` default
  16384, `keepRecentTokens` default 20000, and `thresholdPercent` default 90 are each
  overridden per model by `compaction.modelOverrides["provider/model"]`, then by the
  global compaction object. Before a model request, auto compaction triggers when
  context tokens exceed `contextWindow - reserveTokens` OR (when thresholdPercent > 0)
  reach `ceil(contextWindow * thresholdPercent / 100)`; a non-positive threshold
  disables only the percentage trigger. Runtime `set_auto_compaction` controls the
  live session. Manual `/compact`/RPC `compact` ignores the threshold and uses
  `force_if_empty`, so short conversations still summarize all visible messages
  (retain-none) instead of failing; custom `/compact <instructions>` is appended to
  the prompt as `Additional focus: ...`.
- **Compaction summarization request**: summarization uses the fixed system/user
  prompts with the projected conversation wrapped in `<conversation>` and any prior
  summary in `<previous-summary>`, sends no tools, passes the current thinking level
  only when the model has `reasoning`, uses a 300s timeout, and caps `max_tokens` to
  `model.max_tokens.clamp(1024, 16384)`. `StopReason::Error`, `Length` (incomplete
  summary), `Aborted`, and any tool call in the summary response are compaction
  errors. Recent context selection accumulates backwards until `keepRecentTokens`,
  keeping the newest valid cut point when the total is smaller than the budget; if
  the cut point is mid-turn, the turn prefix is folded into the same summary.
- **Compaction checkpoints preserve the active system message**: `finalize_compaction` stores the current `SystemMessage` in the compaction checkpoint's `systemMessage` so requests after auto/overflow compaction in the same run still include system instructions; `entry_to_context_messages` projects it before the summary. Checkpoint details preserve prior
  `readFiles`/`modifiedFiles` lists from dipi-created compactions (not `fromHook`
  ones), add paths from assistant `read`/`write`/`edit` tool calls in the summarized
  range, and exclude paths touched by `write`/`edit` from `readFiles`. The summary text
  appends `<read-files>` and `<modified-files>` blocks when non-empty and stores the
  same lists in `details`. Compaction preparation/finalization hold the session lock
  only briefly around the network request; a retained `CompactionSummary` makes
  `estimate_context_tokens` ignore assistant usage at or before the summary timestamp
  (and error/aborted/zero usage), falling back to content-based estimates. Concurrent
  compaction attempts fail with `Compaction already in progress`; prompts submitted
  while compaction runs wait until it ends, and finalization rechecks that the session
  id did not change during the network request.
- **Default tool selection and limits**: default enabled tools are exactly `read`,
  `bash`, `edit`, `write`, `cd`, and `ask_user` (grep/find/ls/powershell require
  explicit enablement). All `session_*` tools are registered but also disabled by
  default; enable with `defaultTools` wildcard/exact entries (for example
  `+session_*`) or `--tools`. `defaultTools` plain entries replace the inherited
  list, `+pattern` appends matching built-ins, and `-pattern` removes matching
  built-ins; `--no-tools` disables all. Agent session-tool calls are additionally
  governed by `settings.json` `sessionControl` (`enabled`, `allowedActions`,
  `allowedTargets`, quotas/limits) as documented in README.
  Built-in truncation defaults are 2000 lines / 50KB (`read` head, `bash` tail),
  100 matches / 50KB (`grep`, 500-char line truncation), 1000 results / 50KB (`find`),
  and 500 entries / 50KB (`ls`, includes dotfiles, directories suffixed `/`).
  Tool batches containing any non-read-only tool execute those mutating tools in
  request order (read-only-only batches stay parallel). `write`/`edit` replace files
  atomically via same-directory temp+fsync+rename preserving target permissions where
  possible. Truncated bash output saves full stdout/stderr to a private temp file and
  reports its path; live output is hard-capped at 64 MiB with a truncation marker and
  `fullOutputLimitReached` detail, using a distinct live-file prefix never pruned;
  `read` streams text lines with bounded memory, reports offset continuation hints,
  rejects a first line exceeding 50KB with a `sed` command suggestion, supports
  `offset`/`limit` and `~` expansion, and detects images by magic/extension
  (png/jpeg/gif/webp/bmp) while rejecting images over 10 MB before loading; images are
  base64-attached only when the model supports image input, otherwise a text
  explanation is returned. `grep` scans files line-by-line with a bounded 1 MB line
  buffer while preserving context output.
  `write` creates parent directories. `edit` applies all `edits` against the original
  file, normalizes CRLF/CR to LF while preserving the file's original line-ending
  style/BOM, and rejects empty `oldText`, non-unique matches, overlapping edits, and
  no-op replacements. Fuzzy matching must apply only to the matched span in the
  original text (never rewrite unrelated whitespace/typographic characters), and
  duplicate detection uses the same matching rule as the applied match. `bash` uses configured `shellPath` only when it exists, falls
  back to `/bin/bash` then `sh`, prepends `shellCommandPrefix` on its own line, injects
  `DIPI_SESSION_ID`/`DIPI_SESSION_FILE`/`DIPI_PROVIDER`/`DIPI_MODEL`/`DIPI_REASONING_LEVEL`,
  supports a finite positive `timeout` up to 2147483.647 seconds with no default;
  explicit session abort cancels all active bash commands, while a cancelled
  connection-scoped `session_bash` cancels only that connection's token/command, kills
  the process group on timeout/abort, and returns `is_error=true` for nonzero exit
  codes. stdout/stderr are drained through a bounded pipe writer into a private capped
  temp file (no unbounded pipe or disk growth) with a bounded preview/capture, so a
  background child holding output handles cannot hang the tool; clean up the temp file
  best-effort (Windows). `grep`/`find` honor the repo's gitignore approximation and `grep` supports
  regex/literal/ignoreCase/glob/context/limit; `ls` includes dotfiles and sorts
  case-insensitively.
- **Attachments**: `/attach <path>` (alias `/file`) takes exactly one path per call:
  matching surrounding quotes (`"..."`/`'...'`) are stripped so quoted paths with
  spaces work; unquoted input uses only the first whitespace-delimited token and
  ignores trailing text; never treat the whole remainder as one path and never parse
  multiple paths/`-- message` in one command (repeat `/attach` to append). Relative
  paths resolve against the session cwd or accept absolute/Windows paths. Image
  extensions png/jpg/jpeg/gif/webp/bmp up to 10 MiB are base64-encoded with MIME;
  other files are read as text up to 512 KiB (truncated, NUL-containing files
  rejected as binary). Failures are short classified messages that keep the real
  path (`file not found`, `is a directory`, `permission denied`, `image too large
  (max 10 MB)`, `binary file not supported`) instead of raw OS error strings. With no
  path, `/attach` lists pending attachments; `/detach [n]` clears all or removes a
  1-based item numbered images first then text. Pending text files are sent before the prompt as
  `<file name="...">\ncontent\n</file>` blocks, images as `{data,mimeType}` prompt
  images; pending attachments clear after send, on new/switch session, and `/clear`.
  CLI `@path` arguments inject `<file name="...">` text blocks and supported image
  content blocks.
- **HTTP/local listener limits and WebSocket**: `dipi serve --http` accepts at most 128 concurrent connections and the local IPC accept loop also caps at 128 (extra connections are dropped); HTTP header/login-body reads are bounded with a 10s timeout. `/ws` validates `Upgrade: websocket`, `Connection: Upgrade`, and `Sec-WebSocket-Version: 13` (400/426 on mismatch), requires masked client frames, rejects masked server frames on the client, and validates protocol/reserved bits; malformed frames get a protocol close (1002). Token-file read/write failures fail HTTP startup cleanly.
- **MCP config validation**: project `mcp.json` override entries validate/normalize `exposure` and `toolExposure` against the same allowed values as standalone server entries; invalid override values produce diagnostics and are not applied.
- **MCP and transport limits**: MCP server timeout defaults to 60s. MCP tool names are
  `mcp__<server>__<tool>` sanitized to ASCII alphanumerics/underscore, max 64 chars,
  with an `_<8 hex>` SHA-256 suffix when too long or colliding; results over 20 KiB
  keep half head/half tail, append a truncation marker, and write the full content to a
  temp `.txt` file. Stdio reader lines are capped at 16 MiB, stdio stderr is
  discarded (no MCP log files), and failed servers stay isolated. HTTP MCP response
  bodies are hard-capped (8 MiB); SSE responses stop when the matching JSON-RPC id is
  found and discard unrelated notifications rather than accumulating them. HTTP MCP
  requests receiving `404` (lost session) clear the session id, reinitialize at most once
  (`initialize` + `notifications/initialized`), and retry the original request once;
  repeated failure returns the error. Server `instructions` are injected bounded
  (4000 chars/80 lines), redacted, and control-sanitized into the MCP system prompt.
  MCP prompts are fetched/cached on connect and reload (`prompts/list` pagination,
  capability-gated, per-server failure isolated), exposed via `/mcp`,
  `session_inspect.mcpPrompts`, the `/mcp:<server>:<prompt> [key=value ...|JSON]` command
  (validated/rendered into editor + images), the MCP system prompt catalog, and the
  default built-in `mcp_get_prompt` tool (bounded/redacted/20 KiB temp-file
  truncation; errors are tool results). MCP resources are not implemented. `dipi serve`
  caps HTTP request headers at 64 KiB and WebSocket payloads at 32 MiB; idle live
  sessions evict after `DIPI_IDLE_SESSION_TTL_SECS` (default 120s, minimum 1s) with
  sweeps every `DIPI_PRUNE_INTERVAL_MS` (default 30000ms, minimum 50ms). `list_files`
  and `search_files` cap at 2000 entries with bounded traversal/top-K sorting (no
  unbounded directory materialization) and skip `.git`, `node_modules`, `target`,
  `.dipi`, `dist`, `build`, `.next`, and `__pycache__`; `read_file` caps at 512 KiB and
  rejects paths escaping canonical cwd or binary files. `find` also streams traversal
  with a bounded top-K result set; `grep` streams files without materializing the tree.

## Cross-platform TUI, serve IPC, and tui.json

- **Local IPC transport abstraction**: `dipi serve` and the TUI use a generic
  newline-delimited JSON byte stream. On Linux/macOS it is a Unix domain socket (same
  paths/permissions as before: `$DIPI_SOCKET`, `$XDG_RUNTIME_DIR/dipi/serve.sock`, else
  `<temp>/dipi-<uid>/serve.sock`, dir `0700`/socket `0600`). On Windows it is a Windows
  named pipe (`tokio::net::windows::named_pipe`) whose pipe name is derived
  deterministically from the configured `--socket`/`DIPI_SOCKET` logical path
  (`\\.\pipe\dipi-serve-<16-hex-hash>`, or a literal `\\.\pipe\...` path used
  directly). Server/client/listener code must live behind cfg-specific types in
  `local_ipc`; shared server/backend code stays generic over `AsyncRead + AsyncWrite`.
  Do not use Unix sockets, `libc`, termios, or Unix permissions outside explicit
  `cfg(unix)`/`cfg(windows)` branches.
- **TUI configuration (`<agent_dir>/tui.json`)**: TUI launch/client behavior belongs in
  `tui.json`, while `settings.json` remains serve/agent configuration and
  `tui-state.json` remains auto-written runtime state (layout/unread cursors). Both
  files resolve under the effective agent dir (honoring `--agent-dir` /
  `DIPI_AGENT_DIR`). A missing `tui.json` is auto-created with
  `autoStartServe: true`, `autoStartServeWithHost: false` (`host`/`token` optional);
  malformed JSON warns and falls back to defaults.
  - `autoStartServe` (default true): if no local serve is listening and no remote host
    is selected, the TUI spawns a detached local `dipi serve` with the same local
    endpoint + resolved agent dir, waits up to 10s for readiness, then connects. The
    daemon must outlive the TUI (Unix `setsid`, null stdio; Windows
    `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW`, null stdio).
    Concurrent auto-starts rely on serve's already-running detection.
  - `autoStartServeWithHost` (default false): when `--host` or `tui.json` `host` selects
    a remote endpoint, do **not** start a local serve unless this is true; a configured
    remote endpoint is authoritative (matching mature agent/CLI behavior).
  - `host`: remote endpoint; CLI `--host` overrides. Accept `host:port` (default
    `ws://`, port 8765), `ws://`, `wss://`, `http://` (ws, port 80), `https://` (wss,
    port 443); default path `/ws`.
  - `token`: remote auth; precedence CLI `--token` > `DIPI_SERVE_TOKEN` > `tui.json`
    token (`$VAR`/`!command` supported via the existing config resolver).
- **Remote host client**: the TUI `--host` mode connects to `dipi serve --http`'s `/ws`
  endpoint (same JSONL frames over WebSocket text frames, client frames masked,
  ping/pong/close/fragmentation handled, `Authorization: Bearer <token>`), so no local
  serve is required; `wss://`/`https://` use `rustls` + platform certificate verifier
  (`rustls-platform-verifier`) with the process-global ring provider. Never fall back to
  an embedded session; on 401 report that the token was rejected. Keep HTTP/WS opt-in
  on the server and never reintroduce a browser Web UI page.
- **Windows TUI terminal layer**: preserve the exact ANSI renderer and key/mouse
  semantics. Enter raw mode by saving console modes, enabling output
  `ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING` and input
  `ENABLE_VIRTUAL_TERMINAL_INPUT` (with `ENABLE_EXTENDED_FLAGS`, clearing echo/line/
  processed/mouse/quick-edit/window input), setting output CP 65001, and using
  `ReadConsoleW` (UTF-16 → UTF-8, surrogate pairs supported) plus `WaitForSingleObject`
  for Esc timeout/paste reads. Restore input/output modes and output CP on exit.
  Terminal size comes from `GetConsoleScreenBufferInfo` (`srWindow`). Recommend Windows
  Terminal / Windows 10+ for full VT mouse/paste support.
- **Cross-platform tool/runtime helpers**: shell resolution must not hardcode Unix
  paths outside `cfg(unix)`: on Windows `BashTool` uses configured `shell_path` (if it
  resolves), else Git Bash `bash.exe` if on PATH, else `pwsh.exe`/`powershell.exe`
  (`-NoProfile -Command`), else `COMSPEC`/`cmd.exe` (`/C`); PowerShell tool executes via
  PowerShell on Windows and keeps the existing Unix unavailable error. Built-in shell
  children use `CREATE_NO_WINDOW`; timeout/abort kills the Windows process tree with
  `taskkill /PID <pid> /T /F` (Unix keeps process-group SIGKILL). `!command` config
  helpers use `cmd /C` on Windows (POSIX `sh -c` elsewhere). Home lookup and `~`/`~/`/
  `~\` expansion must work with `HOME` and Windows `USERPROFILE`/`HOMEDRIVE`+
  `HOMEPATH` in core, tools, skills, MCP, and TUI cwd shortening; TUI state/`tui.json`
  use the resolved agent dir. TUI state/atomic rename has a Windows replace fallback.
- **Tests and builds across platforms**: integration tests must use the platform local
  IPC helper (not raw `tokio::net::UnixStream`) and split streams generically so they
  compile/run on Windows; Unix-only symlink tests stay `cfg(unix)`; shell commands in
  tests must be platform-aware. Verify at least
  `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` (and
  `cargo build --release --target x86_64-pc-windows-gnu` when possible) in addition to
  Linux fmt/clippy/tests; macOS shares the Unix code path. Do not add new heavy TLS/WS
  crates: reuse `rustls`, `tokio-rustls`, and `rustls-platform-verifier` already in the
  lockfile/dependency graph with ring (no aws-lc/OpenSSL/native-tls).

## Session lifecycle, cwd, live state, and shared serve

- Keep `dipi` (TUI) and `dipi serve` as **separate processes**: serve owns
  `AgentSession`, session files, config, MCP, and tool execution; TUI is a thin client
  shell (connects to the local Unix socket/Windows named pipe or remote `--host`
  WebSocket endpoint; never falls back to an embedded session; fails clearly when the
  daemon is unavailable). On a local endpoint it auto-starts a detached `dipi serve`
  when `tui.json` `autoStartServe` allows it (see the cross-platform section). `-p`,
  `--mode json/rpc` stay embedded. A local user service can run `dipi serve` via
  `systemctl --user` (see `packaging/dipi-serve.service`) with UDS only and no TCP.
- Same user/environment TUIs share the same serve; independent sessions by default,
  same live session shared via session id/path with event broadcast and single-writer
  session JSONL. Remote TUI detach (Ctrl+Q) must not abort shared generation; explicit
  Esc/Ctrl+C abort does.
- **Unattached TUI startup and pre-attach protocol**: interactive TUI startup without
  explicit session selection (`--session`, `--session-id`, `--fork`,
  `-c/--continue`, `-r/--resume`, `--no-session`, `--name`, or an initial prompt)
  must not create/attach a session. The connection sends `init_client {options,cwd}` and
  keeps only launch options/cwd plus no view subscription; `session_list` works
  unattached, `session_create` creates a fresh session from launch defaults,
  `session_open` loads/opens an existing session, and `session_view_subscribe`
  selects the displayed session. Other targeted `session_*` commands may address any
  live session without changing the view. The TUI keeps the normal layout and shows a
  centered title plus session shortcuts (`Ctrl+N` new session in launch cwd,
  `Ctrl+R` resume latest, sidebar click to open) in the transcript area; the editor
  is non-inputtable
  (only sidebar session selection/+New, `Ctrl+N`, `Ctrl+R`, quit, mouse resize/
  selection/scroll work). Selecting an existing session preserves its persisted cwd;
  creating a new one uses the launch/current workspace cwd. Explicit `/new`, `Ctrl+N`,
  the sidebar `+` button, and RPC `session_create` create fresh sessions, and
  new/empty sessions persist their JSONL header immediately. Session lists/resume
  searches still scan all cwd folders recursively under `<agent_dir>/sessions`.
- **Session-scoped events and compaction recovery**: remote event frames carry the
  server `sessionId` and a per-session monotonically increasing `seq`; clients drop
  events whose session id does not match the currently attached session and ignore
  duplicate/out-of-order `seq` values (compatibility: frames without `sessionId`
  apply to the embedded/local backend). Remote connections detect EOF/transport
  close once, fail pending requests with `dipi serve connection closed`, and emit a
  `ConnectionClosed` message so the TUI shows a persistent Connection notification
  and enters capped exponential auto-reconnect (1s,2s,4s,8s,10s cap, retrying until
  success/exit; local `autoStartServe` may start a detached serve; drafts/attachments
  are preserved; manual `/reconnect` retries immediately) and restores the snapshot
  on success; reconnect opens the session with `session_open` and subscribes with
  `session_view_subscribe`, performing a full snapshot reload (`session_messages`
  messages + `liveState` including partial assistant, active tools, question,
  compaction status, and structured `steeringItems`/`followUpItems` queues), which is
  the fallback when incremental replay is unavailable. Compaction progress/results are tracked in
  `LiveState.compaction` (`CompactionStatus` with a unique id, reason, status
  `running`/`done`/`cancelled`/`error`, tokens before/after, error message),
  exposed by `session_inspect` and `session_messages.liveState`, and persisted as a
  `compaction_result` JSONL entry after each completion (ignored by context
  projection). Compaction display is transcript-based (never Notification Center):
  while running, the bottom transcript line shows an animated Braille spinner
  followed by `Compacting ...` (`<glyph>   Compacting ...`, aligned with the
  completion header); the editor accepts typing/editing but `Enter`/`Ctrl+E` prompt
  submission is blocked and preserves the draft (slash commands still work). On
  success, the running line is replaced by a compaction summary transcript item with
  header `✓   Compaction complete: <before> → ~<after> tokens` (or `... tokens before`
  when restored from history) followed immediately by the full Markdown summary;
  the view model emits a `CompactionSummary` item and updates view meta. On live
  error/cancelled transition, append one chronological `✗   Compaction failed: ...` /
  `⊘   Compaction cancelled` transcript entry (it scrolls up above later output;
  snapshots carrying a persisted error status do not re-show/re-pin it at bottom).
  Switching sessions or restarting serve restores the summary/status, never a stuck
  failure line; stale/old-session events never leak into a newly attached session.
  Compaction success still persists its normal `compaction` summary/checkpoint,
  which continues to be automatically injected into model context as a
  `CompactionSummary` message (no manual re-injection needed).
- **Switching/new sessions must not abort a running session**: the hub keeps separate
  `SessionEntry` objects; `session_create` creates a fresh entry, and `session_open`
  attaches an existing live entry (canonical id/path match) or opens the saved file
  into a new live entry; `session_view_subscribe` changes only the requesting
  connection's viewed session (unsubscribe old broadcaster, subscribe target) without
  affecting session execution. The old `AgentSession` keeps running in the background
  and must not persist `Request was aborted`. New sessions inherit the current
  dynamic cwd unless `/new <dir>` overrides it. TUI discards queued stale events when
  session id changes.
- **Delete current session (`/delete`)**: `/delete` with no argument opens a
  confirmation modal for the current session with side-by-side buttons `[ Cancel ]`
  and a red `[ Delete session ]` (`Cancel` selected by default; arrows/Up/Down/Tab
  switch, Enter activates, Esc/Ctrl+C/`n` cancels, `y` confirms, mouse clicks a
  button's column range and activates it immediately) — never delete immediately. On
  confirm, abort current generation if streaming, refresh `session_list`
  (newest-first), switch view to the most recently active other session via
  `session_open` + `session_view_subscribe` (or `session_create` + subscribe if none
  remains), then call `session_delete` for the old path/id so the server never
  deletes a currently viewed entry. Remove the old session's draft, discard queued
  old-session events, let sidebar/state sync prune its TUI state entry, and load the
  new active session snapshot. `/delete <n|id|path>` keeps its direct explicit-target
  deletion behavior.
- **Live snapshot for late-attached TUI**: `AgentSession` tracks `LiveState`
  (`streaming`, partial assistant message, running/done tools) from emitted events and
  `session_messages` returns `messages + liveState + isStreaming`. TUI `load_history()`
  merges the snapshot with persisted messages (deduping persisted assistant/tool
  results) to restore sidebar/session streaming state, current assistant updates, running tool
  entries, fold summary (`0 files modified…`), and the fixed input-footer activity
  icon+label (`💻 Calling command`, etc., with scanner) when switching back to a running
  session. A persisted `StopReason::ToolUse` assistant is only restored as streaming
  when at least one tool call lacks a persisted `ToolResult`; otherwise show only the
  single `⏳ Waiting for model` status and never duplicate calling/waiting statuses.
- **Session cwd is a persisted session attribute**: `AgentSession::set_cwd` updates
  `self.cwd`, SessionManager cwd/header, reloads ResourceLoader context/skills/prompts,
  rebuilds system-message `cwd` sections, and rewrites persisted session JSONL
  header/entries. `/cd <dir>` / `/cwd <dir>` and the default-enabled agent `cd` tool
  change the current session dynamically (no restart/new session), emit `cwd_changed`,
  update the TUI input footer (cwd) and `/session`, and subsequent tools/workspace
  RPCs use the new cwd.
  Reopening via `-c/--continue` or `--session` must restore the session's modified cwd,
  not the launch directory. Embedded `AgentSession::switch_session` must also update the
  agent cwd and reload project resources/MCP/selection for the opened session's cwd. Header shows only app name and version; session name/title
  lives in the sidebar. The input footer shows `cwd` (home shortened to `~`), status,
  model (name if distinct, else `provider/id`), thinking level, and context usage
  `ctx <percent>% <used>/<window>`, refreshed after state/session changes;
  `/context` prints detailed usage/remaining/window and `/session` includes cwd/context.
- Transport must stay decoupled from session protocol: newline-delimited JSON over a
  Unix domain socket (Linux/macOS) or Windows named pipe locally; optional explicit
  `serve --http <addr>` enables the HTTP + WebSocket transport using the same
  request/response/event frames for remote clients and the remote TUI (`--host`). Keep
  `--token` / `DIPI_SERVE_TOKEN` / persisted `<socket>.token` auth and `/health` +
  `/ws`; do not serve a browser Web UI page (`/` returns 404). HTTP remains opt-in and
  authenticated — default is local IPC only. Remote access guidance: SSH tunnel or TLS
  reverse proxy; never expose unauthenticated tools.
- Desktop GUI and browser Web UI have both been removed; supported interactive
  interface is the TUI (plus CLI print/JSON/RPC and local-IPC/HTTP-WebSocket serve
  transport) on Linux, macOS, and Windows. Remote TUI clients connect over the
  preserved HTTP/WebSocket endpoint via `--host`; Windows local IPC uses named pipes
  and the Windows Console VT terminal layer.
- Shared session events broadcast to all subscribers; attach returns state/messages
  snapshot; shutdown/connection closure must be clean; use user-private permissions on
  Unix (`0700` dir / `0600` socket/token files), and the current user's default named
  pipe security context on Windows.
- Keep long-lived `dipi serve` memory bounded: unsubscribe connections on close, evict
  idle unattached live sessions (persisted JSONL reloads on demand), avoid cloning full
  entry/message projections on hot stats/header paths, stream JSONL loading, and trim
  glibc free heap after settle/compaction/prune. Treat memory scaling with the actively
  loaded session history as expected.

## TUI I/O architecture (serve snapshot/patch + client view model)

- `dipi serve` owns the authoritative semantic session store per live session:
  `dipi-client::view_model::SessionViewModel` holds stable `ViewItem` ids/versions and
  `ViewMeta` with a monotonically increasing `revision`. Initial
  `session_view_subscribe` sends a snapshot frame atomically with subscription
  registration; subsequent
  updates are `patch` frames (`base_revision`, `revision`, `ops`, `effects`) with
  linear streaming ops (`append_text`, `append_thinking`, `append_tool_args`,
  `append_tool_output`, token updates) and no repeated full message payloads.
- Each subscriber has a bounded publisher queue (128 inputs, 256 output frames) and a
  16ms coalescing window (`~60Hz`): streaming append/token ops merge per item, while
  control ops/effects flush in order before/around control boundaries. A slow client
  that cannot keep up sets a degraded flag and receives a fresh snapshot/resync from
  the authoritative store instead of blocking the agent;
  `session_view_request_snapshot` triggers the same path. Client revision gaps or
  stale/other-session patches are rejected.
- The TUI main loop never inline-awaits network/disk/major parsing: initial loads,
  snapshot/patch application, state/stats/sidebar refreshes, slash commands, attach
  loading, question answers, deletions, reconnects, and prompts all run as background
  tasks reporting via `TuiMsg::Rpc`/events; rendering coalesces at 8ms and input is
  processed first. Session switching/new sessions save/restore drafts and replace the
  transcript from the incoming snapshot; old-session patches are ignored.
- User prompts submitted while idle are shown immediately as a local optimistic
  `Entry::User` with a `clientOpId`; when the authoritative user item arrives the
  optimistic entry is reconciled by text/op tracking and removed to avoid duplicates
  (streaming steer/queue prompts rely on the pending strips, avoiding double display).
  Prompt failures remove the optimistic entry and show an error notification.
  Interactive startup queues all positional prompt messages and sends each subsequent
  message only after the previous prompt settles (via `AgentSettled` event/view effect
  or prompt RPC failure), matching print/JSON multi-message behavior.
- Server wire framing and dispatch: UDS, Windows named pipe, and WebSocket share
  `dipi_client::framing::MAX_WIRE_FRAME_BYTES` (32 MiB); readers enforce it while
  reading (incremental bounded line reader / checked WS frames), oversize requests
  get an explicit error then close, and oversize responses become structured errors.
  Each connection has prioritized byte-budgeted outbound queues (high: RPC
  responses/control; bulk: snapshot/patch with 32 MiB+4 MiB budgets each): bulk
  overflow sets degraded/resync, while high-priority sends wait up to 5s and then
  close with `slow_client_disconnect` logging (never silent response loss); writer
  tasks stop on an explicit connection cancel token and `OutFrame` permits release
  byte budget after writing.
  View snapshot updates use `snapshot_begin`/`snapshot_items`/`snapshot_end` batches;
  `session_messages` supports `limit`/`offset`/`tail` with `total`/`offset`/`hasMore`;
  `session_create`/`session_open` responses omit duplicate full `messages` (clients
  use snapshot or paged `session_messages`). `dipi serve` uses the pure explicit-target
  v2 `session_*` protocol (see "Session communication and control (v2)" below);
  its per-connection ordered normal dispatcher serializes mutations, plus an
  immediate control lane (`ping`, `session_abort`, `session_answer_question`,
  `session_queue`, `session_compact`, `session_view_request_snapshot`,
  `session_view_unsubscribe`, `shutdown`) that bypasses queued/slow normal work;
  long/read-only RPCs run on bounded per-connection (16) and global (64) worker
  pools. `session_compact` calls `AgentSession::start_compaction` and returns
  `{"started":true}` immediately (completion via events/liveState/`session_inspect`;
  embedded `modes` RPC `compact` does the same); `session_abort`/`abort` signal
  cancellation via `signal_abort` and return `{"accepted":true}` immediately. Disconnect cancels connection-scoped
  workers (bash is aborted and its process group killed; read/RPC work is dropped)
  while accepted session work (submitted prompts, detached compaction) continues;
  subscriptions detach and the dispatcher aborts. Debug-log events cover slow/error
  RPCs, frame too large, worker/queue rejection, slow-client disconnect, snapshot
  subscribe counts, and subscriber degraded/resync transitions.
- **Session metadata parsing**: `parse_session_info` streams JSONL lines with a 32 MiB per-line cap (no full-file read or unused message-array collection); catalog scans skip directory/file symlinks and depth-limit recursion; and `resolve_session_path` reads only the first line/header to filter candidate IDs before parsing full info for matches.
- Memory/backpressure invariants: local and remote protocol streams apply bounded
  buffering end-to-end. `dipi-client::ws::WsStream` bridges the socket to bounded
  duplex pipes (256 KiB each way) so a slow consumer stops reading the socket and a
  blocked socket backpressures writers instead of queuing unbounded frames;
  `RemoteSession` uses a bounded outgoing request queue (256) with a drop-guard
  pending map and a default 300s per-request timeout (long `session_bash`/
  `session_wait`/`session_ask`/`session_send` opt out); view frames queue in arrival
  order and are flushed before concurrently arriving frames once a callback installs.
  MCP stdio lines are capped at 16 MiB while reading, serve WebSocket fragmented
  messages at 32 MiB total, bash live output is capped at 64 MiB with a truncation
  marker (bounded rolling tail in memory), and finalized tool/MCP temp outputs prune
  to the 64 newest files without touching live bash files. After compaction,
  `SessionManager` prunes pre-retention entries
  from memory (full JSONL history remains on disk and is lazily loaded for
  tree/fork/entry queries), and the view model replaces old transcript items with
  the projected post-compaction context messages so live server/TUI memory follows
  the compacted working set.
- `dipi-client/src/view_model.rs` is the pure shared model (TUI/GUI reuse); TUI folds
  snapshot/patch items into its existing `Entry`/fold/selection/search rendering
  cache, while unit tests/embedded mode keep `SessionEvent` handling. Snapshot/patch
  meta updates apply to the TUI footer immediately: `ViewMeta.model` (display name if
  distinct, else `provider/id`) and `thinking_level` are applied on every snapshot and
  patch (not only via `session_inspect`), `/model` and `/thinking` RPC results update the
  footer directly, and identity changes clear stale context usage/right-panel
  skills/MCP/session label. Every snapshot schedules a nonblocking `session_inspect`
  refresh for session-scoped aggregates (active skills/MCP, created-time label) and
  `/cd`, `/reload`, `/name`, `/workspace-name` refresh state after completion; stale
  `state`, `compaction`, `stats`, `files`, and `commands` RPC responses for another
  `sessionId` are ignored so they cannot overwrite the newly attached session. Compaction state is strictly
  per-session: concurrent compactions in different live sessions run independently
  and starting one never cancels another; only a second compaction in the same
  session returns `Compaction already in progress`.

## Shared client and presentation layer

- **Client/session/serve crate boundaries**: `dipi-session` owns session JSONL
  types/store/catalog/context projection/export (no dependency on core/hub/cli);
  `dipi-client` owns shared transport/config (`backend`, `ws`, `local_ipc`,
  split `modes/` + `rpc_dispatch/`, `cli`, `tui_config`, `backend`), `debug_log`,
  `presentation`, and split `view_model/{types,snapshot,patch,reducer,events}`;
  `dipi-serve` owns the daemon `options`/`outbox`/`connection`/`http`/`ws`/
  `lifecycle`/`web_auth` modules over `dipi-hub`; `dipi-cli` is only the binary
  `main` + `doctor` and keeps no TUI/server implementation. Do not fork protocol,
  config, debug-log, command-list, attachment, markdown, tool-summary, or
  session-text logic into a second frontend copy. Presentation code must stay
  free of ANSI escapes, terminal state, and GUI toolkit types. Old compatibility
  re-exports (`dipi_cli::tui`, `dipi_cli::debug_log`, `dipi_cli::server`, etc.)
  are intentionally removed; update imports to the owning crate directly.
- **TUI crate boundary**: terminal UI implementation and its unit tests live in
  workspace crate `dipi-tui` (`crates/dipi-tui/src`), split by responsibility
  (`theme`, `terminal`, `input`, `events`, `state`, `model`, `sessions`,
  `notifications`, `editor`, `selection`, `clipboard`, `markdown`,
  `transcript/{mod,render/{mod,phase,tool,thinking,prompt,entry},activity}`,
  `app/{mod,events/{mod,history,view,patch,compaction},sessions,rpc/{mod,
  background,results,slash,attachments,prompt},input/{mod,key,click,modal,
  autocomplete,selection,search,clipboard},notifications}`,
  `render/{mod,ansi,layout,footer,sidebar,modal,frame,header,overlays}`, `runtime`,
  tests under `tests/{mod,prelude,common,editor,selection,markdown,transcript,
  notifications,render,state,sessions,perf,golden}`). `dipi-tui` depends only on
  `dipi-client`/`dipi-core`/`dipi-ai` and must never depend on `dipi-cli`/
  `dipi-hub`/`dipi-mcp`/`dipi-tools`/`dipi-skills`/`dipi-session-api`. Its only
  public API is `run_tui` and `TuiReconnect`; internal items stay `pub(crate)`. On
  Windows `libc`/`windows-sys` dependencies stay target-gated in `dipi-tui`.
- **Core/hub/cli internal boundaries**: `dipi-core/src/agent/` splits
  `types/state/queue/run/tools/compaction/view`; `dipi-hub/src/{control,engine,
  rpc}/` split by domain with trait impl delegating to control handlers and RPC
  dispatch by command family; `dipi-cli/tests/integration/` is split into domain
  modules sharing `common.rs`. Keep domain files focused; do not reintroduce
  monolith files or legacy re-export wrappers.

## Engineering workflow

- **One commit, one problem**: every commit must address exactly one coherent problem
  (a single root cause, bug fix, feature, behavior change, refactor, or other
  self-contained change) and be understandable and reviewable on its own. Never bundle
  multiple distinct problems into one commit merely because they were discovered
  together, investigated during the same session, or fixed in one pass—this applies
  equally to audit findings, incidental cleanup, dependency changes, and documentation
  updates. Split multi-problem work into one commit per problem, staging only the
  hunks belonging to that problem when files or test modules are shared. Commit
  prerequisites separately and earlier if a change depends on them. Each commit should
  contain only that problem's implementation, focused regression tests, and minimal
  directly related docs, and should leave the workspace buildable and tests passing
  whenever possible.
- Prefer the simplest working solution (stdlib/native/cached dependencies first); avoid
  speculative abstractions, extra config, or unnecessary dependencies.
- After changes, run and pass:
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets` (keep warning-free when possible)
  - `cargo test --workspace` (all tests run; the session compatibility fixture is
    self-contained under `crates/dipi-session/tests/fixtures/`)
  - `scripts/check_legacy_brand.sh` (zero-residue static check; also covered by the
    `dipi-core` `legacy_brand` integration test)
  - `cargo build --release`
  - when cross-platform code changes, also run
    `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` (and
    `cargo build --release --target x86_64-pc-windows-gnu` when the toolchain linker
    is available); macOS shares the Unix path and is verified by CI/native builds
- Performance benchmark test `performance_benchmarks_long_sessions_first_frame_scroll_stream_folds_and_memory`
  in `dipi-tui` asserts generous budgets for 1k/5k first-frame render, warm-cache
  scroll, streaming append, fold expand, and RSS delta and prints `PERF ...` metrics
  (`cargo test -p dipi-tui --lib performance_benchmarks -- --nocapture`).
- Render golden fixtures are committed under `crates/dipi-tui/tests/golden/` and
  asserted by the `render_golden_snapshots_*` unit test in `dipi-tui`
  (markdown/table/CJK/folds/status footer); regenerate intentionally with
  `UPDATE_GOLDEN=1 cargo test -p dipi-tui --lib render_golden_snapshots` and review
  diffs (`git diff --find-renames` should show R100 moves with unchanged content
  unless an intentional rendering change is requested).
- For TUI behavior changes, add/extend unit tests in `dipi-tui` and run the PTY smoke
  test (`scripts/pty_smoke.py`, invoked by the Unix integration test in `dipi-cli`
  `pty_smoke_tui_startup_stream_scroll_fold_search_copy_resize_reconnect`); the real
  binary integration suite (`cargo test -p dipi-cli --test integration`) remains the
  end-to-end mock-provider/PTY verification layer.
- **Planned workspace checkpoints**: the future workspace-level change review
  feature must be implemented according to `docs/design_workspace_checkpoints.md`
  (phase 2 only: workspace baseline + scan + diff + Keep/Revert; no phase-1
  tool snapshots, no CoW/sandbox, no external git in the MVP).
- **Documentation sync is mandatory for every change**: update the affected docs in the
  same commit — `README.md` (user-facing behavior/config/layout/CLI), `PROGRESS.md`
  (what changed + verification), `SUMMARY.md` (cumulative summary),
  `DECISIONS.md` (design choices/tradeoffs), and `AGENTS.md` (rules/constraints here and
  in `../AGENTS.md`). Never leave stale/duplicate sections; verify rendered examples
  (columns, prefixes, labels) match the implementation. Keep `PARITY.md` and `TODO.md`
  updated when scope/parity changes. A task is not done until docs, tests, release
  deployment, and commit are all complete.
- Deploy release builds to `~/.me/bin/dipi` and verify with `~/.me/bin/dipi --version`;
  never deploy debug builds or a GUI binary (desktop GUI removed). Linux production
  binaries use the static musl target (`cargo build --release --target
  x86_64-unknown-linux-musl`, binary at
  `target/x86_64-unknown-linux-musl/release/dipi`); TLS is `rustls + ring` through
  `reqwest`'s `rustls-no-provider` feature with
  `dipi_ai::install_crypto_provider()` called before creating HTTP clients — do not
  reintroduce `native-tls`/OpenSSL.
- Completion reports must list repo-relative modified files, explain the current
  behavior/principle, and state relevant dependencies + deployment status.

## Session communication and control (v2, implemented)

- **Crate boundaries**: `crates/dipi-session-api` is a dependency-light library
  (serde/serde_json/tokio/async-trait) owning DTOs (`Requester`, `SendMode`,
  `RequestSpec`, `WatchRequest`, `WaitRequest`, `Inbox*`, `AskResult`, errors,
  `SessionControlPolicy`) and the async `SessionControl` trait; it must never depend
  on core/tools/hub/cli. `crates/dipi-hub` owns the reusable hub engine (`Hub`,
  `HubBuilder`, `HubConfig`, `SessionEntry`/leases, `ControlStore`, request/watch/
  inbox managers and recovery, event broadcaster, transport-neutral v2 RPC dispatch,
  and default `AgentSession` runtime adapter) and must never depend on `dipi-cli`.
  `dipi-tools` depends only on `dipi-session-api`; `dipi-serve` is the
  transport/auth/connection/TUI snapshot-patch adapter over `dipi-hub`;
  setup delegates directly to `dipi-hub::runtime::setup` (no cli runtime wrapper).
- **Serve v2** is pure explicit-target `session_*`; no legacy implicit-attach route
  or alias layer. Connection state has launch options/cwd plus only an optional
  `viewed_session_id` for snapshot/patch subscription; commands never fall back to
  the viewed session. `session_view_subscribe` installs snapshot then patches;
  `session_view_unsubscribe`/`session_view_request_snapshot` manage resync;
  `session_create` merges partial request `options` over connection launch options and
  returns `sessionId`/state/diagnostics without full messages; `session_open` does the
  same; destructive `session_delete`/`session_rename` require exact or uniquely
  matching session ids (ambiguous prefixes error) and validate canonical session files
  under session storage roots in both live and saved branches; `session_delete`
  rejects deleting the viewed session and cleans requests/watches/inbox for both live
  and non-live saved sessions; `session_send` auto starts idle/steers streaming/waits
  for compaction,
  while explicit steer/follow-up reject idle (`not_streaming`) and prompt rejects
  streaming (`already_streaming`). Queue items carry stable UUID ids and structured
  origin metadata; queue cancels use `queueId` (not `id`, reserved by the RPC envelope;
  tools accept `queueId` or `id`), not text; `session_queue clear` returns bounded
  cleared item objects `{id,kind,text,truncated,origin?}`. TUI production call sites use
  explicit v2 command names with no legacy-name mapper; reconnect opens once and
  subscribes with the returned session id; client create-helper subscription failures
  delete the orphan session. `session_ask` internal requests are marked ephemeral and
  cancelled on crash recovery rather than re-dispatched.
- **Default tool policy (1A)**: all `session_*` tools are registered but disabled by
  default (`read/bash/edit/write/cd/ask_user/mcp_get_prompt` unchanged); enable via
  `defaultTools` (`+session_*` wildcard or explicit names) or `--tools`. Embedded
  modes (no hub) return a clear "only available in dipi serve" tool error. Agent
  calls are checked by `settings.json` `sessionControl` (camelCase fields): explicit
  `enabled:false` denies all agent session tools; `allowedActions` non-empty is an
  allowlist (empty allows all; aliases for read/messages/watch/request actions);
  `allowedTargets` supports `*`, exact session id, `cwd:<prefix>`; quotas/limits
  enforce maxPending, message/result/inbox sizes, pending requests, group/watch
  targets, watch/session/global counts, maxWaitMs/maxRequestMs/maxWatchMs,
  watchPollIntervalMs, retention/TTL, callback hops and depth. Authenticated User
  RPCs are unrestricted by agent policy; User `session_reply` is always `forbidden`;
  Agent self-targeting mutating calls/requests/asks/waits/watches return
  `self_target`.
- **Session persistence failures**: never silently discard session writes. User prompt persistence failure aborts the run with an error assistant before any model request; assistant/tool result persistence failures stop further turns and surface an error; `run_bash` reports `persistError` when persisting its `BashExecutionMessage` fails. Model/thinking changes propagate persistence errors and only update memory after a successful append; compaction-status persistence failures are logged and surfaced as a visible error event. Session replacement (`new_session`, branch/fork) persists before committing in-memory fields so failures leave the old session intact. Queued continuation prompts must not be dropped with `let _ =` when append fails.
- **Source and loop prevention**: cross-session prompts carry a visible source
  header and optional persisted `UserMessage.source`/`PromptOrigin` JSON
  (`skip_serializing_if`); they stay user-level untrusted content.
  `PromptOrigin.sourceToolCallId` is populated from the originating tool call id for
  direct send, request, and ask prompts. Synchronous chain/depth propagates through
  send/request/ask/queued prompts (`cycle_detected`, `max_depth_exceeded`); async
  reply/watch notifications increment `callback_hops` and reject new
  request/watch/ask above `maxCallbackHops`; service generated ToolContext metadata
  (`origin_chain`, `origin_depth`, `callback_hops`, `active_request_id`,
  `tool_call_id`) is not model-forgeable.
- **Request/reply**: durable request records include prompt envelope, request/
  group/owner/target/baselines/deadline/queue seq/idempotency key, status and result
  references. Per target at most one active request and FIFO dispatch only when
  target is idle/non-compacting atomically (`try_start_if_idle`); queued timeout
  cancels queue entry, active timeout keeps slot until target settles without
  aborting target; completed target settle auto-captures final assistant text, while
  explicit `session_reply` (only target agent, active slot, same request; duplicate
  same-result idempotent, different/finalized rejected) takes priority. Failure/
  abort/closed/timeout/cancel produce deterministic terminal replies; group
  aggregation implements all/any/quorum with multi-target default `continue`,
  single-target equivalent failure, optional fail_fast, and cancels remaining queued
  requests on early group finish. Requester User without `ownerSessionId` gets no
  session injection (status only); Agent owner is fixed to caller, while request ACL
  checks use a separate Agent requester session id so User-owned requests cannot be
  controlled by an Agent.
- **Watch/wait/ask**: watch/wait share condition matching (`idle`, `settled`,
  `compaction_done`, `revision_changed`, `question_pending`), baseline-by-revision/
  message/error-seq/abort-seq (history error/abort never counts; `revision_changed`
  satisfies when revision exceeds its baseline OR messageCount exceeds explicit
  `sinceMessageCount`/captured baseline), multi-target
  `all/any/quorum`, single default `fail_fast` / multi default `continue`, user
  abort classified `targetAborted` before condition checks, partialFailure and
  quorum-impossible early failure. Watch is one-shot, immediate-evaluated at
  registration (no watch persisted if already satisfied), background-evaluated on
  events plus health polling, leases pin targets against TTL prune, supports
  `notify:auto|follow_up|steer|none` and User `notifySessionId`; `notify:none`
  records durable inbox/result without waking. `session_wait` is explicit
  synchronous multi-target wait (RPC + tool enabled; tool still default-off) and
  caller timeout/cancel only ends the wait, never targets. `session_ask` is a short
  synchronous durable-request wrapper requiring live+idle atomic dispatch (busy
  returns `already_streaming`/`busy_compacting` without queueing), default 30s
  clamped to maxWaitMs; timeout/cancel cancels its internal request without
  aborting target and without later background notify, returning `timedOut`/
  `cancelled`; internal request records are `ephemeral` and crash recovery cancels
  them instead of re-dispatching.
- **Graceful shutdown**: `shutdown`/SIGTERM stops accepting new connections, clears queued prompts and aborts active turns/compaction, waits (bounded, 5s) for live sessions to settle, releases the ControlStore lock, removes the socket, and returns normally from `run_serve` (never `std::process::exit` mid-write).
- **Durable ControlStore/inbox**: `<agent_dir>/session-control/` owner-private
  (`0700`/`0600` on Unix; Windows fallback), single-writer PID lock (same-process
  conflict errors; dead/zombie/Windows exited-process pid lock reclaimed), atomic
  temp+fsync+rename compact JSON state with corrupt-file quarantine and backup
  snapshot fallback (`state.backup.json` restored/quarantined if primary is corrupt),
  dedup/idempotency maps with creation timestamps, bounded terminal-record/watch/
  inbox/dedup GC and retention windows. Persist state before accepted/ack/wake;
  storage failure returns `storage_error` and rolls back memory. Inbox/outbox
  notifications (`group_reply`, `watch_notice`) carry stable inbox/message ids,
  bounded preview + stored result bounded to `maxStoredResultBytes` (oversized Value
  stored as bounded string with `truncated` and `fullRef:"inbox:<id>"`),
  unread/delivered/acked/delivery-status metadata, dedup on owner message marker
  `[dipi inbox <id>]`, queue_full `pending_delivery` retries, offline owner keeps
  durable entries with no background model wake, `notify:none` never injects;
  acking an undelivered message sets delivery status `acked` and suppresses later
  auto delivery. Agent inbox list is pinned to its own session (other owner
  `forbidden`); authenticated User list without `ownerSessionId` spans all owners
  and with `ownerSessionId` filters to that owner. Restart recovery: queued requests
  continue; active requests with persisted prompt become failed `server_restarted`
  replies and active without prompt requeue (except ephemeral asks, which cancel);
  groups reaggregate; watches re-evaluate/ensure persisted target liveness; inbox/
  outbox replay with stable-id dedup (no duplicate owner wake after restart).
  Graceful shutdown/SIGTERM releases lock; deleted owner/target cleans up associated
  request/watch/inbox state (including non-live saved-session delete by parsed header
  id/file).
- **Leases/prune**: `SessionEntry` lease counts pin targets with pending/active
  requests or pending watches and local wait/ask guards; TTL prune skips leased,
  streaming, compacting, or subscribed sessions. Hub/Agent locks are not held
  across long awaits/network calls; control mutations serialize through bounded
  hub control lock and background manager tick. Hub control loop holds only a weak
  inner reference and exits after Hub drop/shutdown. `AgentSession.signal_abort`
  scopes are precise (`turn`/`compaction` no longer cross-cancel; compaction
  preserves/restores the active abort slot). `session_list` live entries include
  `lastAssistantTextPreview`. Early `ensure_system_message` failures reset run
  summary and update error/abort sequences/origin. Queue enqueue and run settle use
  locked queue/dispatch checks closing enqueue-vs-settle races and making the pending
  limit atomic.
- **Verification required for this feature**: policy/API serialization unit tests,
  ControlStore atomic/corruption/lock/mutation-rollback tests, group aggregation
  unit tests, engine/core queue tests, tools-unavailable/default-off tests, full
  `cargo test --workspace` including serve v2 protocol, tool round-trip (auto/explicit
  reply, group any, FIFO), watch/wait/ask/inbox lifecycle, policy denial, crash
  recovery + `server_restarted` + dedup, watch recovery, watch continue/quorum,
  request/queue/watch cancel + wire `queueId`, explicit reply duplicate/finalized
  edges, queued/pending-delivery recovery/retry, policy enabled:false/targets/pending
  quota, cycle/depth/callback-hops guards, ephemeral ask crash cancellation,
  queue-clear bounded items and disconnect cleanup, PTY smoke, legacy-brand check,
  Windows GNU check/build, musl release deploy and `dipi-serve.service` restart.

## 2027-01-01 Second whole-repository audit hardening

- **Compaction start**: `AgentSession::start_compaction` signals abort and waits only for `is_streaming()` to become false; it must never call `abort()` while its own `is_compacting` flag is set. Starting compaction while streaming uses the turn-abort path and must emit `CompactionStart`/`CompactionEnd` without deadlock. Session replacement (`new_session`, `switch_session`, `fork`, `clone_session`) clears pending steering/follow-up queues before aborting so abort continuation cannot execute discarded prompts.
- **Session file safety**: all RPC delete/rename paths validate canonical session files under session storage roots with `.jsonl` extension and a valid session header via `dipi_session::validate_session_file_path`; `resolve_session_path` rejects arbitrary files and empty queries. `session_delete` propagates file-removal errors.
- **Attachment safety**: `read_attachment_payload` canonicalizes the session workspace and target and rejects paths outside the workspace (including symlink escapes); RPC/API errors retain the shared attachment messages.
- **Tool correctness**: `edit` rejects non-UTF-8 files instead of lossy rewriting. `read` must not synthesize a phantom trailing line for files ending with `\n` (accurate offsets/limits/line counts). `bash` maintains a bounded rolling tail with true total line/byte counts and preserves the complete live output file as `fullOutputPath` even for >16 MiB output.
- **Usage and thinking budgets**: OpenAI-compatible and Responses usage subtract cached prompt tokens from `input` before pricing; Google honors `StreamRequest.thinking_budgets` with documented default budgets.
- **Control concurrency**: request/watch quotas and idempotency keys are enforced inside the single `ControlStore::mutate` transaction; duplicate idempotency requests return the existing receipt rather than an error.
- **TUI session isolation**: background RPC tags carry the target session id; session-scoped slash/state responses from another session are ignored after switching. `--mode json` exits nonzero on failed/aborted prompts.
- **Transport resilience**: `RemoteSession` cancels its reader/writer tasks on close and `request()` fails fast when closed; WebSocket/TCP/TLS handshake startup is timeout-bounded; HTTP token files are written with owner-private helpers (`0700` parent/`0600` file).
- **MCP lifecycle**: `McpManager::shutdown`/`McpClient::close(&self)` close stdio clients and process groups on reload/shutdown; session abort tokens propagate through MCP `call_tool`/`get_prompt` HTTP/SSE/stdio waits and returns `Operation aborted`.
- **Storage durability**: session JSONL full rewrites/fork creation use atomic private temp+fsync+rename (`write_private_file_atomic`).

## 2027-01-01 Second audit verification

- Unit regressions cover compaction deadlock, session path/delete/rename safety, attachment escapes, queue clearing before abort, non-UTF-8 edit, trailing-newline read, >16 MiB bash output, `session_ask` payload limits, cached-token costing, Google budget override, concurrent request/watch limits, TUI stale slash responses, MCP cancellation/close, atomic private writes, token permissions, closed RemoteSession, stalled WebSocket handshake, and JSON-mode exit status.
- Serve e2e integration test covers compaction while streaming, attachment confinement, and arbitrary-file delete rejection.
- Verification required: fmt, clippy zero warnings, full workspace tests, legacy brand check, Windows GNU check/release, musl release deploy, `dipi-serve.service` restart, and temporary serve functional smoke.

## 2027-01-01 Third whole-repository audit hardening

- **Wakeup safety**: `wait_until_idle`/`abort` (and compaction waits) create, pin, and `enable()` the `Notified` future before re-checking streaming/compacting flags so completion cannot be lost between check and await.
- **Destructive session safety**: live destructive lookups accept exact id/path or a unique id prefix (ambiguous prefixes error); canonical session files under session roots are validated in both live and saved branches; persisted session parsing uses a 32 MiB line cap and skips symlink directories/depth-limited recursion.
- **Tool ordering and atomicity**: batches containing mutating tools run those tools sequentially in request order while read-only tools remain parallel; `write`/`edit` use same-directory temp+fsync+rename preserving permissions.
- **Persistence and persistence errors**: `set_model`/`cycle_model`/`set_thinking_level`/`cycle_thinking_level` propagate append failures and update memory only after success; compaction-status write failures are logged and emitted as visible errors.
- **ControlStore locking**: stale locks are reclaimed by atomic rename-to-quarantine with re-check, and a lock guard removes the lock file on all early open errors; retry after a failed open sees no stale lock.
- **Bounded streaming/network**: SSE lines/events are capped (1 MiB line, 4 MiB / 65536 data lines per event); MCP HTTP bodies are capped at 8 MiB and SSE stops on matching id while ignoring notifications; local IPC connections are capped at 128; WebSocket upgrade contract headers/version are validated and client frames must be masked; `RemoteSession` requests default to a 300s timeout with per-command opt-outs.
- **Bash and temp files**: bash live output uses a distinct `dipi-live-bash-` prefix never matched by finalized `dipi-bash-` pruning, writes through bounded pipes to a 64 MiB capped file with a truncation marker/`fullOutputLimitReached`, and connection cancellation only cancels that connection's bash token.
- **Bounded traversal**: workspace directory/tree listing, `find`, and `ls` use bounded top-K scans instead of materializing full listings before limits; `grep` streams walk entries; session catalog recursion is depth/symlink safe.
- **View callback ordering**: remote view frames are queued and drained under a single delivery state so installing a callback cannot deliver a new frame ahead of already queued snapshot/patch frames.
- **TUI multi-prompt startup**: interactive TUI queues all positional messages and sends each after the prior prompt settles (tracking AgentSettled events/view effects and prompt RPC failures).
- **Dependency hygiene**: removed unused direct deps (`dipi-cli` `uuid`/`futures-util`, `dipi-core` `chrono`).

## 2027-01-01 Third audit verification

- Unit regressions cover lost-wakeup waiters, mutating-tool batch order, model/thinking/compaction persistence errors, per-call bash cancellation, atomic write permissions/cleanup, final-vs-live temp pruning, live output cap, SSE/MCP caps and early SSE stop, workspace/find bounded limits, session rollback, catalog line caps/symlink loops, unique destructive resolution, live/outside-root delete/rename guards, lock failure cleanup, remote request timeout and reentrant view ordering, WebSocket handshake/masking, token persistence failure, local connection cap, and TUI startup prompt queue/completion effect.
- Verification required: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, full `cargo test --workspace` (including integration/PTY/golden/perf), `scripts/check_legacy_brand.sh`, Windows GNU check/release, musl release deploy to `~/.me/bin/dipi`, and isolated temp-HOME real-binary smoke.

## 2027-01-01 Fourth whole-repository audit follow-up

- `read` returns empty content for a 0-byte file at offset 0; offsets past EOF still error.
- Sequential tool batches refresh each call's `ToolContext.cwd` from the live session so `cd` affects later calls in the same assistant message.
- The stored system prompt is derived state: refresh it after cwd changes (including compaction checkpoint `systemMessage`), resource/MCP reload, and session open/fork setup instead of keeping the first prompt forever.
- `BashTool` returns timeout/abort as structured error results carrying `exit_code`/`cancelled`/`timed_out`/`rendered_output`/truncation details; RPC/session bash status must read those fields, never parse command output text.
- Google provider requests echo `thoughtSignature` on thinking, text (`textSignature`), and function-call parts captured from prior streams.
- Credential-helper diagnostics strip control characters then use `dipi_ai::redact_sensitive`; do not use custom token-size heuristics.
- Excluded `bashExecution` messages (`excludeFromContext: true`) contribute zero tokens to context estimates and are excluded from compaction cut-point/keep-recent/summarization selection.
- Starting compaction while streaming stops the active turn without draining queued steer/follow-up prompts; compaction runs first and preserved queued prompts resume afterwards in order.
- Aborting a retry completes the already-emitted failure without emitting duplicate `MessageStart`/`MessageEnd` events or transcript entries.
- A failed normal idle TUI prompt clears optimistic streaming, requests a fresh snapshot, and restores the editor text if empty; steer/queue failures leave streaming state alone.
- Auth checks accept merged provider/model headers (`Authorization`, `x-api-key`, `x-goog-api-key`, `api-key`) even without an `apiKey` field.
- `RemoteSession` close notification and callback installation synchronize under the callback write lock so the close callback is delivered exactly once.
- OpenAI Responses function-call streaming finalizes each tool index once (`output_item.done` and end-of-stream sweep do not duplicate `ToolcallEnd`).
- Removed dead `system_message_written` state and unused `execute_tool_batch` parameter/empty branch.

- **Provider stream finalization**: every provider must emit exactly one `ToolcallEnd` per tool call; Anthropic tracks finalized tool indices so the end-of-stream sweep does not duplicate `content_block_stop`.

- Provider refusal, content-filter, and safety finish reasons must map to `StopReason::Error` with a non-empty `error_message`; provider streaming tests must assert the message.

- `edit` uniqueness checks must count overlapping occurrences; `oldText` must identify exactly one region even when matches overlap.

- `grep` must clamp model-supplied `context` (100 lines) and `limit` (10,000 matches) values before buffering or scanning.

- Bash tail previews / `truncate_tail` must stay linear (use `VecDeque::push_front` or reverse once), never quadratic front insertion.

- `session_wait` must deduplicate targets by session id before quorum parsing, evaluation, and aggregation (same as watch/request duplicate handling).

- `RemoteSession` request timeouts must cover the outgoing queue send as well as the response wait; timed-out requests must clean up their pending entry.

- `ControlStore` lock acquisition must publish the PID atomically (temp file + hard link); concurrent openers must observe exactly one writer.

- `create_branched_session` must persist the new session file immediately whenever persistence is enabled; shared session-open must never receive a not-yet-created branch path.

- Context-edit replacement logic lives only in `dipi-session::project_entry_messages`/`apply_context_edit`; compaction and live projection must share it.

- Use `dipi_ai::util::read_capped_line` / `read_capped_line_async` for bounded line reads; do not add local capped line reader copies.

- `build_tool_definitions` must materialize MCP definitions once per request, not once per active MCP tool.

- Bash live output must be written asynchronously off the pipe-reader task (capped chunks to async writer); never block an async runtime thread on output file writes.

- Post-compaction hot paths such as `session_list`/`get_last_assistant_text` must not call `load_all_entries()`; `SessionManager` caches pruned preview metadata in memory.

- `ControlStore::mutate` must skip disk writes when the candidate state is unchanged; idle watch/wait evaluations must not fsync the control store.

- Avoid full `ControlStore::snapshot()` clones on hot control-loop paths; use `with_state` to read needed records. `live_summary` must use cheap cached state/queue helpers, not full message projection. Watch background polling uses `watchPollIntervalMs`; event notifications still wake immediately.

- Cancelling a request must aggregate its group. Request-group aggregation treats `cancelled` as non-success for `all`/`quorum` completion checks (all cancelled -> `cancelled`).

- Queued steer/follow-up prompts must be drained after an aborted or failed turn (unless compacting) so they are never stranded; each continuation gets a fresh cancel token and cleared result error.

- Request/`session_ask` results must be read via `take_request_summary(request_id)` (origin-tagged run summaries), never from the unkeyed `last_run_summary`.

- Keep turn and compaction cancel tokens in separate slots (`abort_slot`, `compaction_abort_slot`). `signal_abort` cancels both; turn/compaction scoped aborts cancel only their own scope. Re-check the turn token after automatic compaction.

- **Retry classification authority (2027-01-02 audit)**: `AgentSession` retry decisions consume the explicit `AssistantMessage.retryable` flag propagated from `ProviderError` and must not OR in message-text heuristics; permanent 4xx/validation errors whose text mentions transient words still fail immediately.
- **Compaction retry metadata (2027-01-02 audit)**: compaction summarization failures carry structured `SummarizationError { message, retryable, retry_after_ms }` from the provider response; retries use that explicit flag and `compaction_retry_delay_ms` (backoff capped and `Retry-After` honored up to cap), never a message-text heuristic.
- **OpenAI Responses stop mapping (2027-01-02 audit)**: both streaming final responses and non-streaming JSON fallback map `status: failed` and incomplete refusal/content-filter/safety reasons to `StopReason::Error` with a concrete non-empty `error_message`; `incomplete_details.reason: max_output_tokens` maps to `Length`.
- **Anthropic non-streaming thinking (2027-01-02 audit)**: JSON fallback converts `thinking` blocks through the same thinking/signature delta path as streaming so thinking text and signatures are preserved.
- **Thinking budget propagation (2027-01-02 audit)**: Anthropic fallback budgets use minimal=1024, low=2048, medium=8192, high=16384, xhigh=16384, max=32000; compaction summarization receives `settings.thinking_budgets()`, and Anthropic clamps `thinking.budget_tokens` below `max_tokens` while keeping `max_tokens` clamped to `model.max_tokens`.
- **Responses session affinity compat (2027-01-02 audit)**: `openai-responses`/`azure-openai-responses` session-affinity headers (default on only for OpenRouter targets) honor `compat.sendSessionAffinityHeaders` and `compat.sessionAffinityFormat` like OpenAI-compatible requests.
- **Error-body abort propagation (2027-01-02 audit)**: `send_request` propagates `aborted` errors from reading non-success HTTP response bodies (`ConnectionClosed`/cancel) instead of converting them into a status error.
- **Edit overlap uniqueness (2027-01-02 audit)**: both exact and fuzzy `edit` match counting must count overlapping occurrences (advancing one character after each hit) so ambiguous matches are rejected.
- **Grep EOF line accounting (2027-01-02 audit)**: `grep` scans only actual lines; EOF (including empty files and files ending with `\n`) must not synthesize a phantom trailing empty line that matches `^$`/empty patterns.
- **Find/ls limit bounds (2027-01-02 audit)**: model-supplied `find`/`ls` `limit` values are clamped to 10,000 so top-K heaps stay bounded like `grep`.
- **Path normalization roots (2027-01-02 audit)**: `normalize_path`/`normalize_components` clamp `..` at absolute roots/prefixes (never pop `/` into a relative path) and preserve leading `..` for relative paths.
- **Session JSONL line cap (2027-01-02 audit)**: `SessionManager::open`/`load_raw_entries` stream JSONL with the same 32 MiB `read_capped_line` cap as catalog scanning, skipping oversized non-header lines and rejecting an oversized header.
- **Session-id scans (2027-01-02 audit)**: runtime `find_session_by_id` uses `dipi_session::list_session_files` (symlink-skipping, depth-limited catalog traversal), never an ad-hoc unbounded recursive directory walk.
- **Session replacement state isolation (2027-01-02 audit)**: `switch_session` restores the saved model/thinking before rebuilding resources/system prompt so the stored system message matches the session model, and `new_session`/`switch_session`/`fork`/`clone_session` reset `LiveState` (loading only the opened session's persisted compaction status) plus pending-question/origin state.
- **Pending queue cap enforcement (2027-01-02 audit)**: `AgentSession::submit` streaming steer/follow-up, concurrent `prompt`, and embedded RPC `steer`/`follow_up` use `try_push_*` so the shared max-pending limit (default 5) rejects overflow with `queue_full: pending limit reached (max N)`.
- **Watch notify=none durability (2027-01-02 audit)**: watch fail_fast completion and continue-mode abnormal notices always create durable inbox records (delivery_status `none`, no wake) when an owner exists; `notify:none` never suppresses inbox/result persistence.
- **Request cancellation group aggregation (2027-01-02 audit)**: single-request and group cancel re-run `aggregate_group_in_state`; all-cancelled groups finalize as `cancelled` for every aggregate mode with `result`/`resultText` and owner inbox record.
- **Reply policy enforcement (2027-01-02 audit)**: `control_reply` starts with `policy_action_allowed(req, "reply")` so `sessionControl.enabled:false` and `allowedActions` allowlists govern agent `session_reply` like every other control action.
- **Active request slot retention (2027-01-02 audit)**: timed-out active requests keep `slot_active=true` until the target settles (cleared in `process_requests`), while requests for a deleted target clear their slot immediately during cleanup (`finalize_request_in_state(..., clear_slot=true)`).
- **MCP stdio close drains pending (2027-01-02 audit)**: `McpClient::close` marks stdio closed and drains its pending request map with `RpcFailure::Closed("MCP client closed")` so reload/shutdown never leaves in-flight callers waiting for timeout.


## 2027-01-02 Audit fix: remote TUI startup session selection

- Serve `session_create` merges request `options` over connection launch options, then clears session-selection fields (`session`, `continue_session`, `resume`, `fork`, `session_id`, `no_session`, `name`) that were not present in the request's own `options` object. Explicit request selection fields keep embedded startup semantics (open/continue/resume/fork/session-id/no-session/name); plain fresh `session_create` calls never inherit launch selection. Remote TUI subscribe-failure cleanup deletes only sessions that cannot pre-exist (not explicit session/continue/resume/session-id selections).


- **Live session deletion queue ordering (2027-01-02 audit)**: `session_delete` clears the live session's steering/follow-up queues before aborting and clears again afterward, so queued prompts from a deleted session never start via abort continuation.


- **Provider header-only auth (2027-01-02 audit)**: OpenAI-compatible, OpenAI Responses, and Google streaming must accept merged `Authorization`/`x-api-key`/`x-goog-api-key`/`api-key` headers as authentication without an explicit API key field (matching `ModelRegistry`), and must not override configured auth headers.


- **auth.json secret references (2027-01-02 audit)**: `auth.json` `access`/`access_token`/`token` values resolve `$VAR`/`!command` through the same checked server-owned resolver as API keys; failures produce sanitized diagnostics via `api_key_errors` and never leak the raw helper text.


- **models.json reference resolution (2027-01-02 audit)**: model-level and `modelOverrides` `baseUrl`/`headers` resolve `$VAR`/`!command` through the checked resolver; failed references emit diagnostics and are skipped rather than applied raw, and undefined `$VAR`/`${VAR}` references error instead of silently disappearing.


- **Sampling parameter safety (2027-01-02 audit)**: provider request builders apply model `samplingParams`, then `samplingParamsByThinkingLevel`, then request `sampling_params`, but must skip protocol-critical keys (`model`, `messages`/`input`, `instructions`, `stream`/`stream_options`, `store`, `tools`, `tool_choice`, `system`, `contents`, `generationConfig`, thinking/reasoning controls, and max-token fields) so user config cannot corrupt requests.


- **TUI async result session scoping (2027-01-02 audit)**: async attachment loads carry the originating session key and apply only to that session's draft when switched away; `prompt` and `answer_question` background RPC results are session-scoped so stale failures never alter another session's editor, streaming flag, or transcript.


- **TUI optimistic prompt reconciliation (2027-01-02 audit)**: optimistic user entries are tracked by op id/index; authoritative view reconciliation or failed prompt removal must remove only the originating optimistic entry (never a text-matched confirmed entry), and snapshots/`/clear` must clear stale optimistic pending/entry state.


- **TUI `/compact` feedback (2027-01-02 audit)**: `/compact` uses the session-tagged background RPC path; RPC errors surface as error notifications (`Compaction failed to start: ...`), success as an info notification, stale cross-session results are ignored, and no-session submissions warn.


- **wakeOnResume policy (2027-01-02 audit)**: inbox records first attempted while their owner is offline are marked `deferredOffline`; if `sessionControl.wakeOnResume` is false they become `deliveryStatus: "held"` (unread, undelivered, no model wake) when the owner resumes, while live notifications still follow their notify mode.


- **Inbox retry classification (2027-01-02 audit)**: inbox delivery retries (bounded, status `pending_delivery`) for `queue_full`/`busy_compacting`/`busy_streaming`/`already_streaming`; other errors become `delivery_failed`.


- **Bounded inbox injection (2027-01-02 audit)**: auto-delivered inbox prompts must inject only the bounded `preview` (never the full stored result) and, when truncated, include a `session_inbox_read` hint with the inbox id.


- **Workspace-name RPC validation (2027-01-02 audit)**: `session_set_workspace_name` requires `name`; string (empty/`-` clears), or `null` clears; missing/non-string returns `invalid_argument` and leaves the header label unchanged.


- **Model change system prompt/view meta (2027-01-02 audit)**: `set_model`/`cycle_model` refresh and persist the derived system prompt and emit `SessionEvent::ModelChanged { model }`; view-model meta updates model and TUI model results update local `view.meta.model` immediately so `/new` inherits it.


- **Remote token resolution (2027-01-02 audit)**: CLI `--token`, env `DIPI_SERVE_TOKEN`, and `tui.json` token all support `@path`, `$VAR`, and `!command` through the shared resolver in precedence order, with source-tagged diagnostics/fallback; `@path` uses shared tilde/home expansion.


- **Oversized client frame handling (2027-01-02 audit)**: client requests exceeding `MAX_WIRE_FRAME_BYTES` must fail the pending call locally with `Frame too large after serialization ...` and write no frame; never replace a request with a `response` frame.


- **MCP config resolution (2027-01-02 audit)**: MCP server `cwd` resolution failures skip the server with a diagnostic (never fall back to the workspace cwd); server `timeout` must be positive finite and fit `u64` milliseconds.


- **Redaction fidelity (2027-01-02 audit)**: `redact_json_fields` must copy raw input spans for non-sensitive JSON strings (never decode/re-encode escapes), and line/JSON redaction must cover `x-goog-api-key`, `client_secret`, and `secret` keys plus every >=32-character opaque token/base64 run regardless of digits or `sk-` prefix.


- **Provider redirect safety (2027-01-02 audit)**: the shared provider HTTP client must not follow redirects (`redirect::Policy::none()`); a 3xx response is a provider error so auth headers and bodies are never replayed to another host.


- **Bounded provider bodies (2027-01-02 audit)**: non-SSE provider responses and HTTP error bodies must be read incrementally with explicit byte caps (16 MiB normal, 64 KiB error) under timeout/abort selection; never call unbounded `response.bytes()`, and truncate JSON error messages in `error_body_snippet`.


- **Opaque run variety (2027-01-02 audit)**: redaction treats >=32-char varied token/base64 runs as secrets; uniform single-character runs are not secrets and stay intact for normal truncation.


- **Provider SSE termination and classification (2027-01-02 audit)**: SSE callbacks return `SseFlow`; error events must return a classified `ProviderError` immediately (permanent provider error types remain non-retryable) and terminal events (`[DONE]`, `message_stop`, Responses `response.completed`/`incomplete`/`failed`) must stop consumption without waiting for EOF.


- **Anthropic header-only auth (2027-01-02 audit)**: `Authorization: Bearer <key>` header-only auth must synthesize `x-api-key` with the raw key (case-insensitive bearer prefix stripped), never `Bearer <key>`.


- **Error redaction boundary (2027-01-02 audit)**: provider stream errors, registry resolution errors, and compaction summarization errors must pass through `dipi_ai::redact::redact_sensitive` before becoming `AssistantMessage.error_message`, events, retry metadata, or persisted session/compaction records.


- **Bash environment safety (2027-01-02 audit)**: build bash child environments from `std::env::vars_os()` using `OsString` keys/values; never call `std::env::vars()` in tool execution paths where non-UTF-8 environment values could panic.


- **Symlink-safe file writes (2027-01-02 audit)**: `write`/`edit` must resolve symlink chains via `dipi_ai::util::resolve_symlink_write_target` and replace the target file atomically, preserving the symlink (including relative/dangling links).


- **Session header ID validation (2027-01-02 audit)**: `SessionHeader::from_value` must validate `id` with `assert_valid_session_id` (reject empty/traversal/path-separator ids), and default HTML export must re-validate `session_id` before constructing `<session_dir>/<id>.html`.


- **Pruned session rewrite safety (2027-01-02 audit)**: rewriting a pruned session must reload full history via a fallible path and fail closed if any entry cannot be loaded; never replace the file with only the in-memory post-compaction working set. Clear the `migrated` flag only after the migration rewrite succeeds.


- **Exact session ID resolution (2027-01-02 audit)**: `resolve_session_path` must prefer exact header-ID matches over newer prefix matches, fall through non-session direct files to ID scanning, and explicit `--session-id` lookup must accept exact IDs only.


- **Duplicate live session open (2027-01-02 audit)**: `Hub::build_entry` must reuse an existing live entry for matching session/session-id/continue/resume selections before calling `runtime::setup`, and `apply_current_system_message` must only mark/rewrite entries when the system prompt value actually changes.


- **Server-owned hub roots (2027-01-02 audit)**: serve/hub sessions must ignore client-supplied `agent_dir`/`session_dir` options: `launch_dirs` uses the server agent dir plus server `DIPI_SESSION_DIR`/user settings only, and `build_entry` forces `args.agent_dir` to the server dir and clears `args.session_dir`.


- **Live metadata file validation (2027-01-02 audit)**: live `session_rename`/`session_set_workspace_name`/`session_set_cwd` must validate the live session's file against server session roots before persisting, rejecting outside-root files opened via direct path.


- **Compaction start coordination (2027-01-02 audit)**: compaction must publish `compaction_abort_slot` synchronously at start and repeatedly `signal_turn_abort()` while waiting for `is_streaming` to clear; prompt starts must never hold `is_streaming=true` while waiting for `is_compacting` (idle+compacting sends queue and return `WaitingCompaction`, resumed after compaction).


- **Run settlement queue drain (2027-01-02 audit)**: `submit`/`prompt` must serialize streaming/queue transitions with `dispatch_lock`; settlement must drain pending steering/follow-up prompts regardless of `result.error` (unless compacting), clear the error, and continue the run so prompts are never stranded when `is_streaming` clears.


- **No-MCP policy persistence (2027-01-02 audit)**: `AgentSession` must retain the launch `no_mcp` flag so `/reload`, `switch_session`, fork, and clone resource refreshes never connect MCP servers when `--no-mcp` was used.


- **Empty compaction summary (2027-01-02 audit)**: `generate_summary` must reject empty/whitespace summaries as non-retryable `Compaction failed: empty summary` before finalizing or pruning session history.


- **Footer terminal safety (2027-01-02 audit)**: every input-footer field (cwd/model/thinking/context) must pass through `sanitize_control_chars` (newlines rendered as `␊`) before width fitting/rendering; `truncate_left_with_ellipsis` must sanitize its input.


- **MCP stdio write/close bounds (2027-01-02 audit)**: MCP stdio writes must bound stdin-lock acquisition and write/flush with `timeout_ms` and cancel selection, removing pending entries on failure; `close()` must terminate the child process group before taking the stdin lock and bound the shutdown wait.


- **System prompt no-op refresh (2027-01-02 eighth audit)**: `apply_current_system_message` must compare the derived system prompt content (content/sections/tool lists) while ignoring the generated `timestamp`, so unchanged prompts return `false` and never rewrite session JSONL.


- **Startup-failure queue draining (2027-01-02 eighth audit)**: run startup failures (`ensure_system_message`/initial prompt append) must flow through the normal settlement path under `dispatch_lock` (emit the error assistant/TurnEnd, then drain pending queues and continue or settle) instead of returning early with queued prompts stranded.


- **Single terminal assistant event per failed attempt (2027-01-02 eighth audit)**: overflow recovery and retry-abort paths must emit each failed assistant's MessageStart/MessageEnd once and each AutoRetryEnd once; aborting a retry completes the already-emitted error assistant with `finished=true` rather than emitting a duplicate aborted message.


- **Session switch restores defaults when no model/thinking saved (2027-01-02 eighth audit)**: `switch_session` must resolve the opened session's saved model from the registry or fall back to the configured default model, and restore the saved thinking level or configured default clamped to that model, instead of keeping the previous session's model/thinking.


- **Exact/unique live session open lookup (2027-01-02 eighth audit)**: `session_open` must resolve live sessions exact-first (`find_live_unique`) and return an ambiguity error for duplicate prefixes instead of returning the first/prefix-matching entry.


- **Failed provider baseUrl resolution skipped (2027-01-02 eighth audit)**: provider-level `models.json` `baseUrl` resolution errors emit diagnostics and leave the built-in/default model URL untouched instead of applying an empty string.


- **MCP SSE overall timeout (2027-01-02 eighth audit)**: MCP HTTP SSE requests must be bounded by an overall `timeout_ms` deadline (in addition to the idle timeout) so periodic keepalive comments cannot hang a request; timeouts return `RpcFailure::Timeout`.


- **MCP HTTP redirect refusal (2027-01-02 eighth audit)**: the MCP HTTP client must be built with `redirect::Policy::none()` so 3xx responses fail as transport errors and custom auth headers/bodies are never replayed to another host.


- **JSON-safe redaction for non-string values (2027-01-02 eighth audit)**: `redact_json_fields` must replace non-string sensitive values (null/number/bool/object/array) with a quoted `"<redacted>"` string so redacted JSON stays parseable.


- **Skill command XML escaping (2027-01-02 eighth audit)**: `/skill` expansion must XML-escape the skill name and file path attributes with `escape_xml` so special path/name characters cannot break or inject prompt markup.


- **Prompt-template zero argument handling (2027-01-02 eighth audit)**: `$0` and `${0:-default}` resolve as missing arguments (empty/default), never as the first positional argument.


- **YAML double-quoted escape parsing (2027-01-02 eighth audit)**: `parse_yaml_scalar` must decode double-quoted escapes in one left-to-right pass (`\n`, `\t`, `\r`, `\"`, `\\`) so `\\n` yields literal backslash+n instead of a newline.


- **Nested gitignore matching and pruning (2027-01-02 eighth audit)**: `grep`/`find` must load `.gitignore` files per directory (including ancestors and nested directories), preserve leading `/` anchoring, match directory patterns at any depth, and prune ignored directories during traversal instead of descending and filtering afterwards.


- **Empty bracketed paste is a no-op (2027-01-02 eighth audit)**: `Key::Paste("")` must leave the editor content unchanged instead of clearing it.


- **Provider error classification precedence (2027-01-02 eighth audit)**: structured provider error classification must inspect all `type`/`code`/`status` fields and let any explicit permanent classification override a retryable label (e.g. `type: api_error` with `status: 401` is non-retryable).


- **Viewed-session delete guard resolution (2027-01-02 eighth audit)**: `session_delete` target selection must skip empty/null `sessionId` before falling back to `sessionPath`/`path`, and the viewed-session guard must resolve relative targets with the connection launch dirs/cwd and canonicalize before comparing, matching actual deletion resolution.


- **Windows path normalization roots (2027-01-02 eighth audit)**: `normalize_modified_path` must detect Windows drive (`C:`) and UNC (`//server/share`) roots as absolute and never pop them with `..`.


- **Mixed line-ending edit preservation (2027-01-02 eighth audit)**: `edit` must restore each output line using the corresponding original line terminator (mixed CRLF/LF/CR preserved), never globally rewrite endings when any CRLF exists.


- **Truncated SSE stream rejection (2027-01-02 eighth audit)**: `consume_sse` returns whether a callback stopped the stream; providers must reject clean EOF without their terminal marker (`message_stop` Anthropic, `response.completed`/`incomplete`/`failed` Responses, `[DONE]` or non-null finish_reason completions, finishReason Google) as a retryable `unexpected EOF before terminal SSE event` error.


- **Persisted/emitted clamped thinking on model change (2027-01-02 eighth audit)**: `set_model`/`cycle_model` that clamp the thinking level must append `thinking_level_change` alongside `model_change` and emit `SessionEvent::ThinkingLevelChanged` when the level changes.


- **Structured compaction cancellation (2027-01-02 eighth audit)**: compaction abort classification must use the structured `SummarizationError.cancelled` flag (set for StopReason::Aborted and cancel-interrupted retry waits), never a case-sensitive substring match on the error message; provider errors merely mentioning "cancelled" remain normal errors.


- **Reasoning-control sampling key protection (2027-01-02 eighth audit)**: `apply_sampling_params` must also reserve `reasoning_effort` and `enable_thinking` so model/level/request sampling params cannot override thinking configuration derived from the thinking level.


- **Wide-character-safe column overlays (2027-01-02 eighth audit)**: `overlay_ansi_columns` must never drop a wide CJK character that straddles the overlay boundary; blank the cells of the character outside the overlay and render the replacement over the covered cells so total display width and alignment are preserved.


- **Empty editor row copy prefix (2027-01-02 eighth audit)**: editor render metadata must set `copy_prefix_ends` for every editor row, including empty content width, so copying a full empty editor row excludes the `> `/two-space prompt prefix and yields empty text.


- **In-memory unread cursor rebaseline (2027-01-02 eighth audit)**: `observe_session_unread` must rebaseline `seen_counts` downward to the current message count when a session is compacted/rewritten (matching persisted `seenMessages`), so subsequent messages above the new count mark the non-current session unread again.


- **Bracketed-paste overflow draining (2027-01-02 eighth audit)**: `read_bracketed_paste_with` stores at most 10 MiB but must keep draining until the `ESC[201~` terminator (handling marker bytes split across reads) so overflow bytes never leak back into keyboard input.

- **ControlStore group retention timestamp (2027-01-02 eighth audit)**: terminal request groups are retained using `finished_at.unwrap_or(created_at).max(created_at)`, not `created_at` alone, so long-running groups are not garbage-collected immediately when they finish.

- **TUI view-meta stale field clearing (2027-01-02 eighth audit)**: applying view meta/snapshots must assign `current_session_file` and `current_session_label` from the incoming meta (clearing them when absent and clearing the label on identity change) instead of retaining a previous session's file/name.

- **TUI compaction rebuild optimistic cleanup (2027-01-02 eighth audit)**: transcript rebuilds/snapshots (including compaction transitions) must clear stale optimistic prompt entries/indexes and pending optimistic state.

- **Concurrent prune eviction safety (2027-01-02 eighth audit)**: `prune_inactive` must evict removed entries by `Arc::ptr_eq` against the current live-entry vector rather than replacing it from a stale snapshot, so sessions created concurrently are preserved.

- **Serve store lock before socket bind (2027-01-02 eighth audit)**: `dipi serve` must acquire its Hub/ControlStore lock (via `HubBuilder::build`) before removing or binding the local socket path, releasing it if binding fails; concurrent startups must not unlink each other's sockets.

- **Ordered view unsubscribe (2027-01-02 eighth audit)**: `session_view_unsubscribe` must run on the ordered normal dispatcher (not the immediate control lane) so a queued `session_view_subscribe` cannot win after unsubscribe.

- **Oversized bulk view frames (2027-01-02 eighth audit)**: bulk frames larger than the per-frame/remaining bulk budget must fail enqueue without adding pending frames or returning an ignored error response; the broadcaster marks the subscriber degraded and resyncs.

- **Constant-time token length check (2027-01-02 eighth audit)**: `constant_time_eq` must XOR lengths at `usize` width and compare every position up to the longer length so extra NUL-padded bytes are rejected.

- **Unix ControlStore lock ownership (2027-01-02 eighth audit)**: on Unix the control-store lock is an advisory `flock` kept open with inode verification (reacquiring if the path was replaced), and `StoreLock::drop` removes only its own lock file; no stale lock can be stolen or deleted by another process.

- **Embedded session validation roots (2027-01-02 eighth audit)**: embedded `session-file` validation allows only the server agent directory plus configured session directory roots, never the active session's parent directory.

- **Live session_list firstMessage (2027-01-02 eighth audit)**: live `session_list` entries include `firstMessage` derived from cached preview metadata so unnamed session titles remain stable across reloads.

- **Bounded line reader newline accounting (2027-01-02 eighth audit)**: `read_bounded_line` excludes the trailing `\n` delimiter from the frame payload limit check so frames accepted at exactly 32 MiB are not rejected.

- **MCP error redaction (2027-01-02 eighth audit)**: all MCP transport/JSON-RPC/server error text must pass through `dipi_ai::redact::redact_sensitive` before becoming tool results, statuses, or logs.

- **MCP stdio write poisoning (2027-01-02 eighth audit)**: a cancelled/timed-out/failed stdio write may leave a partial JSON-RPC line; the transport must be poisoned/closed and pending calls failed instead of reusing the corrupted stream.

- **MCP stdio response discrimination (2027-01-02 eighth audit)**: stdio response parsing must ignore messages containing a `method` field (server-initiated requests/notifications) even when their id collides with a pending request id.

- **Embedded RPC long-running calls (2027-01-02 eighth audit)**: embedded RPC `bash` and `get_mcp_prompt` requests run as spawned tasks with connection-scoped abort tokens so `abort_bash`/control commands remain responsive while commands run; disconnect cancels them.

- **Embedded RPC bounded stdin (2027-01-02 eighth audit)**: embedded RPC stdin reads use `read_bounded_line` with `MAX_WIRE_FRAME_BYTES`, returning an explicit frame-too-large error and recovering for later frames instead of unbounded `read_line`.

- **MCP negotiated protocol version (2027-01-02 eighth audit)**: after initialize (HTTP and stdio), subsequent MCP HTTP/SSE requests must send the server-negotiated `protocolVersion` rather than always `LATEST_PROTOCOL_VERSION`.

- **Workspace regular-file reads (2027-01-02 eighth audit)**: workspace `read_file` must reject any non-regular target (including FIFOs/sockets/devices) via `metadata.is_file()` before reading so it cannot block.

- **Print/JSON stdout failure propagation (2027-01-02 eighth audit)**: print mode must return a nonzero exit on stdout write/flush failure, and JSON mode must record event-callback write failures and fail the run rather than silently succeeding.

- **Read offset/limit overflow safety (2027-01-02 eighth audit)**: `read` must clamp/saturating-add `offset`/`limit` so huge limits cannot overflow and `limit: 0` returns empty content without a self-referential continue hint.

- **Grep CRLF line normalization (2027-01-02 eighth audit)**: `grep` must strip the trailing `\r` from CRLF input lines before regex matching, context capture, and output so `$`/`^$` work and no stray CR is emitted.

- **Relative session cwd normalization (2027-01-02 eighth audit)**: relative cwd values passed to session create/open/fork/default-dir must resolve once against the process current directory (`normalize_session_cwd`), never normalize against themselves into duplicated path segments.

- **Session tool message content preservation (2027-01-02 eighth audit)**: `session_send`/`session_ask`/request tool `message` values must validate non-blank but preserve original leading indentation and trailing newlines (`arg_content_str`), trimming only identifiers/keys.

- **Session loader/catalog consistency (2027-01-02 eighth audit)**: session JSONL loading must require the first non-empty line to parse as a valid session header (rejecting malformed pre-header lines/UTF-8) and skip invalid UTF-8/JSON lines after the header like catalog scans.

- **Bash partial-line diagnostic length (2027-01-02 eighth audit)**: bash output capture must track recent completed line lengths (bounded queue) and report the original total length of the line cut by tail truncation, not the trailing line/current-line length.

- **Prompt-template argument tokenization (2027-01-02 eighth audit)**: `parse_command_args` must enter/exit quote mode inside an existing token (`--flag=\"two words\"`), support backslash escapes outside quotes (`foo\\ bar`), and preserve a single token across quoted segments.

- **Fast context estimate honors context edits (2027-01-02 eighth audit)**: `estimate_context_tokens_fast` must apply the latest `context_edit` per target (removals and replacements) to projected messages instead of summing raw edited entries.

- **Post-loop continuation fresh cancel token (2027-01-02 eighth audit)**: when settlement drains a prompt queued just before `is_streaming` clears after an abort, it must install a fresh `CancelToken` in `abort_slot` and clear `run_aborted` before `continue \'run`, matching earlier continuation paths.

- **Case-insensitive header precedence (2027-01-02 eighth audit)**: provider/model/modelOverride headers must merge case-insensitively (newer scope removes any key equal ignoring ASCII case) so model headers reliably override provider headers and duplicates cannot accumulate.

- **No orphaned test files (2027-01-02 eighth audit)**: remove uncompiled/unreferenced test modules instead of leaving stale code that references removed APIs.

- **Retry abort token publication (2027-01-02 ninth audit)**: publish the retry cancel token in `abort_retry_slot` before emitting `AgentEnd { will_retry: true }` / `AutoRetryStart`, and clear it after the retry wait completes, so an immediate `abort_retry` reaction cannot be lost.

- **Single terminal retry event (2027-01-02 ninth audit)**: `run_assistant_with_retries` owns every `AutoRetryEnd` emission (failure, abort, or success); the outer run loop must not emit a second one, and an aborted retried attempt is reported as a failed retry.

- **Startup session-name persistence (2027-01-02 ninth audit)**: embedded CLI startup `--name` and new hub sessions must propagate `append_session_info`/`set_session_name` failures instead of discarding them; never start with an unpersisted requested name.

- **Empty directory env overrides (2027-01-02 ninth audit)**: empty `DIPI_AGENT_DIR`/`DIPI_SESSION_DIR` values are treated as unset through the shared `dipi_core::config::env_path` helper in CLI, hub runtime, hub launch dirs, and doctor so they never resolve to the current directory.

- **UNC root normalization (2027-01-02 ninth audit)**: `normalize_modified_path` must preserve the first two UNC components (`//server/share`) as the protected root so `..` never pops the share name.

- **Prompt XML attribute escaping (2027-01-02 ninth audit)**: use shared `dipi_ai::util::escape_xml` for all generated XML attributes in prompt markup (`@file` tags, TUI pending text-file tags, project-context paths, skill tags) so paths/names with special characters cannot break markup.

- **File tools reject non-regular files (2027-01-02 ninth audit)**: `read`, `edit`, and explicit-file `grep` must require `metadata.is_file()` after path resolution so FIFOs, char devices, and sockets fail with a clear error instead of blocking or looping.

- **File tool scan cancellation (2027-01-02 ninth audit)**: `read` must check the cancel token on every scanned line and `ls` on every directory entry so long scans abort promptly with `Operation aborted`.

- **Session tool target trimming (2027-01-02 ninth audit)**: array-form `targets` strings/objects and `requests[]` session IDs in `dipi-tools/src/session.rs` must be trimmed and blank-rejected like scalar `sessionId` arguments.

- **YAML inline comments (2027-01-02 ninth audit)**: strip unquoted YAML ` #...` inline comments (respecting single/double quotes and escapes) before scalar parsing so booleans and quoted descriptions parse correctly.

- **MCP prompt metadata sanitization (2027-01-02 ninth audit)**: prompt catalog/JSON labels (server, prompt name, argument names) and prompt message roles from MCP servers must be redacted, control/whitespace-collapsed, and length-bounded before system prompt or model/UI exposure.

- **MCP HTTP reinitialize serialization (2027-01-02 ninth audit)**: concurrent 404 responses on an HTTP MCP client must serialize reinitialization with an async lock and epoch recheck so only one initialize runs and all callers retry against the new session.

- **MCP HTTP response id match (2027-01-02 ninth audit)**: `normalize_batch_response` must require a single JSON-RPC object response id to equal the request id (and reject missing/mismatched ids), matching batch and stdio/SSE validation.

- **MCP resource_link description (2027-01-02 ninth audit)**: `block_to_content` must include the `description` field of `resource_link` blocks in the rendered text instead of computing and discarding it.

- **MCP config command env (2027-01-02 ninth audit)**: `resolve_config_value` `!command` helpers must receive the resolved MCP env map so commands can read previously resolved env values like `$VAR` references do.

- **JSON container redaction (2027-01-02 ninth audit)**: `redact_json_fields` must replace the entire balanced `{...}`/`[...]` value of a sensitive key (string/escape aware) with `"<redacted>"` so nested object/array secrets do not leak and JSON stays valid.

- **Debug log privacy and home expansion (2027-01-02 ninth audit)**: debug log files are opened with Unix `0600` (and newly created parent dirs `0700`), and `~`/`~\` expansion uses HOME then USERPROFILE then HOMEDRIVE+HOMEPATH like the shared home resolver.

- **TUI optimistic prompt reconciliation with attachments (2027-01-02 ninth audit)**: optimistic user entries must be tracked by the exact prompt message text sent (including pending text-file `<file>` blocks) and removed by their indexed op id when the authoritative view item arrives, so attachment prompts are not shown twice.

- **TUI failed prompt attachment restoration (2027-01-02 ninth audit)**: when a background prompt RPC fails (normal, steer, or queue), restore its drained pending images/text files to the current draft (merging before any newly added attachments) and restore the raw editor text when empty; drop backups on success/stale results.

- **TUI state atomic private saves (2027-01-02 ninth audit)**: `tui-state.json` writes must use unique same-directory temp files with fsync/rename (`write_private_file_atomic`, 0600) and create a missing state directory owner-private (0700), so concurrent TUI instances cannot corrupt or clobber a shared fixed `.tmp`.

- **TUI markdown code fence closing (2027-01-02 ninth audit)**: renderer code fences track opening marker char and length; closing requires the same char, at least the opening length, and only whitespace after, so inner shorter/info-bearing fences stay code content.

- **Immediate abort after submit (2027-01-02 ninth audit)**: install the run's fresh `CancelToken` in `abort_slot` while holding `dispatch_lock` before spawning/running the loop (submit, send_with_mode, try_start_if_idle, prompt, compaction resume), and pass it into the loop, so aborts right after acceptance cannot be lost.

- **Standalone bash session identity (2027-01-02 ninth audit)**: `run_bash_with_cancel` must capture the starting session id/file and only append the `BashExecutionMessage` when the active `SessionManager` identity still matches, preventing old-command output leaking into switched/new/forked sessions.

- **Compaction credential failure error sequence (2027-01-02 ninth audit)**: `run_compaction_internal_marked` credential-resolution failure must increment `error_seq` before emitting/persisting the error, matching other compaction failures for wait/watch baselines.

- **OpenAI non-streaming block order (2027-01-02 ninth audit)**: the OpenAI-compatible JSON fallback must append `reasoning_content`/`reasoning` thinking before `content` text, matching streaming order.

- **Null provider error fields (2027-01-02 ninth audit)**: OpenAI-compatible, Google, and OpenAI Responses stream handlers must ignore present `"error": null` fields and proceed with successful chunks/terminal events.

- **Retry-After overflow safety (2027-01-02 ninth audit)**: `header_retry_after` converts seconds to milliseconds with saturating multiplication so huge provider headers cannot panic or wrap.

- **Delete modal hit columns (2027-01-02 ninth audit)**: store delete-confirmation button hit ranges as absolute terminal columns by adding `main_x` to modal-relative columns, matching pending prompt cancel hits and mouse coordinates.

- **Zero session index rejection (2027-01-02 ninth audit)**: `/resume 0` and `/delete 0` are invalid 1-based indexes; use `checked_sub(1)` and report `Invalid session number: 0` instead of resolving to the first session.

- **Autocomplete mid-token splice (2027-01-02 ninth audit)**: accepting a completion must replace the entire current token from `autocomplete_start` through the next whitespace (consuming one existing separator space when the replacement ends in a space), not only up to the cursor, so suffix characters are not duplicated.

- **Editor undo granularity (2027-01-02 ninth audit)**: autocomplete acceptance must record one undo snapshot before splicing and Tab (`  `) must insert via a single `insert_str` snapshot, so each user action undoes in one step.

- **Autocomplete overlay hit testing (2027-01-02 ninth audit)**: autocomplete overlay clicks only count when x is inside the main content columns (`x > main_x && x <= main_x + main_w`), so sidebar/right-panel clicks on the same row are not captured.

- **Pane-safe modal/fold hit testing (2027-01-02 ninth audit)**: question modal option clicks must be inside the modal box columns; sidebar/right-panel clicks must return after pane handling and never fall through to transcript fold hit maps (which also require main-content x).

- **Stale autocomplete on session switch (2027-01-02 ninth audit)**: when a view snapshot changes session identity, clear autocomplete items/selection/start so old-session completion state cannot be accepted into the new session draft.

- **Request status/cancel policy (2027-01-02 ninth audit)**: `control_request_status` and `control_request_cancel` must call `policy_action_allowed` with `request_status`/`request_cancel` before accessing request records for Agent requesters.

- **Watch notify-owner policy (2027-01-02 ninth audit)**: for Agent requesters, the implicit notify owner is the caller's own session and must not be rejected by `allowedTargets`; watched targets are already validated via `check_target`.

- **Session catalog pre-header validation (2027-01-02 ninth audit)**: `parse_session_info_limited` must skip only blank lines before the first non-empty line and return `None` for invalid UTF-8/JSON or non-session headers, matching `load_raw_entries_limited`/`parse_session_header_limited`.

- **Live session file matching (2027-01-02 ninth audit)**: `remove_live_by_file` must match by exact path string or when both canonicalizations succeed and are equal; two failed canonicalizations (`None == None`) must never count as a match.

- **Live delete relative paths (2027-01-02 ninth audit)**: `session_delete` must resolve path queries against the connection launch cwd before `find_live_unique` so a relative `sessionPath` reaches the live abort/queue-clear branch; `remove_live_by_file` defensively clears queues, aborts matched sessions, and removes them.

- **Idempotent request replay ordering (2027-01-02 ninth audit)**: `control_request` must compute and check the idempotency ledger before target resolution/chain checks so replaying a stored key returns the existing receipt even when the target is no longer live; retain the transactional recheck inside `mutate`.

- **Non-persisted branch safety (2027-01-02 ninth audit)**: `SessionManager::create_branched_session` must reject non-persisted sessions (`persist == false`) instead of returning/storing a phantom `session_file` path that was never written.

- **Attached remote launch context (2027-01-02 ninth audit)**: attached remote connect paths (`create_remote_session`/host wrappers) must send `init_client {options,cwd}` before `session_create`, matching unattached/reconnect setup so connection launch cwd/options drive later `session_list`/`session_open`/delete resolution.

- **Verbatim user prompts (2027-01-02 tenth audit)**: `Hub::control_send` must prepend the visible cross-session source header only for Agent senders; User prompts (including TUI input) are persisted exactly as sent. `source_header(User)` returns `user` for ask envelopes.

- **Optimistic prompt correlation (2027-01-02 tenth audit)**: persist `clientOpId` in prompt origin/source metadata, carry it on `ViewItemKind::User`, and reconcile TUI optimistic entries by op id (text fallback) so server-side skill/template expansion does not duplicate prompts.

- **Local `/clear` view isolation (2027-01-02 tenth audit)**: `/clear` must hide all current view item ids until the next snapshot so streaming patches for pre-clear items never resurrect transcript rows.

- **Serve parent directory permissions (2027-01-02 tenth audit)**: creating/missing socket or HTTP token parent directories uses owner-private 0700; existing parent directories such as `/tmp` or a user home must never be chmod-ed. Socket/token files remain 0600.

- **TUI `/model` exact-first matching (2027-01-02 tenth audit)**: `/model <query>` must prefer exact provider/id, id, or display-name matches before substring matches.

- **Delete-current fallback inheritance (2027-01-02 tenth audit)**: when `/delete` confirmation deletes the only/current session and creates a fresh one, `session_create` must inherit the active model/thinking level and current workspace cwd like `/new`.

- **Lease entry identity (2027-01-02 tenth audit)**: `sync_leases` must keep/replace session lease guards based on the resolved `SessionEntry` identity (not just map key), so an evicted/reopened session under the same id cannot leave a stale guard on the old entry while the new entry is unleased.

- **Target id verification (2027-01-02 tenth audit)**: `ensure_live_target` must verify the lazily opened entry's session id matches the requested target id and must not return or keep a mismatched new entry in the live index.

- **Idempotent request replay mode (2027-01-02 tenth audit)**: idempotency replay must return the recorded group's aggregate mode, not the retried `spec.mode`.

- **Live delete/rename relative path resolution (2027-01-02 tenth audit)**: `session_rename` with a relative `sessionPath` must resolve it against the connection launch cwd before live lookup so the live session is renamed instead of a duplicate disk open.

- **JSON-valid redaction (2027-01-02 tenth audit)**: `redact_sensitive` must keep complete JSON inputs valid (including secrets inside escaped JSON string values) while preserving raw escapes/spans for unchanged strings; sensitive JSON keys redact their values structurally.

- **Per-model thinking clamp (2027-01-02 tenth audit)**: `resolve_session_model_settings` must clamp configured `modelThinkingLevels` entries with `Model::clamp_thinking`, matching default-level handling.

- **Early retry-loop abort flag (2027-01-02 tenth audit)**: `run_assistant_with_retries` must mark `run_aborted` when it returns early due to cancellation at loop entry so the run settles `aborted: true`.

- **Sanitized MCP command metadata (2027-01-02 tenth audit)**: `AgentSession::get_commands` must emit MCP prompt command/server/prompt/argument labels and descriptions via the sanitized prompt catalog (`prompts_json`), never raw MCP strings.

- **MCP dual transport rejection (2027-01-02 tenth audit)**: MCP config validation (`validate_server`) and `resolve_servers` must reject entries that specify both `command` and `url`.

- **Embedded RPC steer/follow-up states (2027-01-02 tenth audit)**: embedded RPC `steer`/`follow_up` must go through `AgentSession::send_with_mode` and reject idle targets with `not_streaming` instead of queuing stranded prompts.

- **Multi-prompt print/JSON exit status (2027-01-02 tenth audit)**: print and JSON modes must exit nonzero when any prompt in a multi-message run fails/aborts, not only the last result.

- **Grep byte-boundary truncation notice (2027-01-02 tenth audit)**: grep must report truncation/notice whenever any output line was omitted, including when retained output length equals the 50KB limit exactly.

- **Case-insensitive `/ws` Bearer auth (2027-01-02 tenth audit)**: serve `/ws` Authorization parsing must match the Bearer scheme case-insensitively with trimmed/whitespace-tolerant scheme-token separation.

- **Iterative session tree building (2027-01-02 tenth audit)**: `SessionManager::get_tree_value` must construct deep session trees iteratively (explicit stack) so long linear parent chains cannot overflow the stack.

- **WsStream teardown (2027-01-02 tenth audit)**: `WsStream` must cancel and release its reader/writer bridge tasks on drop via a cancel token so blocked socket reads/writes cannot leak tasks or keep the connection open.

- **Workspace-name rollback (2027-01-02 tenth audit)**: `AgentSession::set_workspace_name` must restore the previous in-memory header `workspaceName` (including absence) if persistence fails.

- **Serve startup cleanup (2027-01-02 tenth audit)**: failures resolving the HTTP token or binding the HTTP listener after the local listener is bound must drop the listener, remove the Unix socket, shut down the hub, and release the store lock.

- **MCP stdio EOF ordering (2027-01-02 tenth audit)**: stdio reader teardown must mark `closed` before draining pending requests while holding the pending lock, and request insertion must re-check `closed` under that lock so no request can register after EOF.

- **Ask pending-request quota (2027-01-02 tenth audit)**: `Hub::control_ask` must enforce the Agent `maxPendingRequestsPerSession` quota transactionally before inserting its ephemeral active request, matching `control_request`.

- **Deterministic hit-test regression (2027-01-02 tenth audit)**: tests reading question hit rows must select a specific option index rather than arbitrary `HashMap` iteration order.

- **README and docs layout (2027-01-02)**: keep `README.md` concise (overview, build, quick start, minimal configuration). Put detailed behavior, interfaces, TUI, serve, and operational documentation in topic-named files under `docs/` (for example `docs/configuration.md`, `docs/tui-layout.md`, `docs/serve-protocol.md`). Avoid turning the README into a long documentation index.

- **Non-streaming provider error payloads (2027-01-02 eleventh audit)**: OpenAI-compatible, Anthropic, and OpenAI Responses JSON fallbacks must treat top-level `error` payloads and Responses `status:"failed"` as provider errors (never successful empty responses), preserving structured retry classification and redaction via `ProviderError`.

- **Provider refusal/safety/reasoning content (2027-01-02 eleventh audit)**: OpenAI-compatible refusal finish/fields, Google safety/malformed-tool finish reasons, and Responses non-streaming reasoning summaries/refusals must map to visible content and/or `StopReason::Error` with non-empty `error_message`; Anthropic `redacted_thinking` blocks must round-trip in requests and non-streaming responses.

- **Redaction field and line-scan coverage (2027-01-02 eleventh audit)**: sensitive JSON/field names must match case/separator variants (`clientSecret`, `refreshToken`, `secretKey`, `apiKey`, `accessToken`, etc.); JSON-decoded line scanning must treat newline/quotes/brackets as key boundaries; whitespace around `:`/`=` includes tabs; header-like keys on `:` redact to end of line; quoted values honor escaped quotes.

- **Provider auth/routing construction (2027-01-02 eleventh audit)**: generated provider auth headers must be suppressed whenever any configured auth header is present (`Authorization`, `x-api-key`, `x-goog-api-key`, `api-key`); Azure Responses API-key auth uses `api-key` (never Bearer), appends `/responses` before query strings, and Anthropic OpenRouter affinity defaults to `x-session-id` with `sessionAffinityFormat:"openrouter"` like other APIs.

- **Path helper safety (2027-01-02 eleventh audit)**: `dipi_ai::util::ensure_private_dir` must only chmod directories it creates (never existing directories; shared roots like `/tmp` or custom session dirs must keep permissions), and `expand_tilde_with_home` must strip repeated leading `/`/`\\` after `~`/`~/` so `~//etc/passwd` stays under the home directory.

- **Mixed line endings through edit mutations (2027-01-02 eleventh audit)**: `edit` must track per-newline original terminators through edits so deleting/inserting lines preserves untouched lines' CRLF/LF/CR endings and new lines inherit the neighboring/default terminator.

- **Edit resource bounds (2027-01-02 eleventh audit)**: `edit` must reject files larger than 16 MiB before reading, honor cancellation around read/normalize/apply/diff/write stages, bound `diff`/`patch` details to 50 KiB with an explicit truncation marker, and avoid overflowing diff DP size checks.

- **Gitignore traversal boundary (2027-01-02 eleventh audit)**: `grep`/`find` load ancestor `.gitignore` files only up to the nearest `.git` repository root; without a repo root, only the search root's own `.gitignore` applies (never `/`, `$HOME`, or unrelated ancestors).

- **Grep context memory bound (2027-01-02 eleventh audit)**: grep's before-context queue must store already-truncated 500-char previews (plus a truncation flag) rather than full up-to-1MB lines, keeping memory bounded.

- **Session projection fidelity (2027-01-02 eleventh audit)**: entry timestamps for custom/branch/compaction projections must come from the session entry's stored RFC3339 `timestamp`; assistant messages with empty provider/model must not overwrite the last valid model; pruning must retain model from removed assistant messages when both provider/model are non-empty.

- **HTML export safety and completeness (2027-01-02 eleventh audit)**: `export_session_html` must refuse any output path resolving to the active session JSONL file and must render the full session path history (including pre-compaction messages and checkpoint summaries), not only the active post-compaction context.

- **Session branch/persistence integrity (2027-01-02 eleventh audit)**: branch creation must fail closed if pruned history cannot be reloaded (never write a branch missing history), update `session_dir` after cwd changes, and `persist_snapshot` must clear `migrated` after a successful rewrite.

- **Watch cleanup semantics (2027-01-02 eleventh audit)**: deleting a session must leave already-terminal watch history untouched; only watches owned by the deleted session are cancelled, while watches observing the deleted target stay pending with that target marked `targetClosed`/`target_closed` so normal `onTargetError`/mode aggregation and notices run.

- **Idempotency key normalization (2027-01-02 eleventh audit)**: blank/whitespace `idempotencyKey` values are ignored (treated as absent) and stored trimmed so independent requests never share one empty-key dedup entry.

- **Degraded subscriber resync under traffic (2027-01-02 eleventh audit)**: a degraded broadcaster subscriber must not skip `publisher_tick` when inputs arrive; inputs are dropped/replaced while still falling through to the periodic snapshot resync until successful.

- **Inbox delivery vs ack race (2027-01-02 eleventh audit)**: inbox delivery must re-check pending/unacked immediately before enqueueing, and delivered/held/retry transitions must only update records that are still unacked and pending (never overwrite `acked`/`delivery_status:"acked"`).

- **Serve graceful shutdown coverage (2027-01-02 eleventh audit)**: `dipi serve` must stop the HTTP accept loop on hub shutdown, cancel active local/WebSocket connections via a shutdown bridge, and treat SIGINT/Ctrl+C on Unix/Windows the same as SIGTERM for orderly session shutdown, socket cleanup, and store-lock release.

- **WebSocket handshake leftover bytes (2027-01-02 eleventh audit)**: both serve's HTTP request reader and the remote client handshake must preserve bytes read after the header terminator and feed them into the WebSocket frame reader (server chains `body_prefix`; client wraps leftover in a prefixed stream).

- **Serve incoming frame validation (2027-01-02 eleventh audit)**: HTTP header block limit is strictly 64 KiB including when terminator is present; duplicate headers combine (`; ` for Cookie, `, ` otherwise) while duplicate Content-Length is rejected; local IPC and WebSocket text frames must reject invalid UTF-8 (local parse error, WS close 1007) instead of lossy decoding.

- **Serve directory resolution (2027-01-02 eleventh audit)**: serve resolves the effective agent directory once (`--agent-dir` non-empty, else `DIPI_AGENT_DIR`, else default) and uses it for hub, settings/policy, and debug logs; `--agent-dir ""` is rejected; `init_client` normalizes relative cwd against the server current directory exactly once.

- **Persistence failure settlement consistency (2027-01-02 eleventh audit)**: `LiveState.streaming` is driven only by `AgentStart`/`TurnStart`/settlement (never assistant `MessageStart`/`MessageUpdate`), so standalone persistence-error assistants do not leave streaming stuck; fatal assistant/tool persistence failures skip settlement continuation, and `append_queued_prompts` re-queues the failing plus unprocessed prompts in order instead of dropping them.

- **Cwd change rollback (2027-01-02 eleventh audit)**: `AgentSession::set_cwd` must restore the previous cwd (self, session header, resources loader, and rebuilt system prompt) if applying the system prompt or persisting the session snapshot fails.

- **Queue push vs settlement serialization (2027-01-02 eleventh audit)**: public `try_push_steering`/`try_push_follow_up` acquire `dispatch_lock` and reject non-streaming sessions (`not_streaming`), while locked helpers are used by callers already holding dispatch; inbox delivery retries `not_streaming` as contention so prompts cannot be stranded after settlement.

- **Remote timed-out request suppression (2027-01-02 eleventh audit)**: the RemoteSession writer must skip any queued frame whose request `id` is no longer pending (timed out/cancelled) so side-effecting commands are never executed after the caller received an error.

- **View-model patch bounds/saturation (2027-01-02 eleventh audit)**: append/tool patch ops may only create a block when `content_index == blocks.len()` (never fill arbitrary gaps or allocate unbounded placeholders), and item versions/next ids/seq arithmetic must saturate instead of overflowing/panicking.

- **Attachment binary/empty validation (2027-01-02 eleventh audit)**: image attachments must reject zero-byte files and read at most 10 MiB via a bounded reader; NUL binary detection must occur on the full bounded read before truncating text content (both `/attach` and workspace `read_file`).

- **TUI session target safety (2027-01-02 eleventh audit)**: `/delete <prefix>` must resolve exact id/path first and reject ambiguous prefixes instead of deleting an arbitrary match; `rename_target` must be cleared on new/switch/snapshot identity changes so stale sidebar rename targets cannot rename a previous session.

- **Rendered line metadata/style preservation (2027-01-02 eleventh audit)**: prepending transcript prefixes must shift every `RenderedLine.links` column span by the prefix display width; search highlighting must preserve `copy_skip`, `source`, and other copy metadata; sidebar filter row must use an ANSI style constant (never emit literal `38;5;215`).

- **CSI-u Enter parsing (2027-01-02 eleventh audit)**: plain CSI-u/kitty Enter (`13u`, `57414u`, with no modifier field) maps to Enter; Ctrl+Enter requires an explicit modifier field with Ctrl (`13;5u`); Shift+Enter remains `13;2u`.

- **Shutdown response drain (2027-01-02 eleventh audit follow-up)**: the `shutdown` RPC must flush its response (`OutQueue::wait_drained` bounded) before `hub.shutdown()` cancels connection bridges.

- **Skill path tilde safety**: `dipi-skills::format::resolve_path` must use shared `dipi_ai::util::expand_tilde` so `~//...`/mixed-separator paths stay under home like other path consumers.

## 2027-01-02 Twelfth whole-repository audit hardening

- **Provider block framing**: Anthropic non-streaming fallback creates each content block once (including `redacted_thinking`); OpenAI Responses streaming refusal deltas accumulate in a single refusal text block closed through the shared open-block path.
- **MCP transport**: treat JSON-RPC `"error": null` as absent in stdio/HTTP/SSE responses; HTTP notifications retry transport errors and retryable statuses (408/429/5xx) up to 3 attempts with 100ms delay like requests; prune `dipi-mcp-` temp outputs after writing the new file so at most 64 remain.
- **Control cancellation**: hub RPC `session_wait`/`session_ask` bridge connection `CancelToken` into the control watch channel, and serve waits briefly for `session_bash`/`session_wait`/`session_ask` cancellation cleanup before dropping a canceled worker.
- **HTTP/WebSocket framing**: reject malformed `Content-Length` headers, count the terminating CRLFCRLF within the 64 KiB HTTP header cap on serve and client handshake, validate text-only/fragment state/UTF-8/JSON on serve WS (1002/1007/parse error), and close invalid client `WsStream` fragmentation with 1002.
- **Diagnostics/auth/TUI/lifecycle**: `dipi doctor` reports `resolve_servers` diagnostics; blank runtime API keys fall back to configured auth; TUI modals consume mouse events (only mouse-up activates modal clicks); live `session_delete` removes the session file before mutating live queues/abort state so storage failures leave the session untouched.
