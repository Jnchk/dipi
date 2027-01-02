# TUI Sync and Session View Model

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

## Compaction status and session lifecycle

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

## Session metadata, live state, and background RPC responses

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

- Session-scoped background RPC responses (model/thinking/context/name/workspace/MCP/etc.)
  are ignored when the user has switched to another session before they arrive.

A degraded subscriber drops incoming patches while still running its periodic snapshot resync on every tick; continuous streaming traffic cannot starve resync.

Apply patch append/tool ops only onto an existing block or a new block at exactly the current length; malformed far-out indices are ignored without allocation. Version and sequence counters saturate.
