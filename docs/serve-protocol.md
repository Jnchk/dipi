# Serve Session Protocol (v2)

## Session control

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

## Message content and source headers

- Local user prompts sent from the TUI are stored and displayed verbatim; only cross-session Agent messages carry the visible `[dipi session message from ...]` source header.

WebSocket upgrades preserve any frame bytes that arrive in the same read as the HTTP request/response headers: the server chains buffered `body_prefix` bytes ahead of the socket read half and the client feeds handshake leftover bytes through a prefixed stream.

Incoming serve frames are strict: HTTP headers over 64 KiB are rejected, duplicate headers combine (`Cookie` with `; `, others with `, `) except duplicate `Content-Length` which errors, and invalid UTF-8 in local IPC frames returns a parse error while invalid UTF-8 WebSocket text frames close with code 1007.

Serve resolves its effective agent directory once (`--agent-dir` > `DIPI_AGENT_DIR` > `~/.dipi`) for hub storage, `settings.json` policy, and debug logs; an empty `--agent-dir` is rejected, and `init_client.cwd` resolves relative paths against the server process cwd once.
