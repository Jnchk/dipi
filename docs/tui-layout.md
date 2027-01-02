# TUI Layout and Presentation

The interactive terminal UI is implemented directly with ANSI escapes and raw input
(no external TUI crate): POSIX `termios`/`poll` on Linux/macOS and Windows Console
virtual-terminal raw mode (`ENABLE_VIRTUAL_TERMINAL_INPUT`/`PROCESSING`, `ReadConsoleW`,
UTF-8 output code page, `GetConsoleScreenBufferInfo` sizing) on Windows. Presentation,
layout, keybindings, mouse/paste handling, and fold behavior are identical across
platforms. It provides:

## Layout, sidebar, and right panel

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

## Transcript scrolling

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

## Input footer, activity status, and notifications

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

## Header, metadata, and working directory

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
