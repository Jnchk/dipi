# TUI Commands and Keybindings

## Slash commands and shortcuts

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

`/delete <query>` prefers exact session id/path matches and reports an error for ambiguous prefixes. Sidebar rename targets are cleared whenever a new/switch session starts or a snapshot changes session identity.
