# TODO / Future Work

## Repository structure refactor (completed 2027-01-01)

- Completed per [`docs/design_repo_structure_refactor.md`](docs/design_repo_structure_refactor.md): added `dipi-session` and `dipi-serve`, slimmed `dipi-cli` to `main`/`doctor`, split core agent/hub control-engine-rpc/client modes-view-model/mcp client/skills/tui modules and test monoliths, removed legacy cli re-exports; all unit/mock/e2e/PTY tests pass and docs are synced.

## TUI crate extraction (completed 2027-01-01)

- Completed per [`docs/design_tui_crate_extraction.md`](docs/design_tui_crate_extraction.md): extracted `crates/dipi-tui` with responsibility modules (`app/{events,input,rpc}`, `transcript/render/*`, split tests), moved `debug_log` to `dipi-client`, removed `dipi-cli` compatibility re-exports, migrated 136 TUI tests + 4 golden fixtures (`R100`) + performance benchmark; verified fmt/clippy/workspace tests/PTY/e2e/legacy brand/Windows GNU/musl release/temp real-binary smoke and deployed `~/.me/bin/dipi`.

## Session communication/control v2 (completed 2026-12-31; audit hardening 2027-01-01)

- Implemented per `docs/design_session_communication.md`: explicit-target serve v2, durable ControlStore/request/group/reply/watch/inbox/outbox/recovery, `session_wait`/`session_ask`, default-off `session_*` tools and `sessionControl` policy. Follow-ups not in this scope: cross-hub/cross-machine communication, stream/SSE incremental event subscription, default Agent dangerous admin actions.
- Audit remediation completed 2027-01-01 (ACL separation, partial option merging, early failure summaries, queue/settle race, viewed-delete guard, Windows stale lock, precise abort scopes, ack/delivery suppression, bounded results/fullRef, bounded ControlStore GC + backup fallback, weak control loop, explicit TUI v2 commands, `queueId`, `sinceMessageCount`, non-live delete cleanup, reconnect/create cleanup, bounded queue-clear items, `sourceToolCallId`, live preview, User inbox filter, ephemeral ask recovery, and edge-case regression tests).

## Workspace checkpoints / change review (planned, phase 2)

- Implement workspace-level baseline snapshots, change listing, diff, Keep, and
  Revert across `write`/`edit`/`bash` side effects per
  [`docs/design_workspace_checkpoints.md`](docs/design_workspace_checkpoints.md). This is the
  phase-2 design only: no tool-level phase-1 snapshots, no CoW/overlay sandbox, and
  no external `git` dependency in the MVP.

## Extension system boundary (explicitly deferred)

The agent core exposes `dipi_core::extensions::ExtensionHost` with `before_tool_call` /
`after_tool_call` hooks and a `registered_tools()` placeholder. Planned design:

1. **Plugin manifest**: JSON manifest (`name`, `version`, `tools`, `commands`,
   `hooks`, `skills`, `mcpServers`) loaded from configured paths/packages.
2. **Extension host process**: optional standalone JSON-RPC subprocess (Node/TS
   runner or native plugin) with manifest-declared methods. Agent loop emits
   lifecycle events through `EventBus` adapters; hook calls are async with
   cancellation/timeouts and never hardcoded in provider/loop code.
3. **Declarative extensions**: skills/prompt templates/themes/MCP entries need
   no code execution and are already parsed from config/resource paths.
4. **Custom tool registration**: wrap host-provided JSON Schema tool descriptors
   into the same `Tool` trait used by built-ins/MCP.
