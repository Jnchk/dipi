# Tools and Attachments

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

`edit` preserves each original newline's terminator (CRLF, LF, or CR) even across insertions/deletions in mixed-ending files; newly inserted newlines inherit the preceding/default terminator.

`edit` rejects files over 16 MiB before reading, checks cancellation between expensive stages, and caps `diff`/`patch` details at 50 KiB with explicit truncation markers.

`grep`/`find` apply nested `.gitignore` files and ancestor `.gitignore` files only up to the nearest `.git` repository root (no repository: search root only), never walking to filesystem root or home.

Grep before-context buffering stores 500-character truncated previews rather than full lines, bounding context memory on very long-line files.

Image attachments reject empty files and use a bounded 10 MiB reader (not an unbounded read after metadata); binary NUL checks run on the `limit + 1` read before text truncation so a trailing NUL cannot hide.
