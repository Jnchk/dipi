# TUI Transcript

## User prompts

- Transcript user prompts render as a
  full-width light-orange (`256-color 215`) background box with padding rows and a
  `>>> ` prompt prefix, clearly separating user turns from assistant replies.

- Transcript user prompts render with a `>>> ` prefix inside a full-width light orange
  background box; main text aligns at column 4 (prompt `>>>` and assistant `●` markers
  at column 0). Prompts exceeding 6 visible lines fold by default to 5 lines plus a
  `    ▸ … N more lines` hint (with `[N image(s)]` when image attachments are hidden);
  clicking the box toggles expansion to the full prompt, persisted per user entry
  until history reload/clear. Activity status is a real icon + label in the fixed input footer; it
  is never rendered as a scrollable transcript text line.

## Process folding and expanded details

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

## Fold interaction, selection, and copy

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

## Text width and Markdown

- All remaining UI-generated ellipses keep one space before `…` when preceded by text
  (e.g. child fold summary `Thinking …`, truncated previews like `bash({"cmd …`);
  leading ellipses such as `… N more lines` are unchanged.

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

## Transcript safety and copy

Model/user/tool/history/Info text is filtered for terminal safety before display:
C0 control characters are shown as Unicode control pictures (`ESC` -> `␛`, `BEL` ->
`␇`, ...), DEL as `␡`, C1 as `�`, tabs as four spaces, and line breaks as `␊` at the
ANSI boundary. Raw ESC/OSC/CSI from content is never executed (only renderer SGR and
validated OSC 8 links are emitted); editor input drops control characters and
notification text is sanitized. Selection copy decodes control pictures back to the
original control bytes, preserving original content.

Prefixing a rendered line shifts its OSC 8 link column spans by the prefix display width, and search highlighting preserves copy metadata (`copy_skip`, raw `source`, prefixes/join flags). The sidebar filter row uses the light-orange ANSI style rather than literal style text.
