# Sessions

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

Projected custom/branch/compaction messages keep their persisted entry timestamps; legacy assistant messages with empty provider/model do not override the session model; pruning retains a removed assistant's model/provider for projection.

HTML export refuses to overwrite the active session JSONL file and renders the complete session path history (including pre-compaction messages and checkpoint summaries).

Branch creation reloads pruned history fail-closed before writing a branch file, updates the manager's `session_dir` after cwd changes, and a successful `persist_snapshot` migration rewrite clears the pending migration flag.

Live streaming state derives only from run/turn boundaries (not standalone persistence-error assistant events). Fatal assistant/tool persistence failures stop the run instead of continuing queued prompts, and queued prompts that fail to append are re-queued in order rather than dropped.

A failed `session_set_cwd`/`cd` (for example snapshot persistence failure) rolls back the in-memory cwd, session header cwd, resource loader cwd, and rebuilt system prompt so memory never diverges from disk.

Queue pushes serialize with run settlement via the dispatch lock and reject idle/not-streaming sessions (`not_streaming`); inbox delivery treats that contention as retryable.