5. **Custom TUI components**: extension UI request/response records over JSONL
   (see dipi's RPC extension UI protocol) rendered by `dipi-tui` (`dipi-tui`, no legacy cli re-export).

## Serve / cross-platform follow-ups

- Platform packaging docs/examples: Windows Task Scheduler/single-instance service and
  macOS launchd agent for `dipi serve`; optional explicit Windows named-pipe ACL
  hardening. Native Windows TUI/serve, named-pipe IPC, `tui.json` auto-start, and
  remote `--host` WebSocket client are implemented.
- Desktop GUI and browser Web UI were removed per user request; the TUI (+ CLI
  print/JSON/RPC and the `serve` daemon for shared TUI sessions) is the supported
  interface. Preserve the optional HTTP/WebSocket server transport (`--http`/`--token`,
  `/health`, `/ws`) for remote TUI clients; do not serve a browser Web UI page.
- Remote TUI client: implemented WebSocket transport, CLI/env/`tui.json`/`@path`
  token resolution, persistent connection-loss notice, `/reconnect` (reattach +
  full snapshot reload), and session-scoped event dedupe. Incremental event replay
  buffers beyond the full-snapshot fallback remain future work.
- Built-in TLS termination for `dipi serve --http` (currently reverse proxy/SSH tunnel),
  multi-token/per-client permissions or read-only tokens, browser Origin allowlist and
  CSRF hardening for future remote clients.
- Full attach snapshots (messages + live state with partial assistant/active tools/
  question/compaction/pending queues) and full-snapshot reconnect fallback are
  implemented; optional per-client incremental replay cursor/resume buffers beyond
  the snapshot+live broadcast remain future work.
- `dipi serve status` / `dipi serve stop`, `dipi doctor`, and opt-in redacted JSONL
  debug logging (`DIPI_DEBUG_LOG`/`--verbose`) are implemented; richer serve
  lifecycle metrics remain future work.

## Compaction quality

- Implement the structured compaction summary v2 (9-section prompt, `<analysis>` /
  `<summary>` extraction, previous-checkpoint merge rules, trusted tool-result
  handling) with legacy `compaction.summaryFormat: "dipi"` rollback per
  [`docs/design_compaction_prompt_improvements.md`](docs/design_compaction_prompt_improvements.md).

## Parity improvements

- Implement dipi's `codemode` (QuickJS sandbox) and `tool_search` deferred tool
  loading; expose MCP `codemode`/`deferred` exposure natively.
- Full provider parity: OAuth login flows (`/login`, `dipi auth login`), model
  catalog refresh, OpenRouter `/models/user`, Bedrock/Vertex ambient credentials,
  image resizing via model `inputLimits.images.resize`, more OpenAI-compat
  thinking formats.
- Tool parity: use real `rg`/`fd` when present or improve gitignore/glob
  matching; exact fuzzy matching/line-overlay behavior in `edit`; image content in
  tool results across all providers.
- Session parity: branch summarization (`/tree` navigation with LLM summary),
  full `/export` themes, `context_edit` recovery edge cases, labels/usage in
  HTML export.
- RPC/TUI: extension UI subprotocol and richer markdown rendering in TUI (images,
  LaTeX, syntax highlighting in code blocks) remain future work. Command/file
  autocomplete, keyboard sidebar navigation/filtering/ops, transcript search,
  `/copy` targets, editor undo/redo/word/selection, terminal capability adaptation,
  PTY/golden/perf tests, and OSC 8/attachment UX are implemented (see README).
- Attachments follow-ups: image resizing/compression for large screenshots and TUI
  clipboard image capture/drag-in remain future work (currently `/attach <path>` with
  preview strip, replace/detach status, size/base64-frame validation, and external
  clipboard command fallback); thumbnails/previews and text truncation are implemented.
- Provider request timeout configuration (`retry.provider.timeoutMs`/
  `httpIdleTimeoutMs`) and abort continuation of queued steering/follow-up prompts are
  implemented; provider-specific streaming quirks remain in provider parity work.
- Add `dipi mcp add/remove/list/login/logout` and `dipi auth` CLI subcommands.

- 2027-01-01 whole-repository audit remediation completed (20 findings fixed with unit
  tests): SSE error handling, post-compaction system prompt, frontmatter panic,
  persistence failure propagation, fuzzy edit span mapping, private file perms, MCP tool
  selection, HTTP limits, body read timeouts/cancel, bounded file reads, streaming
  session metadata, graceful shutdown, stale TUI response filtering, embedded
  switch_session cwd/resources, concurrent bash abort tokens, Google incremental SSE,
  symlink-safe workspace tree, CLI `--models`/unknown flags, MCP override validation,
  shared provider HTTP client + anyhow removal.

- 2027-01-01 second whole-repository audit remediation completed (20 findings): compaction deadlock, session delete/read_attachment path safety, queue clearing on session replacement, non-UTF-8 edit, read trailing-newline accounting, bash >16 MiB full output, session_ask limits, OpenAI cached cost, Google thinking budgets, atomic control quotas/idempotency, stale TUI session responses, MCP cancellation/close, atomic session writes, token permissions, closed RemoteSession, WebSocket timeout, JSON-mode exit status, dead code/unused dependencies, with unit + serve e2e coverage.

- 2027-01-01 third whole-repository audit remediation completed (20 findings + lean dependency cleanup): wakeup races, destructive session guards/root validation, sequential mutating tools, model/thinking/compaction persistence errors, ControlStore lock guard/quarantine, atomic file writes, TUI multi-prompt queue, session rollback, HTTP token failure handling, SSE/MCP caps, per-connection bash cancellation, view callback ordering, bash temp prune/live cap, bounded workspace/find/ls/session catalog traversal, remote request timeout, WebSocket handshake/masking validation, and local IPC connection cap; covered by focused unit tests.

- 2027-01-02 fifth whole-repository audit planned: 20 findings documented in PROGRESS.md/SUMMARY.md/DECISIONS.md covering provider retry/stop/budget/headers, HTTP abort, edit/grep/tool limits, path/session loading, session replacement state, queue limit, watch inbox durability, request cancellation/slots, reply policy, and MCP stdio close; to be fixed one per commit with regression tests, docs sync, full verification, deployment, and push.


- 2027-01-02 fifth whole-repository audit remediation completed (20 findings): structured provider retry/compaction retry metadata, Responses stop mapping, Anthropic non-streaming thinking, thinking budgets, Responses session-affinity compat, HTTP error-body abort propagation, overlapping fuzzy edit rejection, grep EOF line accounting, find/ls limit clamps, root-safe path normalization, session JSONL line caps, symlink-safe session lookup, session replacement state isolation, pending queue limit enforcement, notify:none watch inbox durability, all-cancelled request group aggregation, session_reply policy, active request slot retention, and MCP stdio close pending failure; verified with full workspace tests/clippy/brand/Windows GNU/musl release/deploy and pushed.

- 2027-01-02 sixth whole-repository audit planned: 17 findings documented in PROGRESS.md/SUMMARY.md/DECISIONS.md covering remote TUI attached startup selection, live delete queue ordering, provider header-only auth, auth.json/models.json reference resolution, provider sampling params, TUI async session scoping and optimistic reconciliation, `/compact` error feedback, inbox wakeOnResume/busy/truncation policy, workspace-name validation, model-change system/view updates, remote token resolution, and oversized client frames; to be fixed one per commit with regression tests, docs sync, full verification, deployment, and push.


- 2027-01-02 sixth whole-repository audit remediation completed (17 findings): remote TUI startup selection options, live delete queue-before-abort ordering, provider header-only auth, auth.json access-token resolution, models.json model/override reference resolution and diagnostics, provider sampling parameter safety/precedence, TUI async attachment/prompt session scoping, TUI optimistic prompt identity reconciliation, TUI `/compact` error feedback, wakeOnResume policy, retryable inbox busy errors, bounded inbox injection previews, workspace-name RPC validation, model-change system prompt/view-meta refresh, unified remote token resolution, local oversized client frame rejection, and MCP cwd/timeout validation; verified with full workspace tests/clippy/brand/Windows GNU/musl release/deploy and pushed.

- 2027-01-02 seventh whole-repository audit planned: 20 findings documented in PROGRESS.md/SUMMARY.md/DECISIONS.md covering redaction, provider HTTP/SSE safety, Anthropic header auth, error redaction, bash non-UTF-8 env, symlink-safe writes, session header ID validation, pruned-session rewrite safety, session ID resolution, duplicate live-session open safety, server-owned config roots, live metadata validation, compaction start races, stranded pending prompts, `--no-mcp` propagation, empty compaction summaries, TUI footer terminal safety, and MCP stdio write cancellation; to be fixed one per commit with regression tests, docs sync, full verification, deployment, and push.


- 2027-01-02 seventh whole-repository audit remediation completed (20 findings): redaction JSON escape/coverage fidelity, provider redirect refusal, bounded non-SSE/error bodies, SSE error classification/termination, Anthropic header-only bearer auth, provider/compaction error redaction, bash OS-string environment, symlink-preserving writes/edits, session header ID validation/export confinement, pruned rewrite fail-closed/migration retry, exact-first session resolution, duplicate live-session reuse/no-op system refresh, server-owned hub config/session roots, live metadata canonical validation, compaction start coordination/abort token, run settlement queue draining, `--no-mcp` persistence, empty compaction summary rejection, TUI footer sanitization, and MCP stdio write/close bounds; verified with full workspace tests/clippy/brand/Windows GNU/musl release/deploy and pushed.

- 2027-01-02 eighth whole-repository audit planned: 19 findings documented in PROGRESS.md/SUMMARY.md/DECISIONS.md covering system-prompt timestamp no-op comparison, startup-failure queue draining, overflow/retry duplicate events, session-switch model reset, exact/unique live session lookup, skipped failed provider baseUrl, MCP SSE timeout/redirect safety, JSON-safe secret redaction, skill XML escaping, `$0` template args, YAML escape decoding, nested gitignore matching/pruning, empty/oversized paste handling, ControlStore group retention, TUI stale meta/optimistic clearing, and provider error precedence; to be fixed one per commit with regression tests, docs sync, full verification, deployment, and push.

- 2027-01-02 eighth audit addendum: 19 additional findings (prune/lock/socket/view races, constant-time length truncation, frame limit delimiter, embedded RPC abort/bounds, MCP redaction/stdio/protocol version, workspace FIFO, print/JSON output failures, Windows path normalization) planned for focused commits with regressions and docs sync.

- 2027-01-02 eighth audit addendum 2: 18 additional findings (read/edit/grep/template/context/token/SSE/abort/header/model-thinking/compaction/sampling/TUI copy/overlay/unread/session-loader/session-message/bash-length) planned for focused commits with regressions and docs sync.


- 2027-01-02 eighth whole-repository audit remediation completed (56 findings across plan + two addenda plus orphaned test cleanup): timestamp-insensitive system-prompt comparison, startup-failure queue drainage, single failed-attempt events, session-switch model/thinking reset, exact/unique live session lookup, provider URL fallback, MCP SSE timeout/redirect/protocol negotiation/error redaction/stdio poisoning/response discrimination, JSON-safe secret redaction, skill XML escaping, template/YAML/arg parsing, nested gitignore pruning, empty/overflow paste handling, ControlStore GC/lock/group retention, TUI view-meta/optimistic/overlay/width/copy/unread fixes, provider error precedence and header merging, read/grep/edit/write/path/session-loader/bash fixes, embedded RPC bounds/async calls, print/JSON stdout propagation, SSE terminal marker enforcement, post-loop cancel token reset, compaction cancellation structure, sampling reasoning-key protection, and relative cwd normalization; verified with fmt/clippy/full tests/brand/Windows GNU/musl release/deploy.

- 2027-01-02 ninth whole-repository audit planned: 20 findings documented in PROGRESS.md/SUMMARY.md/DECISIONS.md covering retry abort race/duplicate end, startup name persistence, empty env dirs, UNC normalization, XML prompt escaping, file tool non-regular/cancellation safety, session target trimming, YAML comments, MCP prompt metadata/HTTP id/reinit/resource_link/config-env, secret redaction JSON objects, debug log privacy/home, TUI attachment restore/state atomic saves/markdown fences; to be fixed one per commit with regression tests, docs sync, full verification, deployment, and push.

- 2027-01-02 ninth audit addendum: 22 additional findings (retry abort/end edge cases, immediate abort token, standalone bash session identity, compaction error_seq, provider non-streaming order/null error/Retry-After, TUI optimistic/modal/zero-index/autocomplete/undo/hit-pane, control policy/watch owner, catalog pre-header, live delete path/canonical, idempotent replay, non-persisted branch, remote init_client) planned for focused commits with regressions and docs sync.

- 2027-01-02 ninth whole-repository audit remediation completed (42 distinct findings across planned + addendum): retry abort/event correctness, early abort token installation, standalone bash session identity, compaction error sequence, provider non-streaming order/null-error/Retry-After safety, nested JSON redaction, empty env dir handling, startup name persistence errors, UNC normalization, prompt XML escaping, file tool non-regular/cancellation safety, session target trimming, YAML inline comments, MCP prompt metadata/HTTP id/reinit/resource_link/config-env, debug log privacy/home, TUI attachment reconciliation/restore, atomic state saves, markdown fences, delete modal/zero-index/autocomplete/undo/pane-safe hit testing, control request policy/watch owner, catalog pre-header validation, relative live delete and canonical matching, idempotent request replay, non-persisted branch rejection, and attached remote `init_client`; verified with fmt/clippy/full tests/brand/Windows GNU/musl release/deploy.

- 2027-01-02 tenth whole-repository audit remediation (20 planned + 4 addendum findings) planned for focused commits with regression tests, docs sync, full verification, deployment, and push.
- 2027-01-02 tenth audit fix completed: user send prompts stay verbatim (source header only for Agent sends).
- 2027-01-02 tenth audit fix completed: clientOpId optimistic prompt reconciliation.
- 2027-01-02 tenth audit fix completed: `/clear` hides old view items until snapshot.
- 2027-01-02 tenth audit fix completed: serve leaves existing parent directory permissions untouched.
- 2027-01-02 tenth audit fix completed: `/model` exact identifier priority.
- 2027-01-02 tenth audit fix completed: delete-current fallback inherits model/thinking/cwd.
- 2027-01-02 tenth audit fix completed: sync_leases replaces stale entry lease guards.
- 2027-01-02 tenth audit fix completed: ensure_live_target verifies opened session id.
- 2027-01-02 tenth audit fix completed: idempotent request replay preserves recorded group mode.
- 2027-01-02 tenth audit fix completed: relative sessionPath rename targets live session.
- 2027-01-02 tenth audit fix completed: redaction keeps JSON valid for secrets inside string values.
- 2027-01-02 tenth audit fix completed: per-model thinking levels are clamped.
- 2027-01-02 tenth audit fix completed: retry-loop early cancel marks run aborted.
- 2027-01-02 tenth audit fix completed: MCP command metadata uses sanitized prompt catalog.
- 2027-01-02 tenth audit fix completed: reject conflicting MCP command+url transports.
- 2027-01-02 tenth audit fix completed: embedded RPC steer/follow_up reject idle targets.
- 2027-01-02 tenth audit fix completed: print/JSON multi-message exit status reflects any failed prompt.
- 2027-01-02 tenth audit fix completed: grep reports omission at exact byte boundary.
- 2027-01-02 tenth audit fix completed: `/ws` bearer scheme parsing case-insensitive.
- 2027-01-02 tenth audit fix completed: iterative session tree building.
- 2027-01-02 tenth audit fix completed: WsStream drop cancels bridge tasks.
- 2027-01-02 tenth audit fix completed: workspace-name persistence failure rolls back header.
- 2027-01-02 tenth audit fix completed: failed HTTP startup cleans bound local socket and store lock.
- 2027-01-02 tenth audit fix completed: MCP stdio EOF marks closed before draining pending.
- 2027-01-02 tenth audit fix completed: session_ask enforces pending request quota.
- 2027-01-02 tenth audit cleanup: clippy warnings resolved for audit edits.
- 2027-01-02 tenth audit fix completed: deterministic question-option hit test.
- 2027-01-02 tenth audit cleanup: serve startup cleanup non-Unix warning.

- 2027-01-02 tenth whole-repository audit remediation completed (20 planned + 4 addendum + ask quota + deterministic hit test): focused commits with regressions, docs sync, full verification, static-musl deployment, and push.

- 2027-01-02 eleventh whole-repository audit planned (20 planned + 9 addendum findings): non-streaming provider errors/refusal/safety/redaction/auth/URL/path helpers; edit line endings/bounds/cancel; gitignore boundary; grep context memory; session projection/export/branch integrity; hub watch cleanup/idempotency/broadcaster/inbox races; serve shutdown/WebSocket leftovers/HTTP request validation/directory resolution; core persistence/live-state/cwd/queue races; client request timeout/view-model bounds/attachments; TUI session targeting/render metadata/input Enter parsing; to be fixed one per commit with regression tests, docs sync, full verification, deployment, and push.
- 2027-01-02 eleventh audit fix completed: non-streaming JSON error payloads rejected across providers.
- 2027-01-02 eleventh audit fix completed: refusal/safety/reasoning/redacted-thinking preservation.
- 2027-01-02 eleventh audit fix completed: secret redaction field/line-scan gaps.
- 2027-01-02 eleventh audit fix completed: provider auth/Azure route/Anthropic affinity construction.
- 2027-01-02 eleventh audit fix completed: path helper existing-dir permissions and tilde double separators.
- 2027-01-02 eleventh audit fix completed: edit mixed line-ending preservation.
- 2027-01-02 eleventh audit fix completed: edit size/diff bounds and cancellation.
- 2027-01-02 eleventh audit fix completed: gitignore ancestor boundary.
- 2027-01-02 eleventh audit fix completed: grep context memory bound.
- 2027-01-02 eleventh audit fix completed: session projection model/timestamp fidelity.
- 2027-01-02 eleventh audit fix completed: session HTML export overwrite guard and full history.
- 2027-01-02 eleventh audit fix completed: session branch/persistence integrity.
- 2027-01-02 eleventh audit fix completed: watch cleanup semantics.
- 2027-01-02 eleventh audit fix completed: blank idempotency keys ignored.
- 2027-01-02 eleventh audit fix completed: degraded subscriber resync under traffic.
- 2027-01-02 eleventh audit fix completed: inbox ack vs delivery race.
- 2027-01-02 eleventh audit fix completed: serve graceful shutdown HTTP/SIGINT/connections.
- 2027-01-02 eleventh audit fix completed: WebSocket handshake leftover bytes.
- 2027-01-02 eleventh audit fix completed: HTTP/WS/local incoming request validation.
- 2027-01-02 eleventh audit fix completed: serve agent dir/init cwd resolution.
- 2027-01-02 eleventh audit fix completed: persistence failure/LiveState consistency.
- 2027-01-02 eleventh audit fix completed: cwd rollback on persist failure.
- 2027-01-02 eleventh audit fix completed: queue push/settlement race.
- 2027-01-02 eleventh audit fix completed: suppress timed-out queued remote requests.
- 2027-01-02 eleventh audit fix completed: view-model patch bounds/saturation.
- 2027-01-02 eleventh audit fix completed: attachment empty image and NUL validation.
- 2027-01-02 eleventh audit fix completed: TUI delete ambiguity/stale rename target.
- 2027-01-02 eleventh audit fix completed: TUI rendered metadata/style preservation.
- 2027-01-02 eleventh audit fix completed: plain CSI-u Enter parsing.
- 2027-01-02 eleventh audit follow-up fix completed: shutdown response drained before cancellation.
- 2027-01-02 eleventh audit correction completed: CSI-u plain Enter no-modifier condition.
- 2027-01-02 eleventh audit cleanup: Windows unused-variable warning in ensure_private_dir.
- 2027-01-02 eleventh whole-repository audit remediation completed (20 planned + 9 addendum + follow-ups): focused commits with regressions, docs sync, full verification, static-musl deployment, and push.

- 2027-01-02 twelfth whole-repository audit planned (16 findings): Anthropic non-streaming redacted-thinking duplication; Responses streaming refusal block splitting; skills `~//` home escape; MCP null-error handling, notification retry, and temp prune ordering; hub wait/ask cancellation propagation; serve HTTP Content-Length/header-cap edge checks; doctor MCP resolve diagnostics; empty runtime API key auth; TUI modal mouse isolation; client WS handshake cap and fragmentation state; serve WS frame validation; live delete failure atomicity; to be fixed one per commit with regressions and docs sync.
- 2027-01-02 twelfth audit fix completed: Anthropic non-streaming redacted-thinking duplicate block.
- 2027-01-02 twelfth audit fix completed: Responses streaming refusal block splitting.
- 2027-01-02 twelfth audit fix completed: skill resolve_path `~//` home escape.
- 2027-01-02 twelfth audit fix completed: MCP null error fields.
- 2027-01-02 twelfth audit fix completed: MCP HTTP notification retries.
- 2027-01-02 twelfth audit fix completed: MCP temp prune order.
- 2027-01-02 twelfth audit fix completed: wait/ask RPC cancellation propagation.
- 2027-01-02 twelfth audit fix completed: malformed Content-Length rejection.
- 2027-01-02 twelfth audit fix completed: HTTP header cap terminator accounting.
- 2027-01-02 twelfth audit fix completed: doctor MCP resolve diagnostics.
- 2027-01-02 twelfth audit fix completed: blank runtime API key handling.
- 2027-01-02 twelfth audit fix completed: TUI modal mouse isolation.
- 2027-01-02 twelfth audit fix completed: client WS handshake header cap.
- 2027-01-02 twelfth audit fix completed: client WsStream fragmentation validation.
- 2027-01-02 twelfth audit fix completed: serve WS frame validation.
- 2027-01-02 twelfth audit fix completed: live delete failure atomicity.
- 2027-01-02 twelfth whole-repository audit remediation completed (16 findings + test-data legacy-brand cleanup): focused commits with regressions, docs sync, full verification, static-musl deployment, and push.
