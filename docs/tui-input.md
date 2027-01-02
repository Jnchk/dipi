# TUI Input and Editing

## Editor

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

## Pending prompts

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

## Autocomplete

- `/` and `@` autocomplete appears as an overlay list above the input (up to 12 rows,
  up to 50 candidates) covering the bottom transcript rows without shrinking the
  transcript or pushing history upward. Slash completion requires `/` at the start of
  a trimmed line and no whitespace in the current token; `@` starts file completion;
  plain tokens containing `/` or starting with `.` complete by prefix. Enter on slash
  completion accepts and executes; Tab/click accepts into `/name ` without executing;
  file completion inserts the path without `@` and keeps a directory list open.

## Streaming keys and queue semantics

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

## Cancellation and clearing

- `Esc`/`Ctrl+C` cancel generation while streaming; when idle `Esc` does nothing
  (it no longer clears the draft, avoiding accidental follow-up aborts), `Ctrl+C`
  clears a non-empty draft, and `Ctrl+Q` or empty `Ctrl+C` quits

Plain CSI-u/kitty Enter (`13u`/`57414u` with no modifier field) is Enter (steer while streaming), not Ctrl+Enter; Ctrl+Enter requires an explicit Ctrl modifier (`13;5u`/`57414;5u`).
