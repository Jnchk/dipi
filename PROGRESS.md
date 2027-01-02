# Progress

## 2026-12-31 — cross-session control, durable store, serve v2

- Added `dipi-session-api` (DTO/policy/trait/error crate) and `dipi-hub` (reusable hub
  engine: SessionHub/leases, ControlStore, RequestManager/WatchManager/InboxDelivery
  behavior, recovery, event broadcaster, transport-neutral v2 RPC dispatch, default
  AgentSession runtime adapter); `dipi-cli/src/runtime.rs` now delegates setup to the
  hub and `dipi-cli/src/server.rs` is a thin transport/auth/connection adapter.
- Server switched to pure explicit-target v2 `session_*` protocol (legacy attach routes
  removed); TUI/remote reconnect/new/switch/view/state/control/file/attachment/MCP
  commands migrated to targeted commands + `session_view_subscribe`; embedded local RPC
  mode retained separately. Queue items carry stable UUID ids/origin metadata and
  structured `steeringItems`/`followUpItems`; source headers/optional persisted source
  metadata and chain/depth/callback_hops loop guards added.
- Implemented durable async request/reply (single/multi-target, per-target FIFO/single
  active, automatic final-assistant capture, explicit structured reply, timeout/cancel/
  abort/error/closed failure replies, group aggregation), async watch (conditions,
  baselines, health polling, continue/fail_fast, abort classification, notify modes,
  leases), synchronous `session_wait` (enabled) and `session_ask`, durable inbox/outbox
  with delivery retry/dedup/offline retention, ControlStore lock/atomic persistence/
  corruption quarantine/restart recovery (including `server_restarted` replies and
  watch/inbox replay), and all `session_*` tools default-off with `sessionControl`
  allowlist/limits policy and embedded unavailable error.
- Tests added/updated: session-api policy/parser/DTO unit tests; hub ControlStore
  atomicity/corruption/lock/rollback + group aggregation unit tests; core default tools
  registry test; tools unavailable test; integration tests for v2 targeted protocol and
  legacy-route rejection, request auto/explicit reply + group any + FIFO, watch/wait/
  ask/inbox lifecycle (including timeout/abort/notify:none), tool policy allow/deny,
  crash recovery + `server_restarted` + dedup, watch recovery, existing TUI/remote/PTY
  smoke regressions. Verified `cargo fmt --check`, clippy zero warnings, full workspace
  tests, legacy-brand check, and Windows GNU all-targets check; release musl deploy and
  service restart recorded in completion report.

## 2026-12-31 — per-session compaction isolation in TUI

- Fixed cross-session compaction status leakage: the TUI `compaction` RPC result
  handler now ignores responses whose `sessionId` does not match the active session
  (previously a delayed `get_state` from a compacted session could overwrite the
  running status of another session, stop its `Compacting ...` line, or append a
  stale `Compaction failed` entry). Starting compaction in a new session no longer
  appears to stop an earlier session's running compaction.
- Added integration test verifying `dipi serve` runs compaction concurrently in two
  sessions started sequentially on one connection (switch/new session) and both
  complete with their own summaries, plus TUI unit test for ignoring stale other-
  session compaction responses.

## 2026-12-31 — centrally symmetric pd icon

- Reworked the self-drawn pixel-art `pd` icon in `assets/generate_icon.py`: the
  yellow `p` stays upper-left, the cyan `d` is now the exact 180-degree rotation of
  `p` and moved down to the lower-right, the green dot sits below `p`'s vertical
  stroke, and the orange dot sits above `d`'s vertical stroke. The full 16x16 tile
  (including border and dots) is point-symmetric around the center (colors unchanged;
  generator asserts the symmetry) and all PNG/ICO/SVG assets were regenerated.

## 2026-12-30 — skill/template collision precedence

- Skill commands now take precedence over prompt templates with the same name
  (`commands_json` emits skills before templates and `ResourceLoader::expand_input`
  expands skills first), while built-in commands still win. This makes dual-installed
  skills (e.g. `ponytail*` shipping both `skills/` and `prompts/`) show the
  `name [skill]` completion label and invoke the SKILL.md content. Tests added for
  collision expansion and TUI command labeling.

## 2026-12-30 — complete 06a serve concurrency/framing plan

- Added prioritized byte-budgeted outbound queues (`OutQueue`): separate high
  (RPC/control, 32 MiB + 4 MiB) and bulk (snapshot/patch, 32 MiB + 4 MiB) semaphore
  byte budgets, frame count caps, explicit cancel token, pending/drain tracking, and
  5s timeout + `slow_client_disconnect` close instead of silent response drops.
- Rewrote per-connection dispatch: immediate control lane (`ping`, `abort`,
  `abort_bash`, `abort_retry`, `answer_question`, queue cancel, `request_snapshot`,
  `shutdown`) handled in the reader; ordered normal dispatcher for attachment and
  mutation commands (`init_client`/create/attach/new/switch, prompt, set_*, compact,
  rename/delete) preserving `new_session`→`prompt` order; bounded normal request
  queue (64) with busy errors; long/read-only RPCs spawned on bounded per-connection
  (16) and global (64) worker pools with busy errors; connection-scoped workers
  cancel on disconnect (bash aborts/kills process group, other futures dropped);
  accepted session runs/compaction continue; subscriptions detach and dispatcher
  aborts on close.
- `AgentSession::start_compaction` + split compaction impl; both serve and
  `modes::dispatch_command` compact return `{"started":true}` immediately with
  completion via events/liveState; `modes` abort now calls `signal_abort` and returns
  `{"accepted":true}`.
- Session create/attach/new/switch responses now return state/diagnostics only (no
  duplicated full `messages`; removed eager `get_messages` work); clients use
  snapshot/paged `get_messages`. (`export_html` was already file-path based.)
- Observability: `serve` debug-log events for slow/errored RPCs (duration/bytes),
  frame too large, worker/queue rejection, slow-client disconnect, subscriber
  degraded/resync with snapshot frame counts, subscription snapshot batch counts.
- Tests added: `OutQueue` byte budget/drain/close unit test, bounded-line reader
  test, serve integration test for concurrent bash + immediate ping/get_state +
  disconnect cancellation (marker file), and serve integration test for ordered
  `new_session`→`prompt`, immediate abort, and immediate compact start/finish via
  polling; updated existing RPC/serve tests for started compact, accepted abort, and
  client-request style responses without duplicated messages. Full validation:
  fmt/clippy/workspace tests/legacy brand/Windows cross-check/musl deploy.

## 2026-12-30 — TUI/transport follow-up round

- Integrated the four `dipi-for-web` patches (command catalog/`get_commands.helpText`,
  server prompt payload validation, browser cookie auth `/auth/*`, `read_attachment`
  RPC) after verifying clean ordered application onto `c696052`.
- Windows color detection: `TerminalCapabilities::detect_with_platform` now defaults
  Windows Terminal (`WT_SESSION`/`WT_PROFILE_ID`) to `TrueColor` and other Windows
  consoles to `Ansi256` after `NO_COLOR`/`TERM=dumb`/`DIPI_COLOR_DEPTH`, so model/
  thinking/footer colors work without setting `TERM`/`COLORTERM`.
- Jump-to-bottom control: replaced the right-border `↓` cell with a standalone 3-column
  `[↓]` floating button inside the chat area's bottom-right corner (bottom/right
  padding, rectangular hit area, excluded from copy/selection and scrollbar/border
  hit paths).
- Skills: `commands_json`/completion now use the bare skill name with label
  `name [skill]`; `/name [args]` loads the skill; `/skill:<name>` removed; prompt
  templates/built-ins keep precedence on collisions.
- Delete confirmation: side-by-side `[ Cancel ]` (default) and red
  `[ Delete session ]` buttons with arrows/Up/Down/Tab, Enter, `y`/`n`/Esc, column
  hit-testing for mouse activation, styled border/footer hint.
- TUI auto reconnect: connection loss triggers capped exponential backoff auto-retry
  (1s/2s/4s/8s/10s cap until success/exit), local `autoStartServe` daemon start when
  needed, persistent Connection notification with attempt text, draft/attachment
  preservation, manual `/reconnect` immediate retry, and `Reconnected` reload;
  PTY smoke updated to verify automatic reconnect after serve restart.
- Bash tool: capture moved from inherited stdout/stderr pipes to a private temp file
  polled incrementally into the bounded 16 MiB buffer/preview. Top-level shell exit is
  detected via `child.wait()` only, so background children holding output handles
  cannot hang the tool; timeout/abort still kill the process group, and the temp file
  is cleaned up (best-effort on Windows).
- Copy behavior: added `RenderedLine.copy_skip`/`copy_prefix_width` handling for code
  blocks (decor lines skipped, `│ ` prefix stripped including outer transcript indent,
  wrapped code lines joined), `/copy selection raw` using rendered-line source mapping
  (assistant Markdown source lines and user prompt text, mixed fallback to screen
  text), plus a `line source` map populated during transcript rendering.
- Server 06a: added shared `dipi_client::framing` (`MAX_WIRE_FRAME_BYTES = 32 MiB`,
  bounded line reader); UDS/WS/named-pipe readers enforce caps while reading and
  report oversize errors; writers replace oversized frames with structured errors;
  snapshot frames stream as `snapshot_begin`/`snapshot_items`/`snapshot_end` batches
  with client atomic reassembly; `get_messages` supports `limit`/`offset` with
  `total`/`offset`/`hasMore`; long/read-only RPCs run on bounded per-connection tasks
  while control commands stay immediate; server `abort` calls `signal_abort` and
  returns `{"accepted":true}` immediately; async bounded sends replace silent
  `try_send` response drops.
- TUI meta-only patches avoid full transcript rebuilds unless visible items or
  streaming phase changed, reducing waiting-for-model input stalls on large histories.
- Tests added for Windows color detection, skill syntax, code copy decoration/raw
  selection, bash background child non-hang, bounded line reader, delete modal layout,
  snapshot chunking; docs synced (`README`, `AGENTS`, `DECISIONS`, `PROGRESS`,
  `SUMMARY`, `docs/TODO_20261230/`).

## 2026-12-30 — read_attachment RPC for Web `/attach`

- Added `read_attachment_payload` + `read_attachment` command in
  `crates/dipi-client/src/modes.rs` (reuses `load_attachment` limits/errors;
  supports relative/tilde/absolute server paths resolved against the session
  cwd). Unit test covers text/image/truncation-free small files/missing/dir/
  binary/blank path. Validation: fmt/clippy/test/build as usual.

## 2026-12-30 — browser session auth (2A)

- Added `crates/dipi-cli/src/web_auth.rs` (`AuthState` memory ticket table capped at
  1024, 12h sliding TTL, constant-time token compare, cookie parse/build, login body
  parser for JSON and form encodings) and registered `pub mod web_auth` in `lib.rs`.
- Extended `crates/dipi-cli/src/server.rs` HTTP handling: `read_http_request` now
  returns a struct with leftover body bytes; added `read_http_body` (limit 8 KiB) and
  response writer with extra headers; routes `POST /auth/login`, `GET /auth/session`,
  `POST /auth/logout`; `/ws` accepts cookie in addition to Bearer/`?token=`; method
  enforcement now returns 405 per known route, others 404. Updated `serve --help`.
- Tests: `web_auth` unit tests (7) and `server::tests` integration tests for
  login/session/logout/cookie behaviour and `/ws` cookie/Bearer/query acceptance plus
  revoked-ticket rejection. Full validation: `cargo fmt --all -- --check`,
  `cargo clippy --workspace --all-targets --offline`, `cargo test --workspace
  --offline`, `cargo build --release --offline`.

## 2026-12-30 — server-side prompt payload validation

- Shared validation helpers in `dipi-client::presentation::attachments`:
  `max_image_base64_len`, `base64_decoded_len`, `validate_prompt_images`,
  `estimate_prompt_frame_bytes`, `validate_prompt_payload` (image base64 > 10 MiB raw
  limit, estimated prompt frame > `32 MiB - 64 KiB`).
- `modes::dispatch_command` validates `prompt`, `steer`, and `follow_up` requests before
  `parse_images`/submit (via `validate_prompt_request`), covering WS/UDS serve, embedded
  backend, and RPC mode; errors keep the existing `response` error shape and the
  session is not modified.
- Tests: attachment unit tests for exact-boundary image, named/unnamed image error
  text, base64 decoded-length math, missing/non-array images, oversized message; modes
  unit test for `validate_prompt_request` and error response shape.
- Verification: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets
  --offline`, `cargo test --workspace --offline` (all pass).

## 2026-12-30 — builtin command catalog single source

- Added `dipi-core/src/commands.rs`: single source for built-in slash command
  metadata (`name`/`description`/`usage`/`aliases`/`completable`/`help_visible`) and
  the `/help` text (`help_text()`), covering the 23 completable commands, `/copy`,
  `/find`, `/find-next`, `/find-prev`, and the `/rename`, `/file`, `/exit` aliases.
- `dipi-client::presentation::command_list` now maps the shared catalog (plus
  `help_text()`); `tui.rs` `/help` prints the shared text (byte-identical, locked by a
  unit test).
- `dipi-core::agent::get_commands` prepends builtin entries (`source: "builtin"`,
  `aliases`, `completable`) and `modes.rs` adds `helpText` to the `get_commands`
  response; TUI dedupe/fallback keeps old/new serve combinations working.
- Verification: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets
  --offline`, `cargo test --workspace --offline` (all pass).

## 2026-12-30 — bounded transport, temp cleanup, compaction memory retention

- WebSocket/remote backpressure: `WsStream` replaced unbounded mpsc channels with
  bounded 256 KiB duplex pipes in both directions (reader task awaits bounded pipe
  writes; writer task reads newline-delimited requests from a bounded pipe and
  frames them), and `RemoteSession` uses a bounded 256-entry outgoing request queue.
- Bash/MCP memory and disk cleanup: streaming capture caps at exactly 16 MiB and
  builds each preview from only the bounded tail slice; dead `latest_result`
  clones removed; truncated full-output temp files (`dipi-bash-*`, `dipi-mcp-*`)
  prune to the newest 64 via `dipi_ai::util::prune_temp_outputs` (unit tested).
- Compaction memory retention: `SessionManager` prunes pre-retention entries from
  memory after compaction while preserving full JSONL on disk and lazily loading
  full history for tree/fork/get_entries/fork-message queries; stats/message
  counts/model/thinking/session name keep pruned aggregates. `CompactionResult`
  carries projected `context_messages` in-process (serde-skipped), and the view
  model/TUI replace old transcript items with the compacted context (summary +
  retained messages), bounding live memory to the working set; tests cover pruned
  memory, full-history reload on demand, view-model replacement patch sync, and
  TUI completion through real context messages.
- Verification: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets`
  (zero warnings), `cargo test --workspace`, `scripts/check_legacy_brand.sh`, Linux
  musl release build/deploy and service restart.

## 2026-12-30 — memory/leak audit fixes

- Removed a real memory leak in `truncate_tail`: partial final lines were
  `Box::leak`-allocated on every truncated tool output; replaced with an owned
  `Vec<String>` join (regression assertion added for partial-line tail truncation).
- Bounded per-model tool preview cache: `SessionViewModel::last_tool_preview` now
  removes a tool's preview on `ToolExecutionEnd` and clears on `AgentSettled`, so
  long sessions no longer retain one preview string per historical tool call.
- Fixed `RemoteSession::request` pending map cleanup on send failure/cancellation
  with a drop guard and response cleanup, preventing stale oneshot senders after
  closed or cancelled requests.
- Hardened memory caps: MCP stdio line reader now enforces the 16 MiB line limit
  while reading (instead of allocating unbounded before checking), and serve WS
  fragmented messages enforce the 32 MiB total cap and release fragmented buffers
  after processing.
- Removed residual 旧环境变量通配前缀 string from bash tool guidelines (now `DI旧环境变量通配前缀`) and
  strengthened `scripts/check_legacy_brand.sh` / `legacy_brand.rs` to catch legacy
  env prefixes including wildcard forms.
- Verification: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets`
  (zero warnings), `cargo test --workspace`, `scripts/check_legacy_brand.sh`, Linux
  musl release build and deployment to `~/.me/bin/dipi` with service restart.

## 2026-12-30 — TUI snapshot/meta state sync fixes

- Fixed blank model footer (`-`) after snapshot-based attach/session switch:
  `ViewMeta.model` and `thinking_level` now update the TUI footer on every snapshot
  and patch; `/model`, `/model <pattern>`, and `/thinking` RPC results update
  `current_model_label`/`current_thinking` directly from their replies.
- Similar state-freshness fixes: snapshot identity changes clear stale context
  usage, right-panel active skills/MCP, and session label; every snapshot schedules a
  nonblocking `get_state` refresh for session-scoped aggregates; `/cd`, `/reload`,
  `/name`/`/rename`, and `/workspace-name` refresh state after completion. Explicit
  `state` RPC responses for a different `sessionId` are ignored so stale background
  responses cannot overwrite the newly attached session.
- Tests: extended snapshot/patch meta test covering model name vs `provider/id`,
  thinking level, snapshot label and stale panel clearing, stale-state response
  rejection, and matching state active-skills/MCP refresh. Verified `cargo fmt`,
  `clippy` (zero warnings), full workspace tests, musl release deploy and service
  restart.

## 2026-12-30 — compaction transcript status (no Notification Center)

- `/compact` / auto-compaction status moved from Notification Center to the chat
  transcript: removed `NotificationKey::Compaction` and the `/compact` status
  notification. While compaction runs, the transcript bottom renders a leading
  animated Braille spinner plus `Compacting ...` (`⠋   Compacting ...`, aligned with
  the completion icon column); animation reuses the cached `RenderedLine` dynamic
  spinner hook and does not rebuild transcript layout. The editor remains editable
  during compaction, but `Enter`/`Ctrl+E` prompt submission is blocked and preserves
  the draft (slash commands still work).
- View model/sync updates: `ViewMeta.compaction` and `is_compacting` now update
  directly on `CompactionStart`/`CompactionEnd` patches; `ViewItemKind::CompactionSummary`
  carries the full summary and token counts instead of a one-line Info preview.
  On completion, TUI shows `✓   Compaction complete: <before> → ~<after> tokens`
  (or `<before> tokens before` when loaded from history) immediately followed by
  the full Markdown summary.
- Failure/cancel handling: live `running -> error`/`cancelled` transitions append one
  chronological `Entry::CompactionFailure` transcript row (`✗   Compaction failed: ...`
  / `⊘   Compaction cancelled`, continuation lines aligned without repeated icons), so
  later output appears below it instead of the failure staying pinned at the bottom.
  Session snapshot reloads with a persisted error status do not re-show/re-pin the
  failure; success summaries continue to be restored from `CompactionSummary`
  context messages and the persisted `compaction` entry keeps feeding model context
  automatically (no manual re-injection).
- Tests: view-model compaction event/meta/full-summary item test; TUI snapshot/patch
  compaction test covering leading spinner animation from cache, typing allowed +
  Enter/Ctrl+E blocked with draft preserved, completion header before full summary;
  failure transition test covering one-shot chronological entry, ordering before
  later assistant output, and snapshot not re-showing persisted error status.
- Verification: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets`
  (zero warnings), `cargo test --workspace` (including new compaction tests and
  existing integration compaction tests), `scripts/check_legacy_brand.sh`; Linux musl
  static release rebuilt and deployed to `~/.me/bin/dipi` with `dipi-serve.service`
  restarted.

## 2026-12-29 — full brand cut, MCP prompts/instructions, cleanup, TUI I/O rewrite

- Brand hard cut: no legacy brand references in working tree (`scripts/check_legacy_brand.sh`,
  `dipi-core/tests/legacy_brand.rs`); project config `.dipi/`; env vars `DIPI_AGENT_DIR`,
  `DIPI_SESSION_DIR`, `DIPI_TUI_ESC_TIMEOUT`, Bash-injected `DIPI_SESSION_ID`/`DIPI_SESSION_FILE`/
  `DIPI_PROVIDER`/`DIPI_MODEL`/`DIPI_REASONING_LEVEL`; system prompt/CLI help/HTML title/errors
  dipi-identified; provider headers `dipi/<version>`, OpenRouter `HTTP-Referer:
  https://github.com/Jnchk/dipi` + `X-OpenRouter-Title: dipi`, NVIDIA `X-BILLING-INVOKE-ORIGIN: dipi`,
  OpenCode `x-opencode-client: dipi`; self-contained fixture `crates/dipi-core/tests/fixtures/
  compat-session.jsonl` replaces legacy fixture test; historical/design docs with old branding
  removed/rewritten.
- Keybindings: newline `Ctrl+J`; streaming queue `Ctrl+E` (0x05, no XOFF issue; `Ctrl+S` not used);
  footer `/help` `Enter steer · Ctrl+E queue`; idle `Ctrl+J newline`; Ctrl+Enter/Alt+Enter remain
  opportunistic aliases; no enhanced keyboard protocol.
- MCP: HTTP 404 session loss reinitializes at most once (`initialize`+`notifications/initialized`)
  and retries once (mock HTTP success/failure tests); server `instructions` bounded/redacted/control
  sanitized into MCP system prompt (`McpServerStatus.instructions` used); full MCP Prompts support:
  capability-gated paginated list/cache on connect+reload, `/mcp` listing, `/mcp:<server>:<prompt>`
  key=value/JSON args + validation + rendered text into editor/images as attachments + autocomplete,
  `get_state.mcpPrompts`, prompt catalog in system prompt, built-in default `mcp_get_prompt` tool
  (argument validation, 20 KiB truncation + temp file, redaction/sanitization), mock stdio/HTTP
  tests for pagination/rich content/truncation/errors/parser. MCP resources chain removed.
- Cleanup/ponytail: removed dead public APIs/fields/flags (`--offline`, `--approve`, `--tui-mode`),
  MCP resources/log/stderr-tail/status plumbing, `tui-state.json` migration, unused dependencies
  (`bytes`/`tracing` and crate-level unused), and consolidated shared helpers (`dipi_ai::util`
  home/tilde/shell command, core deep merge, shared protocol response helpers, OpenAI `close_open`,
  image MIME reuse). Kept `extensions.rs` and extension-system boundary. `--no-approve` fixed to
  exclude project resources (skills/prompts/SYSTEM/APPEND/context) with unit + integration test.
  `osc8` uses `TerminalCapabilities` passed from renderer (no separate env parsing).
- TUI I/O rewrite: `dipi-client::view_model` pure `SessionViewModel` + revisioned `SessionSnapshot`/
  `SessionPatch`/`ViewOp`/`ViewEffect`; serve broadcaster owns authoritative model, sends atomic
  snapshot on subscribe, maps agent events to linear delta/control patches, per-client bounded
  publisher coalesces streaming ops at ~60Hz with slow-client snapshot degradation/resync and never
  blocks agent; backend handles snapshot/patch frames with callback caching; TUI main loop never
  inline-awaits RPCs (background tasks + completion messages for initial loads, state/stats/sidebar,
  slash commands, attach loading, question answers, deletions, reconnects, prompts); snapshot/patch
  projection updates stable-id items/dirty entries and meta/effects (questions, queues, compaction,
  streaming); stale-session patches ignored, revision gaps request snapshot; switch/new rely on
  server snapshot (no duplicate `get_messages`), drafts preserved; idle prompts render optimistic
  user entry reconciled on authoritative user item, failures remove it + notify; streaming
  steer/queue relies on pending strips (no duplicate transcript entry). Added TUI view snapshot/
  patch/optimistic test, publisher coercion/slow-client tests, backend snapshot/patch test.
- Verification: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets` (zero warnings),
  `cargo test --workspace` (all pass, including PTY smoke, golden, performance, legacy_brand),
  Windows GNU cross-check/release build, Linux musl static release build + deployment to
  `~/.me/bin/dipi`. Provider identity headers verified with mock HTTP captures; real-provider
  identity/NVIDIA behavior noted for manual validation (tests never call real APIs).

## Final verification (2026-12-29)

- `cargo fmt --all -- --check`: pass.
- `cargo clippy --workspace --all-targets`: pass with no warnings.
- `cargo test --workspace`: all crates/tests pass (including PTY smoke, golden, performance, doctor/serve-control/debug-log integration tests).
- `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu`: pass.
- `cargo build --release --target x86_64-pc-windows-gnu`: pass; `dipi.exe` contains `.rsrc` icon resource.
- `cargo build --release --target x86_64-unknown-linux-musl`: pass; deployed atomically (rename over busy inode) to `~/.me/bin/dipi`; `~/.me/bin/dipi --version` -> `0.1.0`; static-pie linked.
- Manual Windows verification still recommended on real Windows: `.ico` display and native Windows TUI/serve smoke (not executable in this Linux environment). Ctrl+E/Ctrl+J are plain bytes requiring no terminal keybinding.

## Status snapshot (2026-12-28)

Legend: `[completed]` = implemented and/or verified; `[deferred]`/`[pending]` items live in `TODO_20261228.md` and `docs/TODO_20261228/`.

- [completed] Streaming attach snapshot / event dedup / connection close / abort-queue semantics (GENERAL P0): event frames now include monotonic `seq` with `(sessionId, seq)` client dedupe; `get_messages.liveState` includes pending `steering`/`follow_up` queues restored by TUI `load_history`; full snapshot reload is the recovery fallback; remote connection close fires once, fails pending requests, and TUI shows `Connection lost` and stops polling; abort now continues queued steering then follow-up prompts with fresh cancel tokens (dipi-compatible) and reports aborted settled state. Added backend dedupe/close-callback and integration snapshot/abort-queue tests.
- [completed] PTY smoke suite (GENERAL P1): added `scripts/pty_smoke.py` and Unix integration test `pty_smoke_tui_startup_stream_scroll_fold_search_copy_resize_reconnect` driving real serve + TUI in a pseudo-terminal through startup, Ctrl+N session creation, streaming prompt/tool response, Ctrl+O fold expansion, PgUp/PgDn/Ctrl+G, `/find`/clear, `/copy message` OSC52, resize redraw, serve kill/reconnect notice + `/reconnect`, and clean Ctrl+Q exit. Test passes.
- [completed] Supported terminal matrix docs (GENERAL P1): README documents the support matrix covering Linux VT terminals, macOS iTerm2/Terminal.app, Windows Terminal, SSH/remote, tmux (mouse/color/OSC52/extended-keys config), and dumb/NO_COLOR degradation with DI旧环境变量通配前缀 overrides; AGENTS/DECISIONS updated.
- [completed] Terminal capability detection/degradation (GENERAL P1): added shared `terminal_caps` module detecting color depth (TERM/COLORTERM/NO_COLOR/DIPI_COLOR_DEPTH), sync output, bracketed paste, mouse, OSC 52 with env overrides and dumb-terminal fallback; ANSI16 nearest-palette and mono SGR degradation preserving non-color attributes; TUI setup/teardown and render (sync escapes, frame color degradation) apply caps; OSC52-disabled copy warns instead of emitting escapes. Added shared detection/degradation tests and TUI capability test.
- [completed] Render golden tests (GENERAL P1): added committed fixtures under `crates/dipi-cli/tests/golden/` for markdown/table/CJK wrapping at width 36, collapsed/expanded folds with thinking/bash/MCP/CJK at width 40, and wide/narrow input-footer status lines including CJK cwd; test asserts width invariants and exact plain-text snapshots, with `UPDATE_GOLDEN=1` regeneration and README/AGENTS documentation.
- [completed] Performance benchmarks (GENERAL P1): added `performance_benchmarks_long_sessions_first_frame_scroll_stream_folds_and_memory` covering 1k/5k-entry first render, warm-cache scrolling (30 frames), streaming-style rebuild append on 1k entries (10 frames), 100 thinking/tool fold expand vs collapse, and Linux RSS delta with generous regression budgets plus printed PERF metrics (local debug run: first_1k ~43ms, first_5k ~206ms / 17.5k lines, scroll ~0.32ms, stream ~39ms, fold expand ~2.9ms, RSS +10.9 MiB).
- [completed] Code block language labels and OSC8 control-picture safety (GENERAL P2/P1 regression): fenced code supports ``` and ~~~ with opening info word label (`╰─ rust ─`, default `╰─ code ─`), golden fixture updated, and `sanitize_osc8_url` rejects rendered control pictures/C1 replacement so sanitized link injection never emits OSC 8; added markdown tests.
- [completed] OSC 8 clickable links with plain fallback by terminal capability (GENERAL P2): added `osc8` and `DIPI_OSC8`/`TERM=dumb` detection to `TerminalCapabilities`, TUI frame stripping via `strip_osc8_sequences` when disabled while preserving plain `text (url)`, and shared/TUI tests.
- [completed] `dipi doctor`, `dipi serve status/stop`, structured debug logs (GENERAL P2): implemented `doctor` checks (agent dir writability, settings/models config, default model/credentials, MCP config, local serve/token, terminal caps, debug log), `serve status` (live session list) and `serve stop` (shutdown RPC), and opt-in JSONL debug logging (`DIPI_DEBUG_LOG`/`--verbose`, default `<agent_dir>/logs/debug.jsonl` or `stderr`/path, redacted, `ts/level/component/event` fields) wired into serve/TUI events; CLI help updated. Added unit + integration tests for doctor, serve control, debug log redaction and file output.
- [completed] External clipboard command fallback and P2 scope decisions (GENERAL P2): added `DIPI_CLIPBOARD_COMMAND` fallback used when OSC 52 is disabled/unavailable (pipes text via `sh -c`/`cmd /C`, reports redacted `Copy failed: ...` on error/absence) with shared detection and TUI tests; documented evaluated deferrals for session tags/pin/archive, configurable keybindings, image compression/drag-image capture (text truncation already unified; oversized attachments rejected with guidance). Cleaned stale TODO.md/PARITY.md items and marked completion definitions.
- [completed] Clippy warning cleanup and hermetic test environment: removed all workspace clippy warnings (redaction scanner refactors, backend callback/type aliases, TUI right-panel hit map/loop/boxed queued event/test helpers, moved session_text tests to end); integration TestEnv strips inherited provider API-key env vars so real credentials cannot change available-model assertions; fixed CSI parser test for newly supported Shift+Arrow sequences. Full workspace tests/clippy/fmt pass.
- [completed] Attachment size/base64 frame validation (GENERAL P1): added shared `MAX_PROMPT_FRAME_BYTES` (32 MiB - 64 KiB) and `base64_encoded_len`, re-validate each image raw/base64 limit and estimated serialized prompt frame before submit/spawn, rejecting with a compress-or-remove error while preserving editor text and attachments; added app tests for oversized image, multi-image base64 overflow, and valid payload.
- [completed] Attachment preview/remove/replace UX (GENERAL P1): pending attachments now render as a compact dark-band preview strip above the input separator (up to 3 wrapped rows, reserved-layout counted with pending prompts) with numbered `[image]`/`[file]` name/MIME/size/truncated details; `/attach` prints a numbered `Attachments (N)` list with usage, same-name re-attach replaces the entry and notifies `Replaced attachment …`, `/detach <n>` reports removed name + remaining count, clear reports `Cleared attachments`; attach/detach feedback uses Action notifications. Added preview/width/render/list/detach/replace tests.
- [completed] Draft/history/queue consistency checks (GENERAL P1): fixed reconnect to save the current session draft before clearing/reloading so editor text, cursor, and attachments survive reconnect; added `#[serde(default)]` to `LiveState` for partial snapshot compatibility; added tests for independent per-session drafts/attachments, prompt history preservation with reset navigation state, and live snapshot restore/clear of steering/follow-up pending prompts.
- [completed] Multiline paste/CJK/emoji input regression tests (GENERAL P1): added tests covering CRLF-normalized multiline paste with CJK/emoji/combining marks/control dropping, wrap EditorVisualLines preserving content and respecting widths at 3/5/7 columns, Shift-selection newline/undo/redo, line-join backspace char cursor, and app-level bracketed paste + Shift+Enter Newline + emoji ZWJ sequence + render.
- [completed] Terminal key compatibility matrix (GENERAL P1): parser now accepts SS3 `ESC O A/B/C/D/H/F`, rxvt/Linux Home/End (`7~/8~`), rxvt modified arrows (`2A/B/C/D`, `5C/D`) alongside xterm CSI and all Ctrl/Shift+Enter forms; added matrix test covering CSI-u, keypad, modifyOtherKeys, legacy variant, Ctrl/Shift arrows, Home/End, PgUp/PgDn. README documents SSH/Linux terminals, tmux extended-keys, and Windows Terminal sendInput bindings.
- [completed] Editor operations completion (GENERAL P1): added snapshot undo (`Ctrl+Z`) / redo (`Ctrl+Y`) across typing/paste/newline/backspace/delete/selection edits, word movement (`Ctrl+Left`/`Ctrl+Right` with whitespace/CJK handling), existing Home/End retained, Shift+arrow/Home/End logical editor selection (`CSI 1;2` variants) with visual highlight via the shared selection renderer, replace/delete-on-selection semantics, clean `/copy selection` fallback, and mouse-clear behavior. Added editor unit tests and app highlight/copy/key-parsing tests.
- [completed] Keyboard selection extension (GENERAL P1): added `Ctrl+T` transcript selection mode starting at the first visible transcript row/main-pane columns; arrows, PageUp/PageDown, Home/End move focus and extend the same selection highlight used by mouse drag; Enter finishes and copies via the shared extraction/OSC 52/`Copied selected content` path; Esc/Ctrl+C/Ctrl+T cancels. Tracks visible transcript row bounds in render. Added app-level CJK selection/cancel test and docs.
- [completed] Cross-fold selection copy regression test (GENERAL P1): added a test selecting across expanded thinking/command/MCP folds with CJK text and soft-wrapped thinking, verifying merged selection copy rejoins wrapped thinking without newlines while preserving CJK content, keeps block line breaks, and strips thinking/command/MCP output UI prefixes.
- [completed] Keyboard copy entry points (GENERAL P1): added shared `markdown::fenced_code_blocks` and TUI `/copy [selection|message|prompt|code|tool] [n]` (default selection when active else latest assistant message; `n` counts from latest), emitting OSC 52 and Copied notifications; selection uses existing clean metadata, code blocks copy fence-less bodies. Added markdown extraction and app-level copy tests for all targets/errors.
- [completed] Transcript search (GENERAL P1): added `Ctrl+F` (`/find ` prefill), `/find [--case|-i] <query>`, `/find-next`, `/find-prev`, and `/find` clear; rendered transcript lines are matched with display-width-aware (CJK) columns, current match highlighted bold yellow and other matches cyan while preserving links/styles, match line auto-scrolled to mid-viewport, notification shows `Match x/N for query` (case-sensitive suffix) or no matches; search clears on session load/`/clear`. Added CJK matcher and app-level highlight/navigation/case tests.
- [completed] Sidebar operations keyboard paths (GENERAL P1): sidebar-focused `Ctrl+N` creates a session (clearing focus/filter), `Ctrl+R` opens the `/name ` prompt targeting the highlighted session via `rename_session` with `sessionPath`, and `Delete` opens the existing keyboard delete-confirmation modal for the highlighted session; non-current deletion removes only that session file without switching, and streaming non-current sessions are refused. Added app-level keyboard tests and docs.
- [completed] Next unread/streaming session shortcut (GENERAL P1): `Ctrl+U` selects the next unread or streaming session cyclically after the current session (skipping current), with an info notification when none; added footer/help hint and app-level test covering unread, streaming, and none cases.
- [completed] Session filtering/search and quick switch (GENERAL P1): sidebar keyboard focus accepts live filter typing (case-insensitive all-term match over display title/name/workspace label/cwd/path/id) with Backspace/Esc semantics, `/query N/M` indicator row, `(no matches)` state, scroll-into-view, and Enter quick switch; `/sessions [query]` filters the list and `/resume <query>` searches existing/refreshed lists by the same matcher before server id resolution. Added matcher/filter navigation tests.
- [completed] Sidebar keyboard navigation (GENERAL P1): added `Ctrl+B` focus toggle (help/footer hint updated), Up/Down selection with clamped bounds and scroll-into-view, Enter to open selected session (including unattached startup), Esc/Ctrl+B return without aborting or touching editor input; selected row renders with sidebar hover highlight; non-nav keys ignored while focused; app-level unattached navigation test added.
- [completed] Remote TUI token-file and persistent connection notice (GENERAL P0): `resolve_remote_token` accepts `@path` (with `~` expansion, trimmed content validation, sanitized diagnostics) for CLI/env/config token values; connection loss now uses a persistent `Connection` notification with `/reconnect` hint cleared on successful reconnect. Added token-file/missing-file tests and updated connection test.
- [completed] `/reconnect` recovery (GENERAL P0 connection consistency): added `/reconnect` slash command and command-list/help entries; TUI re-runs backend connect (local IPC or remote `--host` with stored token/config), reattaches current session, clears stale entries/question/pending prompts, reloads full history + live state, and reports success/error notifications. Added app-level test.
- [completed] Logging/error secret redaction (GENERAL P0): added shared `dipi_ai::redact::redact_sensitive` (headers/Bearer/query/JSON secret fields/data fields/base64 data URIs/long token runs -> `<redacted>`), applied to MCP log lines and writes, setup diagnostics, remote error frames, CLI/serve stderr diagnostics, TUI Info/notification/status text; removed raw token printing from `dipi serve` stdout. Added redaction unit, MCP log, and backend error-frame tests.
- [completed] Transcript control-sequence safety (GENERAL P0): shared `sanitize_control_chars`/`decode_control_chars` escape C0/DEL/C1/tab controls into safe display glyphs while preserving newlines, applied to wrapping/truncation/markdown/tool/think/Info/notification rendering and the final ANSI boundary; editor input drops control chars. Selection copy decodes C0 pictures back to the original bytes. Added injection tests (clear screen, title, OSC 52, cursor move, C1, editor paste) verifying no raw control sequences are emitted and copy preserves original content.
- [completed] `pd` pixel-art icon assets and Windows embedding (#4): added self-drawn `assets/dipi-icon.svg`, 16/32/256 PNGs, `dipi.ico` (16/32 BMP + 256 PNG), `dipi.rc`, stdlib `generate_icon.py`, and `assets/README.md` with MIT license note. `crates/dipi-cli/build.rs` compiles/links the resource for Windows targets via auto-detected MinGW `windres`; verified Windows GNU cross release build produces a `.rsrc` section. Linux/macOS unaffected.
- [completed] Right sidebar active skills/MCP (#15): `get_state` now reports `activeSkills` (non-disabled skills actually injected into the session prompt when `read`/`bash` is selected) and `activeMcp` (connected servers with active tools in the session selection), never the full enabled config. TUI renders the right sidebar with top-anchored collapsible `▸/▾ Skills (N)` and `▸/▾ MCP (N)` groups, item lines (with tool counts), `(none)` empty notes, CJK-aware truncation, safe click/hover hit columns outside the divider zone, and right-panel mouse-wheel scrolling; refreshes on load/session switch/reload. Added row/layout/render/click/scroll tests and RPC integration coverage (including disabled skill and `--no-tools` exclusion).
- [completed] Bottom-right jump-to-bottom arrow (#9): removed the footer `↓ Bottom (Ctrl+G)` text button and render a clickable `↓` in the bottom-right transcript border cell only while scrolled up (hidden under modals/autocomplete), with a `(row, col)` hit check before divider/scrollbar/selection handling; scrollbar gutter, transcript content, fold hits, and selection bounds stay independent. Added geometry and app-level render/click/scrollbar tests.
- [completed] Action `Info` moved to Notification Center (#13): audited TUI `self.info` callers; action/event feedback (delete/reload/rename/cwd/attach/workspace-name/model/thinking/compact/retry/load/answer/session-switch errors) now uses `notify_action`/`notify_keyed` with `Action`/`Compaction`/`Retry` notification keys and success 3s/info-warning 4s/error 6s TTLs without adding transcript entries. Long list/help/context/session/attachment outputs remain transcript `Entry::Info`, and historical `Entry::Info` rendering is preserved. Added notification mapping and app-level no-transcript tests.
- [completed] Editor `@path` highlighting (#11): editor visual rows now render `@` tokens (line-start/whitespace-prefixed, whitespace-bounded) in light orange (`38;5;215`) while raw editor text, wrapping, cursor/click geometry, selection/copy, history, and submission are unchanged; handles CJK paths, unfinished tokens, multiple tokens, soft-wrapped continuation rows, and ignores `user@host`. Added token-range/render/wrap tests.
- [completed] OSC 8 markdown links (#12): added structured link spans to rendered lines, sanitized URL validation (`http`/`https`/`mailto` only, control/whitespace rejected) in shared presentation, OSC 8 open/close emission in ANSI output with `DIPI_OSC8=0` disable switch, selection-highlight OSC pass-through, and plain-text/copy fallback preserving `text (url)`. Link labels/URLs strip control chars; unsafe/injected links emit no OSC 8. Tests cover rendering/OSC sequences, copy stripping, folding/wrapping link spans, unsafe schemes, raw control injection, and switch policy.
- [completed] Markdown table cell wrapping (#10): `presentation::markdown::wrap_table_cell` wraps cell text by display width (word-aware plus CJK/long-word char wrapping, combining marks), `table_column_widths_with_min` keeps wide-char columns at width >=2, and `render_markdown_table` emits multi-line aligned box rows with preserved left/center/right alignment instead of `truncate_chars`; too-narrow tables keep the plain wrapped-row fallback. Added shared wrapping tests and TUI long-word/CJK/alignment/narrow-fallback tests.
- [completed] Long user prompt folding (#16): transcript user prompts longer than 6 wrapped rows collapse by default to 5 rows plus `    ▸ … N more lines` (preserving hidden image-count status in the hint, CJK width-aware, narrow-width fallback) and expand on click via per-entry `prompt_overrides` (cleared on history reload/`/clear`), with prompt fold line hit mapping in the transcript cache; short prompts unchanged. Added long/multi-line/CJK/image-count/short prompt tests.
- [completed] File tool `[done (0ms)]` investigation/fix (#7): measured real write/read tool execution at ~17–78µs / ~13–34µs per call, confirming `duration_ms = as_millis() = 0` is genuine sub-millisecond timing (event and persisted `ToolResultMessage` carry the same value; no propagation/timing bug). Added `format_duration_ms` in presentation (0 → `<1ms`) and used it for file-tool and other tool duration summaries without changing the compatible `duration_ms` JSON field; added shared and TUI tests asserting `<1ms` and absence of `0ms`.
- [completed] Session `workspace-name` attribute (#6): added persistent `workspaceName` session header field (`SessionManager::get/set_workspace_name`, snapshot rewrite), `/workspace-name [name|-]` slash command with help/completion, `set_workspace_name` RPC, `get_state`/`get_messages`/`list_sessions`/`list_live_sessions`/`/session` exposure, and sidebar `<session name> [<workspace name>]` display when set. Legacy sessions without the field default to unset. Added session persistence/reopen/clear unit test, RPC/list/switch/clear integration test, and sidebar label test.
- [completed] Sidebar header `+` button (#2): removed the standalone `+ New session` row; `Sessions` heading now renders a right-aligned `+` button with column-exact click hit testing (kept out of the divider drag hit zone), matching hover background, and stable narrow/empty layout; session list moves to `SIDEBAR_SESSIONS_TOP = 3`. Added heading width/hit/hover/narrow tests and updated sidebar constants tests.
- [completed] `read` per-call folding (#1): `read` calls/results now use the same per-call child fold path as `write`/`edit` (`is_file_tool`), with `Read file <path> [reading]` while generating/running, `[done (duration)]`/`[done]`/`[error]`/`[cancelled]` completion headers, stable fold keys, click/Ctrl+O toggles, expanded call/result body, and the existing 200-line cap; `read` still counts as an other tool in phase summaries. Added live/generating/running/done/error/historical tests.
- [completed] Newline/queue keybindings (final 2026-12-29): newline `Ctrl+J`; streaming queue `Ctrl+E` (`0x05`, no XOFF/SSH issue; `Ctrl+S` never used); footer/help show `Enter steer · Ctrl+E queue`; extended Ctrl+Enter/Alt+Enter sequences remain compatibility aliases only; no enhanced keyboard protocol advertised.
- [completed] `/compact` session-switch persistence/recovery (#14): event frames now carry `sessionId` and clients filter stale-session events; `AgentSession` tracks `LiveState.compaction` (`CompactionStatus` id/reason/status/tokens/error), exposes it via `get_state`/`get_messages.liveState`, and persists completed attempts as `compaction_result` JSONL entries ignored by context projection. TUI refreshes status via `get_state` after compaction events and recovers persisted status in `load_history`, showing each completion status once per id. Added integration test covering slow compact + concurrent compact rejection + switch away + switch back + serve restart reopen, plus session-event id filter unit test.
- [completed] `/attach` parsing/errors: `parse_attach_path` in `dipi_client::presentation::attachments` takes one path (strips matched quotes for spaced paths, unquoted uses first token and ignores trailing text, supports Windows paths), and `load_attachment` returns short classified errors with the real path (`file not found`, `is a directory`, `permission denied`, `image too large (max 10 MB)`, `binary file not supported`) instead of raw OS strings. Unit tests cover quoted/spaced/Windows/extra-text parsing, missing/directory/binary/oversized/permission-denied errors; TUI passes parsed paths through unchanged.
- [completed] Shared client/presentation layer: added workspace crate `dipi-client` containing `backend`, `ws`, `local_ipc`, `modes`, `cli`, `tui_config`, and pure `presentation` modules (`command_list`, `markdown`, `tool_summary`, `session_text`, `attachments`); `dipi-cli` re-exports the moved modules so TUI behavior/paths are unchanged. Added shared-layer tests for response matching/error propagation, connection-close pending failures, event callback forwarding, host/WS parsing, and presentation helpers; 89 TUI unit tests remain green.
- [completed] Server-owned API key/config resolution: `ModelRegistry` no longer accepts a session cwd; `!command` runs in the server agent dir with server home env, `$HOME`/`~` expand from the server home, failed commands keep sanitized diagnostics that surface instead of `No API key`, and file/auth config resolves once at load. Unit tests cover command cwd resolution, session-cwd independence, server-home `~`/`$HOME`, failure diagnostics/redaction, and server `HOME` env.
- [completed] Cross-platform Linux/macOS/Windows TUI + `dipi serve` + local IPC (UDS / Windows named pipe), `tui.json` configuration/auto-start, and remote `--host` WebSocket TUI client.
- [completed] Application-level custom prompt capability verified (global `~/.dipi/APPEND_SYSTEM.md`, `AGENTS.md`, `SYSTEM.md` behavior documented in `docs/TODO_20261228/app-level-custom-prompt-requirements.md`; no code change required).
- [completed] Windows remote serve setup documentation (`windows-remote-serve-setup.md`, nb HTTP/WebSocket + token configuration).
- [completed] Documentation backfill, existing cross-platform tests/builds, and previous TUI/server features recorded in the sections below.
- [completed] API key/config path resolution fix (server-owned config context; `remote-windows-cwd-bug.md` problem A).
- [completed] `dipi-client` + `presentation` shared-layer extraction (non-GUI work only).
- [completed] `/attach` single-path parsing and classified error messages.
- [pending] The 16 user-feedback items in `TODO_20261228.md` (#5 covered by `/attach` fix).
- [deferred] GUI implementation (including A/H1 spikes and packaging), `cell-diff`, remote TUI local-workspace cwd behavior, and C++ rewrite.

## Completed

All items in this section and in the later **Completed change log** are **completed**.

- [completed] Reference behavior read and documented in `PARITY.md`, `DECISIONS.md`, `TODO.md`,
  and project-wide working agreements in `AGENTS.md`.
- [completed] Full Rust workspace (`dipi-ai`, `dipi-core`, `dipi-tools`, `dipi-mcp`,
  `dipi-skills`, `dipi-cli`) producing binary `dipi`.
- [completed] Providers: OpenAI-compatible, Anthropic, Google, OpenAI Responses basic streaming SSE
  with tool-call delta assembly, thinking/reasoning, images, usage/cost, cancellation,
  timeout and retries. Mock HTTP LLM integration tests cover all.
- [completed] Provider headers: centralized dipi-style identity/User-Agent, OpenRouter/NVIDIA
  attribution and OpenCode/OpenCode Go routing headers (`x-opencode-session`,
  `x-opencode-client: dipi`) across all provider APIs including compaction requests and
  custom `models.json` providers targeting `opencode.ai`; configured headers override
  defaults case-insensitively. Thinking-level clamping matches dipi's upward-then-downward
  nearest-supported search.
- [completed] Core: config/settings/models/auth resolution, session JSONL v3 + v1/v2 migration,
  dipi session fixtures, tree/projection/context edits, fork/clone/continue/export,
  system prompt/context files/skills injection, compaction (short sessions use
  retain-none), agent loop (multi-turn tools, parallel execution via `join_all`,
  retries, abort, steering/follow-up queues).
- [completed] Tools: read/write/edit/bash/grep/find/ls (+powershell stub) with truncation and temp
  file behavior.
- [completed] Skills: discovery incl. symlinks and `.agents`, frontmatter validation, collisions,
  XML prompt injection, `/skill:name`, prompt templates + argument substitution.
- [completed] MCP: stdio + Streamable HTTP, initialize/tools/resources/prompts, header/env/command
  expansion, timeout, crash isolation, naming, 20KB truncation; mock stdio/HTTP tests.
- [completed] CLI: help/version/list-models/export, print mode, JSONL event mode, RPC mode with all
  core documented commands, `@file`/stdin/images, temp agent/session dirs.
- [completed] Shared daemon split: `dipi` TUI is a client of `dipi serve` by default;
  auto-spawns a detached UDS server with isolated socket directory, falls back to
  embedded mode on failure. Serve hub owns sessions and broadcasts events to multiple
  clients, supports live shared-session attach, snapshots, `list_live_sessions`,
  `shutdown`, and TUI helper RPC commands. Player session JSONL is written only by serve.
- [completed] Remote Web UI: manual `dipi serve --http <addr> --token ...` enables HTTP + Web
  UI + RFC6455 WebSocket using the same JSON protocol; token auth (`--token`, env,
  persisted 0600 token file), `/`, `/health`, `/ws`; built-in single-page Web UI
  supports streaming transcript, Markdown, thinking/tool cards, prompt/stop, model and
  thinking selectors, sessions/new/compact/reload, cwd input, reconnect/attach, and token
  login. Works from Windows browsers against Linux serve; native Windows TUI/serve
  intentionally deferred. TUI detaches without aborting shared remote sessions.
- [completed] Shared left sidebar: Web UI shows sessions list on top and workspace file list below
  (server `list_files`/`read_file` RPC commands constrained to the session cwd);
  TUI now shows **Sessions only** with a clickable `+ New session` row (also `Ctrl+N`
  or `/new`) — the TUI Files section and file viewer were removed. Web UI file viewer
  uses Close button/Esc; file list refreshes as tools run.
- [completed] Web UI parity with TUI fold blocks: consecutive thinking/tool/MCP process phases
  collapse into fixed-order summaries (`✎ … · ⌘ … · ◎ … · ⚙ … · ◌ … · ∑ …`), expand
  on click for chronological thinking/tool/result details with assistant text below,
  and an Expand/Collapse details header toggle. Web layout puts the prompt input at
  the same width as the transcript column with model and thinking selectors below it.
- [completed] `list_files` / `read_file` RPC commands (embedded, UDS, HTTP WebSocket) browse direct
  entries of workspace directories (`path`, `parent`, `dirs`, `files`; skipping
  VCS/build/dependency dirs, capped) and safely read text files under the session cwd
  (512KB truncation, binary/outside-path rejection).
- [completed] Web UI session sidebar now supports inline rename (✎) and delete (×, with active-session
  rollover to a new session) plus `rename_session` / `delete_session` RPC commands with
  session-storage path validation and live-hub cleanup. Files sidebar supports directory
  navigation (`../` + directory entries) in Web UI; TUI keeps `/delete` and `/rename`
  aliases and session sidebar actions (`Ctrl+N` / click `+ New session` / `/new`). Model dropdown shows model names only (full provider/id kept in tooltip/value) with dynamic width sizing.
- [completed] Attachments in both UIs: Web UI supports clipboard image paste, drag/drop, file picker,
  removable attachment chips, image blocks sent via `prompt.images`, and text files inlined
  as `<file name="...">` context (10MB image cap, 512KB text truncation, binary rejection).
  TUI supports `/attach <path>` (alias `/file`), `/detach [n]`, and an attachment count
  indicator in the header; attached images/text files are sent with the next prompt using
  the same rules. Attachment state clears on send, new/switch session, and `/clear`.
- [completed] `/` and `@` autocomplete in both TUI and Web UI: typing `/` at line start opens a fuzzy
  command menu (built-ins + prompt templates/skills from `get_commands`); Up/Down select,
  Tab completes with trailing space, Enter runs the selected slash command. Typing `@`
  opens fuzzy workspace file/folder search (backed by new `search_files` RPC and cached
  index), inserts plain paths without `@`, continues inside selected folders, and plain
  path tokens (`src/...`, `./...`) complete by prefix. Web UI also executes client-side
  slash commands (`/help`, `/clear`, `/new`, `/sessions`, `/compact`, `/name`, `/session`,
  `/model`, `/thinking`, `/attach`, `/detach`, `/files`, `/reload`) while unknown
  templates/skills fall through to backend prompt expansion. TUI popup renders above the
  editor, supports mouse click selection, and standalone Esc now actually cancels/blocks
  cleanly (ESC-timeout parse fix).
- [completed] Tests all green; clippy clean; fmt check; release build succeeds.

## Features / UX

### TUI rendering and input

- Raw ANSI/termios alternate-screen UI with row-level diff rendering, synchronized
  output updates, cached transcript formatting, 8ms frame coalescing, and clear only on
  startup/resize (no per-frame full redraw). Terminal state restored on exit.
- Raw fd input parsing with ESC timeout (`DIPI_TUI_ESC_TIMEOUT`), SGR mouse tracking,
  wheel scrolling (3 lines/notch), arrow/PgUp/PgDn scrolling, bracketed paste, multiline
  editor, and left-click on fold summary rows.
- CJK/IME correctness: all cursor columns, editor clipping/horizontal scroll, wrapping,
  truncation and table widths use terminal display cells (`unicode-width`).
- All TUI UI copy is English. Streaming/waiting markers are explicit: initial and
  between-turn `⏳ Waiting for model…`, then `⏳ Thinking…`, `⏳ Calling tool…`,
  `⏳ Executing tool…`, `⏳ Generating response…`. Footer key hints remain fixed;
  transient status messages go to the header. Thinking uses readable 256-color 183
  without DIM. Blank-line spacing separates distinct elements.
- Markdown rendering: headings, bold/italic (nested), inline code, fenced code blocks
  (verbatim), links (`text (url)`), strikethrough, bullet/numbered lists, blockquotes,
  horizontal rules, and pipe tables as aligned box-drawing tables with `:---`/`---:`/
  `:---:` alignment, CJK width-aware sizing, auto-shrink to terminal width, narrow
  fallback.

### TUI process folding

- Consecutive thinking/tool/MCP process since the last user-facing assistant text forms
  one phase/fold block; assistant text is shown below its fold block and later process
  starts a new non-overlapping phase.
- Default collapsed summary has fixed left-to-right order:
  `✎ N file(s) modified · ⌘ N command(s) · ◎ N MCP request(s) · ⚙ N other tool(s) ·
  ◌ N thinking block(s) · ∑ N tokens` (correct singular/plural; tokens always last).
- `Ctrl+O` toggles all folds; left-click toggles individual summary rows (`▸`/`▾`).
- Expanded details follow chronological `PhaseItem` order (thinking, tool calls, tool
  executions/results interleaved as they occurred), with blank-line spacing.
- Expanded tool/MCP call and result lines wrap to terminal display width without
  `…` truncation, CJK-width aware. Output blocks are indented under their call:
  `  ⚙/✓/✗ name(...)` then `    ↳ name result:` and `    │   output...`, with wrapped
  output rows repeating `    │   ` so grouping/start/end are clear.
- Historical parallel tool calls store/use `tool_call_id` on `Entry::ToolResult` and pair
  each call with its matching result (call1 → result1 → call2 → result2). Orphan calls or
  results without matching ids keep fallback rendering; live `Entry::Tool` still shows
  call+status+output together.
- If an expanded phase's summary scrolls above the viewport while still inside that
  phase, the summary is pinned at the top of the transcript with one blank padding row
  above it and stays clickable to collapse; the content viewport shrinks accordingly and
  the pin disappears when the original summary is visible (no duplicate).
- Initial prompt submission immediately shows `⏳ Waiting for model…` before any agent
  event arrives; empty streaming assistant starts use the same marker until content
  arrives, and finished tool execution waiting for the next model response shows it again.

### CLI / core / providers

- OpenCode routing headers work for built-in and custom `models.json` providers pointing
  at `opencode.ai`, including compaction summaries; header override remains
  case-insensitive.
- Compaction on short sessions summarizes visible messages and writes a valid retain-none
  checkpoint (`firstKeptEntryId` = compaction's own ID).

## Verification

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline
cargo test --workspace --offline
cargo build --release --offline
```

Latest results: fmt clean, clippy warning-free, all tests pass.

Test suites:
- `dipi-ai`: 2 unit tests (OpenCode/identity/session headers, dipi thinking-level clamp).
- `dipi-cli` binary: 24 unit tests (22 TUI tests covering editor/CJK cursor, CSI/mouse
  parsing, row diff, markdown/tables, fold phases/timeline/indentation/wrapping/sticky
  summaries, historical tool-call pairing, waiting markers, footer stability, sidebar
  layout/file-view formatting, attachment loading, command/file autocomplete filters; plus
  1 serve SHA1/RFC6455 accept-key test and 1 workspace file-list/safe-read test).
- `dipi-cli` integration: 13 tests (mock LLM HTTP for OpenAI-compatible/Anthropic/
  Google/Responses, streaming/tool assembly, session persistence/continue, skills+MCP
  agent flow, retry/timeout/error, JSONL framing, RPC commands/abort/queue/fork/clone/
  compact/export, image/stdin input, headers, and `serve` UDS/HTTP/WebSocket/shared
  session integration).
- `dipi-core`: 4 tests (dipi fixtures, session roundtrip/context edits/compaction,
  context/skills).
- `dipi-tools`: 4 tests; `dipi-mcp`: 4 integration tests (mock stdio + Streamable HTTP);
  `dipi-skills`: 4 tests (includes read-only load of machine `~/.dipi/skills`).

Manual/PTY smoke tests performed:
- TUI startup, `/help`, Ctrl+Q, terminal restoration.
- Streaming chunks + typing: single startup clear, row-diff updates, low output volume.
- CJK cursor placement (`中文输入` cursor at column 11; adding `a` moves to 12).
- Streaming mock responses with delayed headers: immediate `⏳ Waiting for model…` after
  submit, switch to final response/summary when content arrives.
- Long expanded tool output: pinned summary with blank padding and mouse click collapse.
- Mouse wheel/arrow scrolling and SGR click hit testing on fold summaries.
- Serve/TUI integration: auto-spawned UDS serve; TUI prompt/slash commands
  (`/session`, `/name`, `/model`, `/thinking`, `/skills`, `/mcp`, `/reload`, `/new`,
  `/sessions`); two TUIs attached to the same `--session-id` see shared history and live
  broadcasts; disconnect/restart persistence retained.
- Serve HTTP/WS: `/health`, `/` Web UI page, `/ws` bad-token 401, RFC6455 101 handshake +
  masked ping frame round-trip, UDS create/prompt/get_messages/list/extras/attach/shutdown.
- Web UI JavaScript tested with a Node fake-DOM/WebSocket functional harness (open new
  session, send prompt, stream thinking/text/tool events, Markdown bold, model change,
  stop/abort) plus `node --check` syntax validation and phase-fold summary/chronology/
  live-tool-pairing checks and rendered HTML assertions; attachment prompt assembly checks
  for inlined text files and image blocks; autocomplete filtering/application checks for
  `/commands`, `@files`, and path continuation.
- TUI PTY smoke (temp HOME/socket/cwd): sidebar renders Sessions + `+ New session`
  without Files; `Ctrl+N` creates a new live session (verified new session file on the
  server) and status shows `Started a new session`; `/help` lists Ctrl+N hint;
  `/attach` / list / `/detach` work, `/mod` opens command popup + Tab completes
  `/model`, `@main` popup inserts `src/main.rs`, `/help` + Enter executes, Ctrl+Q exits
  cleanly with terminal restoration.


- TUI status icon parity: streaming/waiting status uses fold summary categories
  (`⏳ Waiting for model…`, `◌ Thinking…`, `⌘` command, `◎` MCP, `✎` edit, `⚙` other
  tool, `●` generating response). Unit tests in `dipi-cli` TUI validate mappings.
- TUI command/MCP output folding: inside expanded phase details, command
  (`bash`/`powershell`) and MCP tool results are rendered as clickable fold rows
  (`▸ ⌘ bash({"command":"…"}) [done] · N lines output` / `▸ ↳ mcp… result · N lines
  output`) that are collapsed by default; clicking toggles that call's output, and
  long commands are truncated in the folded summary while the expanded view wraps the
  full command and output. Individual tool-fold hit rows use `ToolExecution`/result
  entry indices; `Ctrl+O` still toggles phase folds. Updated TUI status icons:
  `Waiting for model…` uses the hourglass `⏳`, `Thinking…` keeps `◌`, command/MCP/
  edit/other tool activity uses `⌘`/`◎`/`✎`/`⚙`, and generating response uses `●`.
- Modified-file count fix: `ProcessStats` no longer counts write/edit tool calls from
  assistant blocks (streaming arguments are often partial JSON strings and yielded a
  fake `(unknown)` file). `Phase::apply_modified_files` now runs during flush and
  inserts unique normalized paths only from successful tool outcomes (`Entry::Tool`
  status `done` or paired `ToolResult` with `is_error=false`), parsing both object
  and JSON-string arguments and deduping `./`/backslash variants. Failed, cancelled,
  incomplete, and still-running edits are excluded. Added unit test covering partial
  args, duplicate write+edit, failed results, and pending calls.
- Activity status accuracy fix: `Phase` now tracks the latest assistant blocks and
  `phase_activity_status` determines streaming status from that current message
  (reverse block scan: text -> Generating, thinking -> Thinking, tool call ->
  Calling <category>) instead of accumulated `phase.tool_calls` from earlier turns;
  running tool entries still take top priority. Fixes multi-turn thinking being
  mislabeled `Calling command…` after an earlier tool call. Added unit test covering
  old-toolcall + new thinking, thinking+text, MCP tool-call streaming, running tool,
  and idle states.
- Live session snapshot restoration on session switch: `AgentSession` now keeps a
  `LiveState` snapshot updated from emitted events (streaming assistant partial,
  running/updated/ended tool entries, streaming flag; cleared on `AgentSettled`).
  `get_messages` returns `liveState` + `isStreaming`; TUI `load_history` reconstructs
  the in-progress assistant/tool entries (deduplicating persisted results and the
  persist/MessageEnd race) and restores `streaming`, so switching away/back during a
  streaming tool call or running tool shows the fold summary (`0 files modified · …`)
  and `Calling command…` / `Executing command…` instead of disappearing. Added RPC
  live snapshot test + restored-phase rendering test; PTY smoke verified both
  streaming tool-call and running-tool switch-back restoration.
- Persisted session cwd: `/cd` and agent `cd` now update the session JSONL header
  `cwd` and rewrite the session snapshot (including refreshed system-message `cwd`
  section) when a persisted session has been flushed. `SessionManager::open` resumes
  that header cwd, so `--session`/`-c` reopened sessions display and use the modified
  directory instead of the directory dipi was launched from. Server switch resolution
  also uses live state cwd. Added core reopen test and RPC persistence test covering
  header/system-message content plus `--session` and `-c` reopen.
- Dynamic session working directory: `AgentSession` now keeps a mutable cwd lock
  updated by `set_cwd` (also updating SessionManager cwd/header, reloading
  ResourceLoader context/skills/templates, refreshing the persisted system prompt
  sections, and emitting `cwd_changed`). TUI `/cd <dir>` / `/cwd <dir>` calls the
  `set_cwd` RPC in-place (no new session/restart; header and `/session` update),
  `/new [dir]` supports starting a session in a chosen directory, and the built-in
  default `cd` tool lets the agent change the working directory via conversation.
  Server live-session metadata/new-session inheritance read dynamic `get_state().cwd`;
  workspace RPC commands (`list_files`/`search_files`/`read_file`/resolve) use the
  live cwd. Integration test covers agent `cd` tool + set_cwd error/success; PTY smoke
  verified `/cd sub` and agent `cd inner` both update the header in the same session.
- TUI content-width layout: added `layout_widths` with a capped right-side future-panel
  area (`RIGHT_SPACE_MAX_WIDTH = 32`, shrinking to preserve at least 64 columns for
  main content on narrow terminals); all remaining width goes to main content (no
  fixed 100-column main cap). Transcript wrapping, editor, autocomplete overlay,
  editor separator, cursor clamping, and main-pane selection bounds all use this width;
  every body row gets a right-side `│` border immediately after the main content
  column, with the capped right region blank. Added layout unit test and PTY smoke check
  for 180-column terminal (separator 119 cols, right border at column 149).
- TUI current working directory: header shows `cwd <path>` (home directory shortened
  to `~`) from `get_state`/session cwd, updated on session switches; `/session` also
  includes `Cwd:`. Unit test covers home shortening and PTY smoke verified the header.
- TUI context-window usage: the header now shows live occupancy like
  `ctx 10% 12.3k/128k` (or `ctx 12.3k tokens` when the model has no configured
  window), refreshed from `get_session_stats` after startup, each message/tool
  result, compaction, agent settle, and session/model slash commands. Added
  `/context` for detailed tokens/window/remaining output and included the context
  line in `/session`; `compute_stats` now emits `contextUsage` even when the model
  context window is unknown (window 0). Verified by unit tests and a PTY smoke test
  against a mock LLM showing header updates from 0 to nonzero after a reply and
  `/context` output.
- Windows x64 cross-build: cfg-gated cross-platform paths (`dipi-core::config` home
  directory via `USERPROFILE`/`HOMEDRIVE`, `std::io::IsTerminal`, MCP process
  termination via `taskkill`; Unix-only `backend`/`server`/`tui` modules gated).
  Built release PE binary `target/x86_64-pc-windows-gnu/release/dipi.exe` and packaged
  `dist/dipi-windows-x64.zip` (CLI print/JSON/RPC modes; no Windows `serve`/TUI yet).
- TUI selection/history/autocomplete UX fixes: mouse drag selection is confined to the
  pane containing the press point (sidebar <= sidebar width or main >= separator+2), so
  copied text never includes `│` or mixes sidebar/main content; Up/Down move within
  multiline input first and only cycle submitted history at the top/bottom editor line
  (first Up shows newest, Down past newest restores the saved draft including empty);
  `/` and `@` candidates increased to 50 matches with a 12-row overlay drawn over the
  bottom transcript rows above the editor without shrinking/reflowing the transcript.
  Unit tests + PTY screen-emulator smoke verified pane isolation, draft/history cycling,
  and 12-row @ overlay with unchanged history rows.
- TUI mouse text selection + clipboard: left-drag selects rendered screen text using
  SGR button-event mouse reports (`1000` + `1002` + `1006`), highlights selection with
  display-width-aware ANSI overlay (CJK-safe extraction), copies normalized selected
  text via OSC 52 on mouse release, and displays a 3-second top-right
  `已复制所选内容` notice. Plain clicks without drag still toggle folds/sidebar rows.
  Unit tests cover mouse parser, CJK/multiline selection extraction, ANSI highlight,
  OSC 52 payload, and notice rendering; PTY smoke verified OSC 52 + popup + expiry.
- Session switch/new no longer abort the running session: server `SessionHub` stores
  per-entry creation options/cwd and handles RPC `new_session` / `switch_session` by
  creating a fresh `SessionEntry` (or attaching an existing live entry) and switching
  only the requesting connection's broadcaster subscription; the old session keeps
  streaming in the background with its own `AgentSession`. Hub dedupe/live lookup
  canonicalizes paths. Added integration test proving Session A finishes cleanly after
  `new_session` and Session B finishes cleanly after `switch_session` (no
  `Request was aborted`).
- TUI input history refinement: Up/Down only enter history at the top/bottom editor
  line (otherwise move multiline cursor); entering history saves the current draft and
  Down past the newest history restores it (empty draft returns empty input). Editor
  unit tests cover wrap/draft/multiline behavior.
- Session replacement isolation fix: `AgentSession::new_session`/`switch_session`/
  `fork`/`clone_session` now abort any active stream/compaction and clear queued
  prompts before replacing the session; the TUI discards queued stale events when the
  session id changes and resets streaming state; the serve `EventBroadcaster`
  deduplicates subscribers and `create_session`/`attach_session` unsubscribe the
  connection from the previous entry. Fixes new sessions showing old session output.
- Desktop GUI removed per user request (`crates/dipi-gui`, `dipi gui` subcommand,
  GUI-only WebSocket client code, Windows `dipi-gui.exe`, and GUI docs/packaging);
  TUI + Web UI remain.

- TUI session controls: removed the "Resumed session …" info entries after `/resume`
  and sidebar session switches (resumed history is shown directly). Added keyboard
  shortcuts `Ctrl+R` (pre-fill `/name ` to rename the session), `Ctrl+P` (cycle model),
  and `Shift+Tab` (cycle thinking level) alongside the existing `/name`, `/model`,
  `/thinking` commands; `/help` lists the new shortcuts.

- TUI shell-only + systemd user daemon: interactive `dipi` now only connects to an
  existing `dipi serve` Unix socket (no auto-spawn, no embedded fallback) and exits
  clearly when unavailable. Added `packaging/dipi-serve.service` (`ExecStart=%h/.me/bin/dipi
  serve --socket %t/dipi/serve.sock`, UDS only, no `--http`/TCP). Rebuilt release binary.

- Memory tuning: `dipi-serve.service` now sets `MALLOC_ARENA_MAX=2`,
  `MALLOC_TRIM_THRESHOLD_=1048576`, and `MALLOC_MMAP_THRESHOLD_=1048576` (isolated
  6-prompt replay on a copied 628K session: ~45.5 MB default -> ~29.4 MB; arena max 1
  ~24 MB). Fixed `SessionHub::create_session` race with a Tokio create lock so
  concurrent clients opening the same session file cannot create duplicate live
  AgentSession entries (observed duplicate entry had doubled session memory). Added
  `packaging/dipi-serve.service` updates.

## Deferred / blocked

- No unresolved environment blockers. Extension system, OAuth flows, codemode/
  `tool_search`, full rg/fd parity, image resizing, and richer TUI markdown (images,
  LaTeX, code syntax highlighting) remain out of scope or future work (`TODO.md` /
  `DECISIONS.md`). Current deferred items are tracked in `TODO_20261228.md`.

## Completed change log

- [completed] TUI resizable vertical dividers: both vertical `│` lines (left sidebar separator and
  right main-content border) are now mouse-draggable to resize the sidebar and the
  right reserve (SGR mouse press/drag/release, prioritized over text selection when
  pressing on a divider). Widths clamp to sidebar 8–60 cols and right reserve 1–32
  cols (including its border) while keeping the main pane usable; the layout is saved
  atomically to `<agent_dir>/tui-layout.json` (`DIPI_AGENT_DIR` or
  `~/.dipi`) on mouse release and loaded on the next launch. Transcript wrapping,
  editor width, autocomplete overlay, divider hit-testing, wheel pane routing, and
  mouse selection bounds all use the resized layout. Unit tests cover default layout,
  divider hit-testing, clamping, selection bounds, and prefs save/load roundtrip.

- [completed] Fixed misleading `✎ 0 files modified` summaries: phases with only assistant text
  (no thinking/tool/command/MCP process) no longer emit an empty fold summary in TUI or
  Web UI even when they carry token usage; modified-file counts therefore appear only
  on the real process phase where successful `write`/`edit` calls ran. Path counting
  now lexically normalizes `.`/`..`/duplicate/backslash separators before dedupe.
  Verified with unit tests and a live PTY + mock LLM `write`/`edit` run against
  `dipi serve` (shows `✎ 1 file modified`, including resumed history; no spurious
  `0 files modified` block after the final assistant text).

- [completed] TUI scroll follow / jump-to-bottom: scrolling up with PgUp, mouse wheel, or a
  drag-less scroll interaction now pins the viewport to its absolute transcript line
  (`follow_bottom=false`), so new streamed output grows below without shifting the
  visible rows; scrolling back to the bottom resumes follow. Added `Ctrl+G` /
  `Ctrl+End` to jump to the latest output, plus a clickable `↓ Bottom (Ctrl+G)` footer
  button shown only while scrolled up (the footer remains stable otherwise). Sending a
  prompt, new session, resume, and `/clear` also reset follow to the bottom. Unit tests
  cover pinned-viewport arithmetic and key parsing; PTY smoke with a long mock reply
  verified PageUp pins the view and shows the footer button, and Ctrl+G returns to the
  bottom/clears the button.

- [completed] Smart automatic context compaction: added `compaction.thresholdPercent` (default
  90%, per-model override supported) and `should_auto_compact`, triggering before the
  next model request when projected context reaches the configured percentage or the
  existing reserve safety margin, whichever comes first. Automatic compaction keeps
  recent context (`keepRecentTokens`) and carries read/modified file operations into
  the checkpoint. Manual `/compact` remains unchanged (always runs with
  `force_if_empty=true` and ignores the auto threshold). Also fixed
  `set_auto_compaction(true)` being blocked by the initial settings flag: the runtime
  atomic now fully controls auto compaction. Unit tests cover threshold/reserve math;
  RPC integration test with mock LLM verifies threshold auto compaction, summary +
  final reply requests, compaction checkpoint injected into context, and manual
  `/compact` still issuing its own summary request.

- [completed] Model-initiated question/choice popups: added the built-in `ask_user` tool (included
  in default tools, with question + optional options schema and guidance) and
  `AgentSession` interaction loop (`QuestionAsked`/`QuestionAnswered` events,
  `LiveState.question`, `answer_question` RPC, abort/cancel handling). The TUI renders a
  centered selectable popup over the transcript with Up/Down, Enter, Esc cancel,
  typing/custom answer mode, and mouse row clicks; the custom `✎ Other (type your own
  answer)` row is always present last. The Web UI adds a matching modal with option
  buttons, always-present custom answer input, send/cancel, and Esc handling. Added
  unit test for modal rows/custom input/narrow width, RPC integration test for
  ask_user → question_asked → live snapshot → answer_question → model receives answer,
  and PTY smoke against mock LLM selecting both an option and a typed custom answer.

- [completed] All command/MCP calls and outputs fold by default regardless of length: TUI phase
  expansion now verified with a short one-line `echo hi` command to show the
  per-call `▸ ✓ bash(...) · 1 line output` summary and keep short output hidden until
  clicked/Ctrl+O-expanded (no length threshold). Web UI gained the matching per-call
  `<details class="tool-fold">` folding for `bash`/`powershell`/MCP tool entries and
  results (including historical paired results), default collapsed with remembered
  open state, status/icon/duration/output-line summary, compact args, and wrapped
  expanded call/output body. Unit test covers TUI short-command fold/expand and the
  serve integration test asserts the Web UI contains `tool-fold`; PTY smoke verified
  the live short command remains folded when the phase is expanded.

- [completed] Compaction responsiveness + context header fix:
  - `run_compaction_internal` no longer holds the session mutex across the
    summarization HTTP call: it prepares under lock, runs `generate_summary` without
    the lock, then reacquires to verify the session id and `finalize_compaction`. This
    keeps `get_session_stats`/`get_state`/messages responsive while auto or manual
    compaction is waiting on the model.
  - Server UDS/WebSocket `ConnHandler` handles `compact` in a spawned task so the
    connection continues reading other RPCs (state/stats/answer/prompt) during the slow
    summarization request; TUI `/compact` now fires the RPC in the background and
    relies on `CompactionStart`/`CompactionEnd` events instead of awaiting in the event
    loop. No more frozen TUI while compacting.
  - Fixed header context usage staying stale after compaction: `estimate_context_tokens`
    now ignores assistant usage recorded before the latest `CompactionSummary`
    timestamp, including kept recent assistants that appear after the summary in the
    projected context (their usage describes the pre-compaction context). Fresh
    post-compaction assistant usage is still used once available.
  - Added auto-compaction guard (`Compaction already in progress`), persistence of
    queued prompt start during manual compaction, and a `prepare_compaction` fallback
    that keeps the newest cut point instead of the oldest when total tokens are below
    `keepRecentTokens`, so auto-compaction can still summarize earlier turns instead
    of failing with "Nothing to compact".
  - Tests: core unit tests for stale-usage estimate (fresh and kept assistants), cut
    point fallback, threshold math; RPC integration test verifying `get_session_stats`
    responds in <900ms while a 1.2s summarization request is in flight; PTY smoke with
    a 1.5s delayed summary showed `Compaction started` immediately, accepted typed
    input during compaction, then showed `Compaction complete` and header context
    dropping from `ctx 39% 50k/128k` to `ctx 0% 21/128k`.

  - Also fixed an agent settle race exposed by the compaction tests: `is_streaming` is
    now cleared before emitting `AgentSettled`, so a client reacting to settle by
    immediately submitting the next prompt no longer intermittently gets
    "Agent is streaming". Answer-question RPC test now collects events returned by the
    answer command (concurrent server loop) and compaction latency test handles
    `agent_settled` arriving in the command's collected events.

- [completed] TUI mouse/input/prompt UX refinements:
  - Enabled SGR any-motion tracking (`1003`) and hover detection for dividers. Hovering
    a draggable vertical divider shows `↔` on that cell (plus `↔ Drag to resize width`
    in the header), and hovering the horizontal input separator shows `↕` at the pointer
    (plus `↕ Drag to resize input`). Hit zones are now border ±2 columns vertically
    (±1 row horizontally) while the visual line stays 1 column wide.
  - Removed the 32-column hard cap on the right reserve (default remains 32); users can
    drag it wider while layout clamps to preserve the 64-column main floor. Added a
    draggable horizontal separator above the prompt input to resize input height
    (`inputRows` persisted in `tui-state.json` alongside sidebar/right widths).
  - Input editor now auto-wraps by terminal display width (CJK-aware), auto-grows up to
    8 rows, maps cursor row/column correctly across wrapped visual rows, and keeps the
    dragged input height when overridden.
  - Transcript user prompts now render with a `>>> ` prefix inside a full-width light
    orange background box (`48;5;215`, dark bold text) with padding rows above/below,
    making each prompt a clear separator between chat turns.
  - Removed the default 100-turn cap: `Settings::max_turns()` now returns `Option<u32>`
    (None by default) and the agent loop only enforces an explicitly configured limit.
  - Tests: unit tests for wrapped editor layout/cursor mapping/CJK widths, expanded
    divider hit zones, unlimited right width clamping, input-height persistence,
    prompt box style/`>>>` prefix, and mouse-motion parsing. PTY smoke verified the
    prompt background escape, long input wrapping onto consecutive rows, hover hints
    and glyphs, horizontal/sidebar/right-border drag persistence (right width 61 > 32),
    and drag using the expanded ±2 hit zone.

- [completed] Serve memory usage investigation and fixes:
  - Found no unbounded event/subscriber leak, but real growth sources: (1) `SessionHub.entries`
    retained every idle/unattached session ever opened (each carrying its session JSONL
    entries, resources, model registry, and MCP manager); (2) frequent
    `get_session_stats`/auto-compaction checks built full cloned projections
    (`SessionEntry` clones + `normalize_message_value` + `AgentMessage` parsing) for every
    message on every refresh; (3) `SessionManager::open` loaded the whole JSONL file string
    and then cloned every parsed `Value` into entries; (4) dead connection subscribers were
    only lazily removed on the next event; (5) glibc retained freed high-water heap pages.
    The live serve also had a 12.6 MB / 1983-message session loaded, which is expected to
    hold substantial memory while active.
  - Added idle live-session eviction (`SessionHub::prune_inactive`): sessions with no active
    subscribers and no streaming/compaction are dropped after `DIPI_IDLE_SESSION_TTL_SECS`
    (default 120s), swept every `DIPI_PRUNE_INTERVAL_MS` (default 30s); persisted session
    files reload on later switch. `ConnHandler` now unsubscribes on drop, broadcaster tracks
    active subscribers/last activity, and pruning/AgentSettled/CompactionEnd call
    `malloc_trim(0)` on glibc.
  - Optimized hot paths: reference-based path/context projection (no full `SessionEntry`
    clones), reference-based entry edits map, conditional message normalization (avoid
    double clone), streaming JSONL loader + owned entry conversion (no duplicate `Value`
    tree), and `estimate_context_tokens_fast`/role-based `compute_stats` avoiding full
    message parsing for header stats and auto-compaction checks. `append_raw` no longer
    clones all entry IDs into a `HashSet` on every append.
  - Tests: unit test asserts fast context estimate equals full message projection before and
    after compaction; broadcaster active-subscriber/idle tests; serve integration test with
    shortened TTL verifies idle session is pruned while attached session remains. Manual
    temp-serve test loading the 0.93 MB large-session fixture held stable RSS across 20
    stats calls and dropped from 24 MB to 13 MB after pruning the detached session
    (baseline no-session serve 7 MB). Production service was not restarted.

- [completed] Unified TUI indentation hierarchy: all top-level markers now align at column 0 with
  content text at column 4 matching the `>>> ` prompt text column: assistant `●` (via
  markdown base), thinking `◌`, phase summary arrows `▸/▾`, activity/error/info markers
  (display-width-aware for wide emoji), and tool fold summaries (`▸ ✓ name` arrow 0,
  icon 2, name 4). Command/tool call details use `  ⌘ name(...)` / `  ↳ name result:`
  (icon/marker 2, name 4); command/MCP output bars now sit at column 6 with body text at
  column 8 (`      │ output`), visually deeper than the command call, with `      └ `
  overflow prefix. Updated unit tests and PTY layout smoke.

- [completed] Nested command/MCP fold indentation refinement: nested command/MCP fold rows are now
  indented by one full step so `    ▸   ✓ name(...)` aligns the nested fold arrow at
  column 4 with the outer phase summary `✎` icon and uses the same arrow→icon offset
  (status icon column 8, tool name column 10). Expanded call/result lines use
  `        ⌘ name(...)` / `        ↳ name result:` (icon column 8, name column 10), and
  command/MCP output bars move to column 12 with body text at column 14
  (`            │ output`), preserving the slightly-deeper-than-command relationship.
  Unit tests and PTY layout smoke updated and passing.

- [completed] TUI fold marker/click-zone refinement: outer phase fold arrows `▸/▾` and thinking `◌`
  now sit at column 2 with one space before the unchanged column-4 content, moving them
  closer to text and outside the left-divider hit zone. Vertical divider hit zones are
  now asymmetric: the left divider is hittable on the border + two sidebar columns, the
  right divider on the border + two right-panel columns; main-content columns adjacent
  to either border never start a divider drag. Verified by updated unit tests and PTY
  click smoke (clicking the phase arrow toggles details without writing layout prefs).

- [completed] Per-thinking-block folds inside expanded phases: each thinking block now has its own
  nested fold summary matching command/MCP hierarchy (`    ▸   ◌ Thinking…` while
  streaming, `    ▸   ◌ Thinking` when complete) and is collapsed by default even when
  the overall process fold or `Ctrl+O` expands details. Stable per-block keys preserve
  expanded state across streaming updates; clicking the summary toggles it; expanded
  bodies render with nested output indentation (`            │ ...`, bar col 12, text col
  14). The phase-level `◌ Thinking…` status is suppressed only while the live thinking
  summary row is visible to avoid duplicate labels, and remains for collapsed phases.
  Web UI left unchanged as requested. Tests cover live/done labels, default folding,
  stable-key expansion, blank spacing and timeline order; PTY smoke with delayed
  streaming verified live `Thinking…` folded, completion transition to `Thinking`, and
  click-to-expand showing the thought body.

- [completed] TUI process details layout/copy refinement: outer fold arrows and thinking summaries
  use the process-detail columns (fold arrow 2, icon 4, name/label 6); thinking summary
  is `  ▸ ◌ Thinking…`/`  ▸ ◌ Thinking`. Expanded thinking and tool/command/MCP output
  bodies are now plain 8-space-indented text with no `│` UI bar. Expanded command/MCP
  folds omit the redundant summary row and show `    ⌘ bash(...)` / `    ◎ mcp(...)`,
  `    ↳ bash result:`, and output directly (click call/result header to collapse);
  collapsed rows keep the truncated preview and output line count. Mouse selection copy
  now records per-rendered-line `copy_prefix_width` and strips UI indentation/bar/prefix
  for thinking and output rows while preserving content indentation. Added unit tests
  for expanded summary hiding and clean copy extraction; PTY smoke verified layout and
  OSC52 copy producing exactly `THINK_LINE_1\nTHINK_LINE_2` and
  `OUT_LINE_1\nOUT_LINE_2` without UI prefixes.

- [completed] Fixed child vs outer fold indentation: README/AGENTS docs were stale/inconsistent
  (README had duplicate old indentation bullets and old `│` output description); cleaned
  both. Outer phase fold keeps arrow col 2 / `✎` col 4 / text col 6; child thinking and
  command/MCP fold rows now indent one step deeper (`    ▸ ◌ Thinking`,
  `    ▸ ✓ bash`, arrow col 4 / icon col 6 / label col 8). Expanded call/result headers
  use icon col 6 + name col 8 (`      ⌘ bash(...)`, `      ↳ bash result:`); bodies are
  plain col-10 text with no bars. Tests updated and PTY layout/copy smoke re-run.

- [completed] Documentation/rule sync rule recorded in both `../AGENTS.md` (dipi-work canonical rules)
  and `AGENTS.md`: every change must update affected docs (`README.md`, `PROGRESS.md`,
  `SUMMARY.md`, `DECISIONS.md`, `AGENTS.md`) in the same commit, remove stale/duplicate
  sections, and verify examples match implemented behavior.

- [completed] Command/MCP generation/running/done states unified: streaming synthetic tool calls
  for bash/powershell/MCP are now folded by default as
  `    ▸ ⌘ bash({partial args}) [generating]` instead of rendering an unfolded synthetic
  call; they share a stable hash fold key with the subsequent running/done `Entry::Tool`
  so click-expanded state survives transitions. Expanded command/MCP blocks now keep a
  compact header row instead of dropping it: `    ▾ ✓ bash [done (82ms)]`,
  `    ▾ ⌘ bash [running]`, `    ▾ ⌘ bash [generating]`, followed by call/result headers
  and plain 10-space output; clicking header/call/result toggles collapse. Added unit
  test covering generating folded-by-default, stable key across generating→running→done,
  expanded headers and collapsed preview; PTY layout/copy smoke re-run.

- [completed] TUI session sidebar improvements: sessions now use two-row item slots with a blank
  row between items and a blank separator after `+ New session`; each row shows
  `●`/`○` current marker, appends `[streaming]` from live session state, and appends a
  `•` unread marker. TUI polls `list_live_sessions` every 800ms; `list_sessions`
  (embedded modes and serve) reports `streaming`, merging live hub state and appending
  live sessions missing from disk; `/sessions` prints `[streaming]`/`[unread]` tags.
  Unread is per-TUI: initial load is read, non-current sessions become unread on message
  count growth or streaming completion, and switching clears unread. Unit tests cover
  row formatting/width/aliases, unread transitions, and server integration verifies
  `list_sessions` streaming true→false around a slow mock stream.
- [completed] Restored the phase activity footer `◌ Thinking…` while an expanded live thinking
  child row also shows `Thinking…` (removed the duplicate suppression). Added/updated
  unit tests asserting both indicators are present.
- [completed] `Ctrl+O` now toggles only currently visible fold blocks (outer + visible child
  thinking/command/MCP folds) via per-block overrides, leaving off-screen folds and
  their state untouched. Extracted `toggle_visible_fold_overrides` and added unit test
  covering visible scoping, mixed states, and untouched off-screen overrides.
- [completed] Expanded fold sticky-title logic now pins only while the fold's summary/details
  content still intersects the viewport (`content_end` excludes later phase assistant
  text); once the content bottom scrolls above the viewport the old title unpins.
  Updated unit test verifies pin before the end and no pin at `content_end`.

- [completed] Fixed prompt input being shared across sessions: each session now stores its own
  `SessionInputDraft` (editor lines/cursor + pending images/text files). Switching via
  sidebar, `/resume`, Ctrl+N, or `/new` saves the departing session draft before the
  session changes and restores the target draft afterward; new sessions start with an
  empty editor/attachments. Restoring resets editor history navigation state without
  discarding global prompt history. Added unit test for editor state restore and PTY
  smoke verifying A/B drafts stay isolated across new-session and sidebar switches.

- [completed] Child-fold sticky headers: expanded child thinking/command/MCP fold headers now pin
  below a pinned outer phase summary (with blank padding, clickable hit rows) while
  their own summary/body still intersects the viewport, and unpin once their content
  bottom scrolls above it (`ChildFoldInfo` records kind/key/summary/content ranges).
  Added layout tests for pinned child command + thinking headers and existing outer
  bounds; PTY smoke verifies stacked sticky rendering.
- [completed] Tool/command/thinking status visuals: unified historical `ToolResult` command/MCP
  icons with live status icons (`✓` green done, `✗` light red error, `⊘` light orange
  cancelled); error expanded call text/result/output use light red, done call text uses
  green, cancelled status/thinking label (`Thinking [cancelled]`) and expanded command
  text/body use light orange. The TUI detects aborted/cancelled tool results
  (`Operation aborted` / `Command aborted` / `cancelled`) and normalizes live status to
  `cancelled`; `/help` and status labels updated.
- [completed] Ellipsis spacing: all TUI-generated ellipses now have one space before `…` when
  preceded by text (activity labels like `Thinking …`, truncated previews from
  `truncate_chars`, status messages, Web UI labels/truncateText); leading ellipsis
  strings (`… N more lines`) unchanged. Updated unit tests for truncation/status labels.

- [completed] Removed the browser Web UI per user request: deleted `crates/dipi-cli/src/web_ui.html`
  and its `/`/`/index.html` HTML response; kept the server-side HTTP/WebSocket
  interface intact (`serve --http`/`--listen`, `--token`/`DIPI_SERVE_TOKEN`/socket
  token file, `web/http` request parsing, `/health`, RFC6455 `/ws`, token auth) for
  future remote TUI/protocol clients. Startup now prints the HTTP/WebSocket health URL
  rather than a Web UI URL. Integration test keeps `/health`, 401 `/ws`, WebSocket
  ping, UDS/shared session checks and asserts `/` returns 404. Docs (`README.md`,
  `AGENTS.md`, `../AGENTS.md`, `PARITY.md`, `TODO.md`, `DECISIONS.md`, `SUMMARY.md`)
  now state Web UI page removal with HTTP/WebSocket transport retained and TUI-only
  interactive scope.

- [completed] TUI session sidebar spacing/click targets: added a blank row above `+ New session`
  (matching the blank separator between sessions), placing `+ New session` on sidebar
  line 2 and sessions starting at line 4. Made each session's whole two-row slot
  clickable (title row + following blank separator row) via
  `sidebar_session_hit_rows`, doubling the vertical selection target without overlap.
  Added helper/constants unit assertions and PTY verification.

- [completed] Thinking first-line dot: expanded thinking rows now render with
  `NESTED_THINKING_PREFIX = "      · "` only on the first rendered line, aligned with
  the child fold icon column (`◌`, column 6); thinking text aligns with the
  `Thinking`/`bash` label column (column 8). Continuation/wrapped rows use
  `NESTED_THINKING_CONTINUATION = "        "` (8 spaces) with no extra dot; cancelled
  thinking keeps the same dot/body in light orange. Command/MCP output lines stay plain
  10-space text. Copy-prefix width for thinking is 8 columns on every body row and
  strips the dot/indent while preserving content indentation. Added first-line-only dot
  and wrapped-continuation assertions plus PTY copy smoke; updated docs.

- [completed] Session sidebar streaming/unread refinement: replaced `[streaming]` text with the
  shared animated header spinner (`⠋/⠙/⠹/⠸`); main loop ticks the spinner when any
  listed session is streaming. Unread `•` now appears only when a non-current session
  ends streaming (turn completion) or grows while idle; mid-stream message-count growth
  and thinking→tool→waiting transitions no longer mark unread prematurely.
- [completed] Fixed duplicate activity status after session switch: `load_history` only restores a
  persisted `StopReason::ToolUse` assistant as streaming when unfinished tool calls
  remain, and the trailing `Waiting for model …` placeholder is suppressed while the
  latest assistant is already streaming. This prevents `Calling command …` +
  `Waiting for model …` appearing together after switching sessions. Added unit tests
  for unfinished-tool detection, completed-turn waiting-only status, and overlapping
  streaming-tool status; docs updated.

- [completed] Session sidebar hover feedback: mouse motion over either clickable row of a session
  slot (title row or following blank separator row) now highlights that session row
  with a subtle gray background (`48;5;238`), combined with reverse for current and bold
  for unread. Hover state is tracked separately from divider hover so the resize-zone
  columns do not falsely highlight sessions, and moving away restores the normal style.
  Added style helper/tests and PTY raw-frame hover verification.

- [completed] Activity status scanner parity with opencode: activity status labels (`Waiting for
  model`, `Thinking`, `Generating response`, `Calling/Executing command/MCP/edit/tool`)
  now drop trailing ` …` and render an 8-cell Knight Rider indicator (`■` active /
  `⬝` inactive, no spaces) dynamically via `RenderedLine::activity_indicator` and
  `to_ansi_with_frame`. Ported opencode's bidirectional scanner state: 8 forward
  positions, 9-frame right hold, 7 backward positions, 30-frame left hold (54 frames),
  40ms frame timing, 6-step warm amber trail and dim inactive-dot fade. Refactored the
  main loop to advance `animation_frame` on a 40ms clock while header/sidebar spinners
  keep using `animation_frame / 2` (80ms), including under frequent events. Added
  scanner/ANSI unit tests and PTY smoke verifying 8 cells, changing patterns/colors and
  no activity ellipsis; docs updated.

- [completed] Activity status indentation: shifted footer/activity icon from column 0 to column 2
  and the status label from column 4 to column 6 via `activity_status_marker()`,
  preserving the 3-cell gap after a 1-column icon (and 2 cells after a 2-column icon)
  while giving clear separation from the left sidebar border. Updated waiting/thinking
  alignment tests, scanner test and docs.

- [completed] Sidebar status icon alignment: streaming spinner (`⠋/⠙/⠹/⠸`) and unread `•` are now
  right-aligned inside the sidebar session row instead of appended after the session
  title. `sidebar_session_text` reserves 2 trailing columns before the divider
  (adaptive 1/0 for narrow widths), keeps at least `SIDEBAR_FLAG_GAP=1` space between
  title and status group, and right-aligns the combined `⠋ •` group; long titles
  truncate with the existing ` …` rule so icons stay fixed near the right edge.
  Updated sidebar marker unit tests (full-width, short/long titles, streaming-only,
  unread-only, narrow width) and docs.

- [completed] Activity status marker spacing correction: `activity_status_marker()` now renders two
  leading spaces + icon + exactly one standard space (`  ◌ Thinking`, `  ⏳ Waiting for
  model`) instead of padding labels to column 6. This keeps the icon inset from the
  sidebar border while eliminating the oversized 3-space gap to the label; updated
  column assertions, PTY display check and docs.

- [completed] Client-local persisted unread state: added `TuiState` / `TuiSessionState`
  stored at `<agent_dir>/tui-state.json` (version 1, `sessions` keyed by
  `id:`/`path:` with `seenMessages` + `unread`), atomic temp-file/rename persistence,
  startup seeding via `sidebar_maps_from_state`, and sync through
  `sync_tui_state_with_sessions` on sidebar refresh/live poll. Current sessions advance
  `seenMessages` and clear unread; non-current sessions preserve their cursor and mirror
  the in-memory unread transition (including streaming-finished-after-restart and
  message growth while closed). Missing entries baseline as read, stale entries prune,
  no serve/session-metadata changes. Added state file roundtrip/default and restart
  restoration unit tests; docs updated.

- [completed] `/delete` current session workflow: added `DeleteConfirmModal` with safe default
  `Cancel`, arrows/Tab/mouse selection, Enter activation, Esc/Ctrl+C/n cancel, y direct
  confirm, plus modal row/hit rendering and `pending_delete_session` main-loop handling.
  `/delete` with no argument now opens this confirmation; `/delete <n|id|path>` remains
  direct. On confirm: abort if streaming, refresh newest-first sessions, switch to the
  most recent non-current session (or create a fresh `new_session` when none remain),
  remove the old draft, load history, then delete the old path via `delete_session`;
  old events are discarded and sidebar/TUI read state prune the deleted entry. Added
  unit tests for most-recent fallback and modal rows/default selection; PTY smoke
  covers cancel, confirm deletion + auto-switch to recent B, state/file pruning, explicit
  no-other-session new-session path, and y shortcut; docs updated.

- [completed] Header/sidebar streaming visuals: removed the header's `<spinner> streaming/idle`
  segment entirely (header now starts `dipi <version> | ...`; sidebar session rows are
  the canonical streaming status display). Kept the sidebar Braille spinner glyphs
  (`⠋/⠙/⠹/⠸`) and 80ms rotation unchanged, but colored only the spinner via
  `styled_sidebar_session_text` with the footer scanner's active warm amber
  (`ACTIVITY_TRAIL_STYLES[0]`, `38;5;226`), preserving row style/padding/width.
  Added unit test for spinner color override/plain width/IDLE no-color and docs sync.

- [completed] Steer/queue input support: added `PromptDelivery` (`Normal`/`Steer`/`Queue`) and
  `prompt_request_payload`; `Enter` while streaming sends
  `streamingBehavior: "steer"` (guides after current assistant/tool turn), `Alt+Enter`
  queues with `streamingBehavior: "followUp"` (wire-compatible dipi name), and idle both
  submit normally. `ESC CR/LF` now parses as `Key::AltEnter`; TUI wording renames
  follow-up to `queue` (`Pending: N steer · M queue` status, streaming footer
  `Enter steer · Alt+Enter queue`, updated `/help`), clearing pending status when queues
  empty. Added unit tests for delivery/payload mapping and updated footer test; PTY
  smoke verifies Enter steer, Alt+Enter queue, pending status, steer-before-queue
  delivery order, and idle Alt+Enter submit; docs updated.

- [completed] Sidebar current-row spinner color fix: reverse-video current session rows turned
  `38;5;226` into a yellow background with dark dots because SGR reverse swaps
  foreground/background. `sidebar_spinner_style()` now uses the footer trail amber
  `48;5;172` for `REVERSE` / `SIDEBAR_CURRENT_HOVER_STYLE` rows (so after reverse it
  renders amber dots on the row background), while non-reversed rows keep
  `38;5;226`. Added current/hovered-current assertions; docs updated.

- [completed] Thinking-copy paragraph integrity: `RenderedLine` now tracks `copy_join_previous`;
  `render_thinking_lines` marks only terminal soft-wrap continuation rows within the
  same source line, and `extract_selected_text_with_metadata` joins those rows without
  newlines while preserving source newlines/blank paragraph breaks. Added per-row
  `copy_content_ends` (from exact rendered content width) to exclude frame padding while
  preserving real trailing spaces at soft-wrap boundaries; normal rows keep
  `trim_end` behavior. Added unit tests for render metadata and mixed join/paragraph
  extraction; PTY smoke selects a wrapped two-paragraph thinking block and verifies
  OSC 52 copies exact original text; docs updated.

- [completed] Static rustls release build: replaced reqwest `native-tls` (system/vendored
  OpenSSL) with `rustls-no-provider` + `rustls 0.23` (`ring`, `std`, `tls12`,
  `logging`), following the sibling `mcp-gateway` setup. `dipi-ai` exposes
  `install_crypto_provider()` (once via `Once`) and calls it before streaming,
  HTTP MCP transports, and CLI startup. Added `[profile.release]` `lto = "thin"`,
  `codegen-units = 1`, `strip = "symbols"`. Built
  `cargo build --release --target x86_64-unknown-linux-musl`: `dipi` is a 9.9 MB
  stripped `static-pie` ELF with `ldd` reporting "statically linked"; deployed to
  `~/.me/bin/dipi` and running as `systemctl --user dipi-serve.service` on the
  default UDS `/run/user/1000/dipi/serve.sock`.

- [completed] Summary zero-count omission: `ProcessStats::summary_text` now includes only
  nonzero categories in fixed order (files modified, commands, MCP requests, other
  tools, thinking blocks) plus `∑ tokens` always last. Phases with only thinking/text
  after an earlier write/edit phase no longer emit a misleading `✎ 0 files modified`
  row; an in-flight file tool call with no other stats still shows the 0-file
  placeholder until its result arrives. Updated affected streaming/restored summaries
  and added a multi-phase write+thinking regression test; docs synced.

- [completed] Default agent directory and encrypted model keys: changed dipi's default agent
  dir from `~/.dipi/agent` to `~/.dipi` in `config::default_agent_dir()` and all
  CLI/TUI/skills callers and docs. Configured machine `~/.dipi` with
  `opencode-go/deepseek-v4.1-flash` only in `models.json`/`settings.json` and
  `models.json` `apiKey` resolving `systemd-creds decrypt --user` from encrypted
  `~/.dipi/opencode-go.cred` (no plaintext key on disk); removed legacy `~/.dipi`
  plaintext config created earlier. Docs synced.

- [completed] Session cwd/resume/name fixes: session discovery (`list_sessions_in_dir`,
  `list_all_session_files`, `find_most_recent_session`, `resolve_session_path`,
  modes `list_sessions`, runtime lookup) now scans `<agent_dir>/sessions`
  recursively across all launch cwds; `/sessions` lists all sessions newest-first.
  New/empty sessions persist their JSONL header immediately (`SessionManager::create`
  and `new_session`), and interactive TUI startup without explicit session flags
  sends `resume` so reopening attaches the most recent session (including an unused
  empty one) from any cwd while explicit `/new`/RPC `new_session` still create fresh
  sessions. Unnamed empty sessions now show a creation-time title
  (`Session MM-DD HH:MM:SS`, from `sessionCreated`/`created`) instead of the first
  8 chars of the UUIDv7 id, which stayed identical across sessions created in the
  same ~65s window. Added core + TUI unit tests; docs synced; release deployed.

- [completed] Unattached interactive startup (scheme 2, no homepage): plain `dipi` TUI no longer
  creates or auto-resumes a session. Added `init_client {options,cwd}` handshake storing
  launch options/cwd on the serve connection while `entry=None`, plus pre-attach
  `list_sessions` (recursive across cwd dirs + live merge), `new_session` (defaults to
  launch cwd), and `switch_session` (opens existing session with persisted cwd).
  TUI keeps the existing layout/sidebar/header/editor/footer, renders a centered
  transcript title with `Ctrl+N` new session / `Ctrl+R` resume latest / sidebar click
  hints, and ignores editor input while unattached; sidebar clicks, `+ New session`,
  `Ctrl+N`, `Ctrl+R`, quit, resize and scroll remain active. Added integration test
  for pre-attach protocol and TUI helper test; PTY smoke verified placeholder visible,
  typing ignored/does not create files, `Ctrl+N` creates a session in launch cwd, and
  `Ctrl+R` attaches an existing session without creating files. Docs synced.

- [completed] Sidebar top padding: added one blank row above the `Sessions` heading and shifted
  the `+ New session` line and session list/hit rows down by one row accordingly;
  updated layout tests and docs.

- [completed] Transcript scrollbar: reserved a 1-column gutter at the right edge of the main
  content area (transcript wraps at `main_w - 1`; editor/input/autocomplete widths
  unchanged) and render a vertical scrollbar whenever rendered transcript lines exceed
  the viewport. Dim `│` track plus proportional `█` thumb (minimum 1 row, bottom-aligned
  while following bottom), recolored bold cyan while hovered or dragged; hidden when
  content fits. Mouse press/drag on the thumb or track maps pointer rows to the
  transcript top using the pure `scrollbar_geometry` / `scrollbar_top_for_pointer`
  helpers, preserves a grab offset, clamps at both ends, resumes follow-bottom at the
  bottom, and shows the header hint `↕ Drag to scroll` without changing the footer.
  Main-pane text selection bounds now exclude the scrollbar gutter, and autocomplete
  overlay rows exclude scrollbar hit testing. Added unit tests for geometry, drag
  mapping, track cells, selection bounds, and transcript width; PTY smoke verified the
  rendered track/thumb at 120x40, hover active color, and dragging the thumb from the
  bottom to the top changes the visible transcript. Docs synced.

- [completed] Input-box footer with metadata and activity status: added a fixed footer row area
  below the editor (above the retained key-hints footer) using the bordered main-content
  width. Left group is `cwd | status`; right group is `model | thinking: <level> |
  context`, with flexible middle gap on a single line and a two-line fallback on narrow
  widths plus priority compression (model truncate -> compact `ctx 13%` -> compact
  thinking value -> leading-ellipsis cwd tail -> status label/scanner). Moved cwd,
  model, thinking, and context out of the header (header now keeps version, session
  name, attachments, transient/hover hints); model shows configured display `name`
  when distinct, otherwise falls back to `provider/model-id`. Activity status is
  real-icon + label + scanner, adds `💤 Idle` when settled, removes separate executing
  arrow states (running tools keep Calling labels), and stays visible while scrolling.
  Transcript viewport height now accounts for the input footer (scrollbar/selection/
  divider hit testing and input resize drag updated); global key-hints footer no longer
  carries status on the right. Added unit tests for model-label fallback, input-footer
  responsive rows/compression, icon+label statuses, and updated layout tests; PTY smoke
  verified wide idle and 120-col streaming layouts, header removal, line placement of
  both footers, and status persistence after PgUp scrolling. Docs synced. Follow-up polish in the same commit: added one
  permanent blank gap row below the input footer before the key-hints footer, symmetric
  1-cell left/right padding inside the bordered input footer (`main_w - 2` inner fit
  width), and the approved dark-band color scheme (`48;5;236` background; cwd
  `38;5;81`, active status `38;5;220`, Idle `38;5;109`, model `38;5;183`, thinking
  `38;5;215`, separators `38;5;60`, context `38;5;114`/`38;5;220`/`38;5;203` at
  <70%/70-89%/90%+). Updated layout height/scroll math for the gap row and added
  unit/PTY smoke assertions for padding, blank gap, and color sequences. Follow-up notification center in the
  same commit: header reduced to branding-only ` dipi <version>`; added a top-right
  floating overlay notification center (no layout effect, covers underlying content)
  with newest-first right-aligned gray pills, colored left/right rectangles, 1-space
  padding, 1 blank row between entries, and upward compaction on timeout. Converted
  copied notice (English `Copied selected content`, 3s), hover/drag hints, layout and
  status messages into deduped notifications with level colors/timeouts; removed the
  attachment summary note. Updated main loop wakeups for earliest notification expiry
  and added unit/PTY smoke tests (stacking, timeout reorder, hover removal, header
  branding, no attachments). Docs synced.

- [completed] Global queue delivery mode settings: added `steeringMode` and `followUpMode` to
  `Settings` (`settings.json`, camelCase) with `"one-at-a-time"` default and `"all"`
  support, validation diagnostics for invalid values (falling back to default), and
  `Settings::steering_mode()`/`follow_up_mode()` helpers. `AgentSession::new` now
  seeds its steering/follow-up modes from global settings for every session;
  runtime `set_steering_mode`/`set_follow_up_mode` RPCs remain as per-session
  overrides. Added core settings unit tests (defaults, global load, invalid
  diagnostic) and an RPC integration test checking `get_state` reflects configured
  modes. Docs synced.

- [completed] Pending steer/queue prompt strips with cancel: TUI renders pending steer/queue
  messages from QueueUpdate as compact full-width orange strips above the input
  separator (transcript viewport and scroll/divider/editor layout reserve their wrapped
  rows; newest append at bottom, max 5). Each strip has `steer `/`queue ` tag and a
  right-aligned clickable `[✕]` button; clicking calls new RPC `cancel_queue_item`
  (kind + text) backed by `AgentSession::cancel_queued` which removes one matching
  queued item and emits QueueUpdate. Submission cap rejects a 6th queued prompt with an
  error notification while preserving editor/attachments; old `Pending: N steer · M
  queue` notification removed; pending displays clear on session switches. Added TUI
  unit tests for merge ordering, max-5 rendering, wrapping/cancel hit geometry, and
  integration coverage for single-item cancellation; PTY smoke verified steer+queue
  strips, upward shift, and cancel button removal. Docs synced.

- [completed] UI polish batch (one commit): reduced horizontal input-separator hit zone to the
  exact separator row so copy selection on the first editor line and bottom pending
  prompt cancel button work; slowed sidebar streaming Braille spinner to 160ms per
  glyph (SIDEBAR_SPINNER_TICK_FRAMES=4 at 40ms); set INPUT_FOOTER_BOTTOM_GAP=0 so the
  input footer sits directly above key-hints footer; removed fold expand/collapse
  status notifications for mouse clicks and Ctrl+O while keeping state/events; changed
  input footer right group to `model | <level> | context` (no `thinking:` prefix).
  Updated layout/input-footer tests and docs.

- [completed] Input interactions: removed idle `Esc` draft clearing (Esc idle now no-op; streaming
  Esc abort and modal/autocomplete Esc unchanged; idle footer no longer shows
  `Esc abort`). Input editor mouse selection now uses clean copy metadata like thinking
  blocks (strips `> `/continuation prefixes and frame padding, preserves real trailing
  spaces, joins soft-wrapped visual rows without extra newline/space, preserves logical
  newlines) and selects full editor width; `Backspace`/`Delete` deletes the entire
  selected editor range. Added unit tests for clean editor copy/wrap metadata, wrapped
  and CJK editor selection mapping + range deletion, footer hints; PTY smoke verified
  wrapped copy exactness, batch delete, and Esc idle no-op. Docs synced.

- [completed] Input editor mouse cursor placement: plain click (no drag) on editor text now maps
  through rendered visual-row geometry to the clicked character boundary, including
  wrapped rows and CJK double-width cell boundaries; clicks on prefix map to slice
  start, padding to slice end, and outside-main clicks are ignored. Added unit test
  for ASCII/wrapped/CJK click mapping and extended PTY smoke to verify click insertion
  at the clicked position and prefix click at row start.

- [completed] Input footer spacing: raised the input footer slightly by restoring
  `INPUT_FOOTER_BOTTOM_GAP = 1` (one blank row between input footer and key-hints
  footer, reserved in input-block height); hardcoded, no new config. Docs synced and
  layout/input-footer tests rerun.

- [completed] Unified TUI state persistence: moved `TuiLayoutPrefs` into `TuiState.layout` in
  `<agent_dir>/tui-state.json` (same file as session unread/seen state); removed the
  separate write path for `tui-state.json`, added automatic migration that merges a
  valid legacy `tui-state.json` into existing state, saves atomically, and removes
  the legacy file (unified layout wins if both exist). Layout resize/exit saves now
  write unified state. Updated/added unit tests for layout roundtrip, unified JSON,
  backward-compatible missing `layout`, and legacy migration/removal.

- [completed] Request fault tolerance: fixed reqwest transport/send errors (`Request failed: error
  sending request for url (...)`) and stream/body read errors being treated as
  non-retryable and terminating the turn; they now carry explicit retryable flags and
  source-chain details, retry with configured exponential backoff + Retry-After, and
  survive the ProviderError -> AssistantMessage -> agent retry path. Extended retry
  classification (HTTP 408/409/425/429/5xx, timeouts, stream/EOF/JSON errors, generic
  network phrases); added compaction summarization retries (events + cancel-aware
  sleep); MCP HTTP body/SSE-read/JSON failures retry within its 3-attempt loop. Added
  unit tests for retry classification and integration regression test dropping the
  connection before headers then recovering on retry. Docs synced.

- [completed] Planning: added `docs/design_workspace_checkpoints.md` — requirements and design for
  phase-2 workspace checkpoints (workspace baseline snapshots, change scanning
  including bash side effects, unified diff, per-file/all Keep/Revert, persistent
  per-session content-addressed store, RPC commands, TUI `/changes` and diff/confirm
  modals, conflict detection, limits/ignore rules, tests, and acceptance criteria).
  Feature itself is not implemented yet; no runtime behavior changed.

- [completed] TUI file-edit fold blocks: `write` and `edit` tool calls/results now render as
  dedicated per-call collapsible child folds inside expanded phase details instead of
  remaining inline. Active/generating/running headers are `Write file <path> [writing]`
  and `Edit file <path> [editing]`; completed rows use `[done (duration)]` / historical
  `[done]`, `[error]`, and `[cancelled]` with the standard status icons/colors.
  Expanded rows keep the same header and reuse the existing streaming call/output/result
  content unchanged; stable per-call keys preserve expansion across state transitions.
  Added unit tests for generating/running/done/error/cancelled/historical file-edit
  folds and updated the phase-detail test for collapsed-by-default file-edit blocks.

- [completed] TUI hover hint removal: removed the Notification Center `Drag to ...` hover/drag
  hints for draggable dividers and transcript scrollbar (`↕ Drag to resize input`,
  `↔ Drag to resize width`, `↕ Drag to scroll`), dropped the now-unused Hover
  notification key and Hint notification level/style, and updated notification tests.
  Mouse hover/drag events, hit zones, drag resizing/scrollbar behavior, hover divider
  glyph arrows, and scrollbar highlight are unchanged. Docs synced.

- [completed] Sidebar streaming spinner full rotation: expanded the Braille animation from 4
  glyphs (`⠋⠙⠹⠸`) to the complete 10-glyph revolution
  (`⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏`) while keeping 160ms per glyph, so each revolution is a full circle.
  Added a unit test for the frame order/wrap and synced docs.

- [completed] Documentation constraint backfill audit: reviewed earlier implementation commits
  (including `199cd3c`, `e064d1a`, `43d2e17`, `da7c13a`, `65222a5`, `c5299ab`,
  `40dd4fb`, `65c284f`, `7c4a78e`, `3874489`, `0849a82`, `a1d6169`, `a833885`,
  `7c46495`, `15b9f1f`, `4e0ef58`, `bb6ab4a`, and TUI cleanup commits) and filled
  missing constraints in AGENTS/README/DECISIONS: provider header/timeout/thinking
  clamp and budgets; compaction defaults, trigger/summary limits, file-op checkpoint
  carry and concurrency; ask_user option/pending/answer validation and default tools;
  modified-path normalization and no-fold pure-text phase rule; tool truncation,
  shell/env/timeout and attachment limits; MCP naming/output/log/stdio limits; serve
  env minimums and HTTP/WS caps; TUI scroll follow/jump, layout breakpoints/body-row
  hit testing/state migration, title/unread rules, keybindings/autocomplete/slash
  aliases and paste timeout/size; complete RPC command inventory; and local test skip
  rule for the unavailable dipi fixture. No code behavior changed. Docs synced; README
  command inventory and stale hover/queue wording corrected.

- [completed] Cross-platform Linux/macOS/Windows TUI + serve and `tui.json` client config:
  - `dipi-cli` now always compiles `tui`, `server`, and `backend`; added
    `local_ipc` (Unix domain socket on Unix, deterministic Windows named pipe from the
    logical socket path/literal `\\.\pipe\...`), generic over `AsyncRead+AsyncWrite`
    for server connections and `RemoteSession::from_stream`.
  - Added `ws` minimal WebSocket client/server helpers (shared SHA1 accept, masked
    client frames, fragmentation/ping/close) and `--host`/`--token` TUI remote mode
    over `dipi serve --http` `/ws` with `Authorization: Bearer`, `ws://`/`wss://`/
    `http://`/`https://` URL parsing (bare defaults ws://:8765, path `/ws`), and
    `rustls` + platform certificate verification (ring provider; no new crates beyond
    existing lockfile graph).
  - Added `<agent_dir>/tui.json` (`autoStartServe` default true,
    `autoStartServeWithHost` default false, optional `host`/`token` with `$VAR`/
    `!command`; auto-created defaults, malformed warnings) and moved TUI state paths
    to the resolved `--agent-dir`. Default local TUI launch auto-starts a detached
    `dipi serve` when none listens and waits for readiness (Unix `setsid`; Windows
    detached/no-window); a configured remote host skips local spawn unless explicitly
    enabled. `settings.json` remains server/agent config; `tui-state.json` remains
    runtime state.
  - Windows TUI terminal layer uses Console VT modes (`ENABLE_VIRTUAL_TERMINAL_INPUT`/
    `PROCESSING`, output CP 65001, `ReadConsoleW` UTF-16+surrogates,
    `WaitForSingleObject`, buffer-info sizing) with identical ANSI rendering and
    mode/CP restoration. Windows `BashTool` picks Git Bash → pwsh/powershell → cmd;
    implemented Windows `PowerShellTool`; process-tree timeout/abort via `taskkill`;
    `CREATE_NO_WINDOW` for shell/MCP children; cross-platform home/tilde expansion
    (`HOME`/`USERPROFILE`/`HOMEDRIVE`+`HOMEPATH`, `~\\`), config `!command` via
    `cmd /C` on Windows, TUI cwd shortening/attach paths, and Windows atomic-rename
    fallback.
  - Tests: added `tui_config` unit tests, WebSocket URL/frame tests, integration test
    for remote-host WebSocket client (wrong-token rejection + successful session) and
    detached auto-start helper; refactored integration local connections to platform
    helper/generic streams; adapted Windows shell commands in tests. Verified
    `cargo fmt --check`, clippy (no warnings), Linux workspace tests, and
    `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu`
    (Windows release cross-build/PTY smoke noted in final report). Docs synced
    (`README`, `AGENTS`, `DECISIONS`, `PROGRESS`, `SUMMARY`, `PARITY`, `TODO`).

## 2027-01-01 Session control 审计整改（全部高/中/低问题）

- High：修复 Agent request ACL 将 requester 与 reply owner 混用（新增 `requester_session_id`，待处理配额/状态/取消按 requester 判定）；`session_create` 对 partial `options` 与 launch options 做 `deep_merge` 保留 tools/no-mcp 等启动字段；`ensure_system_message` 早失败也会重置/更新 `last_run`、`error_seq`/`abort_seq` 和 `active_origin`；运行结束与入队使用 dispatch/queue 锁关闭 settle/enqueue 竞态并将 pending limit 判定原子化；`session_delete` viewed-session 保护匹配 id 前缀语义；Windows ControlStore 通过 `OpenProcess`+`GetExitCodeProcess` 回收已退出进程遗留锁。
- Medium：`session_abort` 拆分精确 `turn`/`compaction` scope（compaction 保存/恢复原 abort slot，互不误取消）；已 ack 但未投递的 inbox 设置 `delivery_status:"acked"` 且投递前复查抑制自动投递；stored result `Value` 按 `maxStoredResultBytes` 有界化并设置 `truncated`/`fullRef`；ControlStore 增加 terminal 记录/去重账本 GC、紧凑 JSON 序列化、主快照损坏时备份快照回退并隔离损坏文件；Hub control loop 改持 `Weak<HubInner>` 允许 Hub drop 后退出；TUI 生产调用全部改为显式 v2 命令并删除 `tui_v2_command` 旧名映射。
- Low/边界：`revision_changed` 同时响应 `sinceRevision` 与 `sinceMessageCount` 基线（任一超出即满足，并在 control 注册/等待与 engine watch 两路径一致）；非 live `session_delete` 解析 session 头 id 并清理 ControlStore 的 requests/groups/watches/inbox（含按文件匹配）；TUI reconnect 只 open 一次并用返回的 sessionId 订阅；`session_queue clear` 返回有界 cleared item 对象；`PromptOrigin.sourceToolCallId` 由工具调用 id 填充（send/request/ask）；live `session_list` 增加 `lastAssistantTextPreview`；client create 订阅失败时删除孤儿 session；User inbox list 过滤语义澄清并测试；`session_ask` 内部 request 标记 ephemeral，崩溃恢复直接取消不重派发。
- 额外发现并修复：RPC envelope 的 `id` 与 `session_queue action=cancel` 的参数 `id` 冲突导致 transport 层总是覆盖队列项 id；线上字段改为 `queueId`（工具兼容 `queueId`/`id`，TUI 改传 `queueId`）。
- 回归覆盖补充：request/queue/watch cancel、显式 reply 重复/已终结边界、watch continue/quorum、policy `enabled:false`/allowedTargets/pending request quota、cycle/depth/callback-hops、queued request 重启恢复、`pending_delivery` 自动重试、ephemeral ask 恢复取消、TUI 显式 v2 命令/reconnect 单次 open、非 live 删除清理、queue clear 有界 items、sinceMessageCount、sourceToolCallId、live preview、User inbox filter、ControlStore GC/备份回退/Windows 锁。
- 文档同步：README、AGENTS、docs/design_session_communication.md、DECISIONS、PROGRESS、SUMMARY、TODO。
- 验证：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets`（零警告）、`cargo test --workspace`（全部通过）、`scripts/check_legacy_brand.sh`、Windows GNU `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` 与 `cargo build --release --target x86_64-pc-windows-gnu`、musl `cargo build --release --target x86_64-unknown-linux-musl` 全部通过；`~/.me/bin/dipi`（0.1.0）已部署并重启 `dipi-serve.service`（active）。

## 2027-01-01 全仓审计整改

- 修复 OpenAI 兼容 provider 流式 SSE `error` 事件被当成成功部分回复的问题：`consume_sse` 返回错误时始终返回错误（优先保留显式 SSE error），不再落入正常收尾逻辑；补充本地 mock SSE 单测“先文本后 error 事件”。
- 修复自动压缩后同一轮下一次请求丢失 system prompt：压缩 checkpoint 保留当前 `systemMessage`（`append_compaction`/`retain_none` 携带），使压缩后 context 仍包含系统提示；补充 `finalize_compaction` 单测。
- 修复空/未闭合 frontmatter 导致 `extract_frontmatter` 切片越界 panic 的问题：改为按行查找首尾 `---`，空 frontmatter 返回空 YAML，未闭合回退为无 frontmatter；补充 skills 单测。
- 修复会话持久化失败被 `let _ =` 忽略的问题：初始/排队 prompt 写入失败会中止本轮并以 error assistant 展示，不再继续请求模型；assistant/tool 结果写入失败设置 `result.error` 并停止后续回合，`run_bash` 返回 `persistError` 并发出错误事件；补充只读/目录冲突失败路径单测。
- 修复 `edit` 模糊匹配整文件重写问题：仅在匹配到的原始 char 区间内替换（带归一化偏移映射），不再 trim/替换未编辑区域的空白和智能标点，精确匹配查重不再被模糊归一化误判；补充保持无关内容/模糊唯一匹配单测。
- 修复会话和临时输出文件默认 world-readable 的问题：新增共享 `ensure_private_dir`（0700）/`write_private_file`/`append_private_line`（0600）；session JSONL 目录/文件、bash live 与 full output、MCP full output 均使用 owner-only 权限；补充 Unix 权限单测。
- 修复 `--tools` MCP 选择逻辑：删除 `!starts_with("mcp__") || false || match` 的错误谓词；仅 MCP `+`/`-` 修饰符作用于 MCP（`-mcp__foo__*` 只移除匹配项），普通列表中的 `mcp__*` 作为 MCP 子集选择，非 MCP 工具不再影响 MCP 工具集；补充组合选择/排除单测。
- 修复 HTTP 监听无超时/无连接上限的资源耗尽风险：`handle_http_connection` 对请求头/登录 body 读取使用超时，accept 循环使用 `MAX_HTTP_CONNECTIONS` semaphore 拒绝超限连接；补充慢请求超时关闭单测。
- 修复 provider/MCP 响应体读取绕过 timeout/取消的问题：新增 `read_response_bytes`/`read_response_text`（timeout + `CancelToken` select），所有 provider 非 SSE 回退和 HTTP 错误体读取使用它；MCP HTTP 的 404/错误/成功 body 读取受 timeout 约束；补充慢响应体超时/取消单测。
- 修复文件读取路径无界内存问题：`read` 改为流式按行读取（首行/行/字节截断语义保留、图片读取前检查 10MB 上限）；`grep` 按行流式扫描并保留 context 输出（单行最多 1MB）；CLI `@file` 复用 `load_attachment` 的 10MB 图片/512KiB 文本/二进制限制；补充大文件 offset/grep 与文件参数限制单测。
- 优化 session 扫描：`parse_session_info` 改为逐行流式读取并删除未使用的 `all_messages`；`resolve_session_path` 先用只读首行的 `parse_session_header` 过滤 ID 匹配，仅对命中项解析完整信息，避免一次查找解析全部会话历史；补充前缀解析单测。
- 修复 `shutdown` 强制 `std::process::exit(0)` 导致在途会话写入丢失的问题：`shutdown` 只取消 hub token，`run_serve` accept 循环响应 token 并先清理队列/abort 活跃 turn/compaction、最多等待 5s 落定，再释放 store lock、删除 socket 并正常返回；移除 `ConnHandler` 无用 socket 字段；补充 helper 单测。
- 修复 TUI `stats`/`files`/`commands` 异步响应跨会话覆盖问题：请求 tag context 记录发起 sessionId，响应到达时仅当与当前 session 匹配才应用；补充 stale stats/files 单测。
- 修复嵌入式 `AgentSession::switch_session` 未同步 cwd/资源的问题：切换后更新 `self.cwd`、`resources.options.cwd` 并 reload 项目上下文/skills/MCP/selection；补充跨 cwd 切换单测。
- 修复并发 `session_bash` 争用单一 abort slot 的问题：改为 `HashMap<key, CancelToken>` 按每次调用登记，`abort_bash`/`signal_abort`/turn abort 取消所有活跃 bash，完成时仅移除自身 key；补充并发 abort 单测。
- 修复 Google provider 先缓存整条 SSE 流再处理的问题：抽出 `process_google_value`，SSE 回调中即时解析、更新状态并发送 `TextDelta`/`ThinkingDelta`/tool 事件（非流式分支复用同一处理函数）；补充流式首 chunk 在流结束前产生事件单测。
- 修复 `search_workspace_files`/`list_workspace_dir` 跟随 symlink 目录导致循环遍历和越界文件名暴露的问题：symlink 不再作为目录递归，且仅当 canonical target 位于 workspace root 内且为文件时列入；补充 symlink cycle/outside 单测。
- 修复 CLI 参数处理：未知长参数不再静默忽略/吞掉下一个参数，而是产生 error diagnostic 并以非零退出；`--models` 通过 `ModelRegistry::filter_models` 实际限制模型范围（provider/id、id、name 子串或 `*` wildcard），在 runtime setup 和 `--list-models` 生效；补充 parse_args 与 model filter 单测。
- 修复 MCP 项目 override 条目不校验 `exposure`/`toolExposure` 的问题：复用 `normalize_exposure` 校验并规范化，非法值产生 diagnostic 且不写入 override；补充单测。
- 性能：四个 provider 共享单一 `OnceLock<reqwest::Client>`（`shared_http_client`）复用连接池/TLS 会话；移除仅作为 `Result` 别名使用的 `anyhow` 依赖（`dipi-skills` 改用 `Result<T, String>`）；`cargo check --workspace` 通过。
- 验证与交付：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets`（零警告）、`cargo test --workspace`（全部通过，含新增 20+ 回归单测与集成/PTY 测试）、`scripts/check_legacy_brand.sh`、Windows GNU `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` 与 `cargo build --release --target x86_64-pc-windows-gnu`、musl `cargo build --release --target x86_64-unknown-linux-musl` 全部通过；已部署 `~/.me/bin/dipi`（0.1.0）并重启 `dipi-serve.service`（active）；临时目录 `serve status`/`serve stop` 自测确认正常退出并清理 socket。

- Fix compaction start deadlock: `start_compaction` now signals/waits only for streaming to stop instead of `abort()` which waited on its own `is_compacting` flag; added regression test.

- Fix session path security: shared `validate_session_file_path` (roots + `.jsonl` + session header) now guards delete/rename; `resolve_session_path` rejects arbitrary/empty paths; `session_delete` propagates removal errors; added core/hub regression tests.

- Confine `read_attachment_payload` to the session working directory (canonical path check, symlink escape rejection); added traversal/symlink tests.

- Clear pending prompt queues before aborting when replacing/switching/forking/cloning sessions; added two regression tests.

- `edit` now rejects non-UTF-8 files instead of silently rewriting lossy bytes; added data-preservation test.

- Fix `read` trailing-newline off-by-one: no phantom line; accurate offsets/limits/2000-line truncation; added tests.

- Fix bash large-output handling: bounded rolling tail tracks true total lines/bytes; full output preserves the complete live file; added >16 MiB regression test.

- Validate `session_ask` (and hub outgoing messages) with shared prompt/image payload limits; added oversized-image test.

- Fix OpenAI-compatible/Responses usage accounting: subtract cached prompt tokens from input before costing; added cached-cost tests.

- Google provider now honors `settings.thinkingBudgets` via `StreamRequest.thinking_budgets` with documented defaults; added request-body test.

- Make request/watch quota and idempotency checks atomic inside `ControlStore::mutate`; concurrent tests cover same-key requests and watch limit.

- Track target session per TUI background RPC and ignore stale session-scoped slider/slash responses after switching; added stale model/thinking test.

- Thread session cancel tokens through MCP call_tool/get_prompt HTTP/stdio requests so abort interrupts in-flight MCP work; added stalled HTTP cancellation test.

- Session JSONL full rewrites/fork creation now use `write_private_file_atomic` (temp+fsync+rename); added util permission/atomic test.

- Use `ensure_private_dir`/`write_private_file` for HTTP token creation; added Unix 0600/0700 ownership test (includes fetch_mcp_prompt caller update).

- Cancel `RemoteSession` writer/reader tasks on close and make `request()` fail fast when closed; added reader-side-close regression test.

- Add bounded timeout around remote WebSocket TCP/TLS/handshake startup; added stalled-listener test.

- `--mode json` now returns nonzero on prompt error/abort like print mode; added exit-code unit test.

- Add `McpManager::shutdown`/`McpClient::close(&self)` and process-group cleanup on drop; reload shuts down old MCP clients; added close/shutdown integration test.

- Remove dead helpers (`cleanup_socket_file`, `rpc_now_ms`, unused `AgentSession::compact`, `_unused` placeholders), share session validation, and prune 6 unused direct dependencies; workspace check passes.

- Add serve e2e integration test covering compaction during streaming, read_attachment workspace confinement, and session_delete arbitrary-file rejection.

- Final validation for second audit remediation: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets` (zero warnings), full `cargo test --workspace` (all suites green), `scripts/check_legacy_brand.sh`, Windows GNU `cargo check --workspace --all-targets` and `cargo build --release`, and static musl release build passed.
- Stabilized watch/wait abort regression tests so user abort is issued while streams are actively running; manual release-binary smoke verified mock provider print/JSON flows, JSON-mode failure exit status, `serve status`, authenticated HTTP `/health`, and `serve stop`. Deployed static musl binary atomically to `~/.me/bin/dipi` (`--version` 0.1.0).

## 2027-01-01 TUI crate extraction and module split

- Extracted the 23,331-line `crates/dipi-cli/src/tui.rs` into a dedicated workspace crate `crates/dipi-tui` with responsibility modules: `lib.rs`, `theme`, `terminal`, `input`, `events`, `state`, `model`, `sessions`, `notifications`, `editor`, `selection`, `clipboard`, `markdown`, `transcript/{mod,render,activity}`, `app/{mod,events,sessions,rpc,input,notifications}`, `render/{mod,ansi,layout,footer,sidebar,modal}`, and `runtime`; tests moved to `tests.rs` + `stale_session_rpc_tests.rs` and golden fixtures moved unchanged (`R100`) to `crates/dipi-tui/tests/golden/`.
- Moved `crates/dipi-cli/src/debug_log.rs` to `crates/dipi-client/src/debug_log.rs` (its two unit tests included) and added `dipi-cli` re-export for `debug_log`; `dipi-tui` depends only on `dipi-client`/`dipi-core`/`dipi-ai` (plus serde/serde_json/tokio/base64/uuid and target-gated libc/windows-sys) and never on `dipi-cli`/hub/mcp/tools/skills/session-api.
- Preserved public API and compatibility: `dipi-tui` exposes only `run_tui` and `TuiReconnect` (unchanged signature/fields), internal items are `pub(crate)`, and `dipi-cli/src/lib.rs` keeps `dipi_cli::tui::{run_tui, TuiReconnect}` via `pub mod tui { pub use dipi_tui::*; }` plus `dipi_cli::debug_log::*` via re-export; added a compatibility test in `dipi-cli` lib tests. No behavior/layout/text/protocol/assertion changes; `dipi-cli` dependencies now drop the moved TUI/debug-log direct deps while `Cargo.lock` only changes workspace edges.
- Updated `docs/design_tui_crate_extraction.md`, README, AGENTS, DECISIONS, SUMMARY, and TODO for the new crate boundaries, test locations, and legacy paths.
- Verification: `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets` (zero warnings); `cargo test -p dipi-tui --lib` 136 passed (baseline 136 TUI tests, zero missing/extra); `cargo test -p dipi-client` 46 passed (including 2 `debug_log` tests); `cargo test -p dipi-cli --lib` 15 passed (including compatibility test); `cargo test -p dipi-cli --test integration` 68 passed (including PTY smoke); `cargo test --workspace` all green; golden fixtures 4 `R100`; golden test passed; performance benchmark passed (`PERF first_1k_ms=79.6 first_5k_ms=286.8 cached_5k_lines=17500 scroll_avg_ms=0.39 stream_avg_ms=46.00 fold_collapse_ms=0.8 fold_expand_ms=3.1 rss_delta_mib=11.5`); `scripts/check_legacy_brand.sh` clean; Windows GNU `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` and `cargo build --release --target x86_64-pc-windows-gnu` passed; musl `cargo build --release --target x86_64-unknown-linux-musl` passed.
- Real-binary smoke in isolated `/tmp/opencode/tui-smoke` temp HOME/agent dir with mock OpenAI-compatible SSE server: `--version` 0.1.0; `-p hello` exit 0 with mock text; `--mode json hello` exit 0; `--mode json FAIL_TRIGGER` exit 1 with provider error; `dipi serve` start + `serve status` exit 0 (running) + `serve stop` exit 0 and process exited. Deployed static musl release binary atomically to `~/.me/bin/dipi` (`--version` 0.1.0); no existing running `dipi` processes or services were restarted, and real `~/.dipi` was untouched.


## 2027-01-01 Repository structure refactor

- Added `crates/dipi-session` from `dipi-core/src/session.rs`
  (`types/store/catalog/context/export/paths` with `tests/{store,context,catalog}`)
  and migrated all callers to `dipi_session::*` (removed `dipi_core::session`).
- Added `crates/dipi-serve` from `dipi-cli/src/server.rs` + `web_auth.rs`
  (`options/outbox/connection/http/ws/lifecycle/web_auth`, tests) and reduced
  `dipi-cli` to `main` + `doctor`; removed `dipi-cli` compatibility re-exports
  and `runtime.rs`.
- Split `dipi-core/src/agent.rs` into `agent/{mod,types,state,queue,run,tools,
  compaction,view}`; split `dipi-hub/src/{control,engine,rpc}` into domain modules
  with delegating trait/RPC dispatch; split `dipi-client` `modes/` + `view_model/`
  and `dipi-mcp` client + `dipi-skills` modules; split `dipi-tui` `app/{events,
  input,rpc}`, `transcript/render/`, and render helpers; split both test monoliths
  into domain modules (`tests/integration/*`, `src/tests/*`).
- Added serve option parsing test; all existing tests preserved (136 TUI unit
  tests, 68 integration/e2e tests, 15 serve tests including web_auth).
- Verification: `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets
  -- -D warnings` (zero warnings); `cargo test --workspace` (all suites green:
  68 integration/e2e including PTY smoke, 136 TUI unit tests, 15 serve tests,
  14 hub engine, 11 session, plus core/client/mcp/skills/session-api suites);
  `scripts/check_legacy_brand.sh` clean; Windows GNU `cargo check --workspace
  --all-targets --target x86_64-pc-windows-gnu` and release build passed; musl
  release build passed and deployed atomically to `~/.me/bin/dipi` (0.1.0
  verified); isolated temp-HOME real-binary smoke passed for `-p`, `--mode json`,
  `serve status`, and `serve stop`; committed and pushed to origin/master.

## 2027-01-01 Third whole-repository audit fixes (20 findings + dependency cleanup)

- Must-fix: fixed lost-wakeup races in `wait_until_idle`/`abort` with pinned/enabled `Notified` futures; destructive live session delete/rename now require exact or unique ids and validate canonical session files under roots in both live/saved branches; mutating tool batches run in request order while read-only batches stay parallel; model/thinking/compaction persistence errors propagate (and compaction write failures log + emit a visible error); ControlStore stale-lock reclamation uses atomic rename-to-quarantine + lock guard cleanup on every early open error; `write`/`edit` use same-directory temp+fsync+rename preserving permissions; interactive TUI queues and sends additional CLI prompt messages after each prior prompt settles.
- Should-fix: `SessionManager::new_session`/`create_branched_session` persist before committing in-memory fields; HTTP token read/write failures abort startup; SSE parsing caps lines/events (1 MiB line, 4 MiB/65536 lines per event); MCP HTTP bodies cap at 8 MiB and SSE stops on matching id without accumulating notifications; connection-scoped `session_bash` cancellation only cancels that connection's token; remote view frames serialize callback install/drain order; bash live files use a distinct `dipi-live-bash-` prefix and 64 MiB cap with marker/`fullOutputLimitReached`; workspace/list/find/ls use bounded top-K scans and grep streams traversal; session catalog skips symlinks/depth-limits and caps JSONL lines at 32 MiB; `RemoteSession` requests have a default 300s timeout with opt-out for long commands; `session_delete`/rename reject ambiguous prefixes.
- Nice-to-have: `/ws` validates Upgrade/Connection/Sec-WebSocket-Version (400/426), requires masked client frames, rejects masked server frames on the client, and validates protocol bits; local IPC connections are capped at 128.
- Lean: removed unused direct deps (`dipi-cli` `uuid`/`futures-util`, `dipi-core` `chrono`) and dead local placeholders.
- Tests added across ai/session/tools/core/mcp/client/hub/tui/serve for all above items; docs synced (`README`, `AGENTS`, `DECISIONS`, `PROGRESS`, `SUMMARY`, `TODO`).
- Verification: `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets -- -D warnings` (zero warnings); `cargo test --workspace` (all green: 68 integration/e2e including PTY smoke, 138 TUI unit tests, 18 serve tests, 15 hub tests, 14 session tests, 17 tools tests, 33 core tests, 42 client tests, 16 ai tests, 6+8 MCP tests, plus skills/session-api/golden/perf); `scripts/check_legacy_brand.sh`; Windows GNU `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` and release build; musl `cargo build --release --target x86_64-unknown-linux-musl`; isolated temp-HOME real-binary smoke (`--version`, `-p`, `--mode json`, `serve status`/`serve stop`); static musl binary atomically deployed to `~/.me/bin/dipi` (`0.1.0`). No real `~/.dipi`, running services, or existing `dipi` processes were touched.

## 2027-01-01 Audit follow-up: empty-file read

- Fixed `ReadTool` rejecting a 0-byte file with "Offset 0 is beyond end of file"; empty files now return empty content and only positive offsets past EOF fail. Added a unit regression test; docs synced.

## 2027-01-01 Audit follow-up: cd in a tool batch

- Refreshed each sequential tool call's `ToolContext.cwd` from the live session cwd so a `cd` call affects later calls in the same assistant batch. Added core unit and CLI integration regressions; docs synced.

## 2027-01-01 Audit follow-up: system prompt refresh

- Added a shared system-message refresh helper that rewrites both plain `System` entries and compaction checkpoint `systemMessage` values. It runs on `cd`/`set_cwd`, `/reload` resource+MCP refresh, and session setup/open/fork; core unit and CLI RPC integration regressions cover checkpoint cwd updates and mid-session reload. Docs synced.

## 2027-01-01 Audit follow-up: structured bash results

- `BashTool` now returns timeout/abort as structured error results carrying `exit_code`, `cancelled`, `timed_out`, `rendered_output`, and truncation details instead of losing them in plain error text. `run_bash`/`session_bash` read those fields; output that merely prints `Command aborted` or `Command exited with code N` stays a successful command. Added tools unit, core agent, and CLI RPC integration regressions; docs synced.

## 2027-01-01 Audit follow-up: Google thought signatures

- Preserved Google `thoughtSignature` on text parts (`textSignature`), thought parts, and function-call parts when building subsequent Google requests; streaming capture now also stores text-part signatures. Added AI unit regressions; docs synced.

## 2027-01-01 Audit follow-up: provider diagnostic redaction

- Credential-helper diagnostics now strip control characters and use the shared `dipi_ai::redact_sensitive` redactor instead of a local token-size heuristic. Added a regression with an alphabetic Bearer token; docs already describe shared redaction.

## 2027-01-01 Audit follow-up: excluded bash context accounting

- Excluded `bashExecution` messages (`excludeFromContext: true`) now contribute zero tokens to fast/regular context estimates and are filtered from compaction cut-point, keep-recent, and summarization selection. Added core unit and CLI RPC stats integration regressions; docs synced.

## 2027-01-01 Audit follow-up: compaction order with queued prompts

- A compaction-triggered abort now stops the run without draining queued steer/follow-up prompts; after compaction finishes `resume_pending_after_compaction` starts the preserved queue in order. Added a core unit guard test and an e2e serve test that verifies summary request precedes the queued prompt. Docs synced.

## 2027-01-01 Audit follow-up: abort_retry event duplication

- Added `AttemptOutcome.finished` so an aborted retry returns the already-emitted failure without re-emitting `MessageStart`/`MessageEnd`; final persistence still happens once. Added a CLI RPC integration regression counting assistant message events and persisted messages.

## 2027-01-01 Audit follow-up: failed TUI prompt state

- Normal idle prompt RPC failures now clear the optimistic `streaming` flag, request a fresh snapshot, and restore the editor text when the input is still empty; steer/queue failures leave the active streaming state untouched. Added a TUI unit regression.

## 2027-01-01 Audit follow-up: header-only provider auth

- Auth resolution now checks the merged provider+model headers (including `x-goog-api-key` and model-level `Authorization`) for `has_auth`/`is_available`/`resolve_for_stream`, matching what provider clients actually send. Added core unit and CLI Google header-auth integration regressions; docs synced.

## 2027-01-01 Audit follow-up: RemoteSession close callback race

- Close notification and callback installation now synchronize under the callback write lock so a close racing with `set_close_callback` cannot miss or duplicate the notification. Added a concurrent unit regression.

## 2027-01-01 Audit follow-up: dead agent state cleanup

- Removed the never-read `system_message_written` flag and stores, the unused `_new_messages` parameter of `execute_tool_batch`, and an empty tool-result branch; no behavior change.

## 2027-01-01 Audit follow-up: OpenAI Responses toolcall_end duplication

- Responses streaming now remembers finalized tool indices so `output_item.done` and the end-of-stream sweep emit exactly one `ToolcallEnd` per function call. Added an SSE unit regression.

## 2027-01-01 Audit follow-up verification

- Added unit tests for empty read, cd batch cwd, system prompt refresh (backup checkpoint cwd + reload), structured bash timeout, Google thought signatures, credential diagnostic redaction, excluded bash context, compaction resume guard, header-only auth, RemoteSession close race, OpenAI Responses single end event, and TUI failed prompt state; added CLI integration/e2e tests for empty read, cd+write batch, reload system prompt refresh, bash RPC marker output, compaction-before-queued-prompt ordering, abort_retry duplicate events, Google header auth, excluded bash stats, and existing PTY smoke.
- Verification: `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets --offline -- -D warnings` zero warnings; `cargo test --workspace --offline` all green (19 AI, 76 CLI integration, 43 client, 41 core, 1 legacy brand, 15 hub, 6+8 MCP, 18 serve, 14 session, 3 session-api, 5 skills, 19 tools, 139 TUI, doc-tests); `scripts/check_legacy_brand.sh` clean; `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu --offline` passed; `cargo build --release --target x86_64-unknown-linux-musl --offline` passed.
- Docs synced: README, AGENTS, DECISIONS, PROGRESS, SUMMARY. Static musl binary deployed to `~/.me/bin/dipi` (0.1.0 verified) and changes pushed to origin/master.

## 2027-01-02 Audit fix: Anthropic duplicate toolcall_end

- Anthropic streaming now tracks finalized tool content indices so `content_block_stop` and `finalize_open` emit exactly one `ToolcallEnd` per tool call. Added an SSE functional regression.

## 2027-01-02 Audit fix: provider refusal/safety errors

- Provider finish reasons mapped to `StopReason::Error` (`content_filter`, Anthropic `refusal`, Google `SAFETY`/blocked reasons) now set a non-empty `error_message`; the agent loop also fills a generic error message if a provider returns `Error` without text. Added SSE functional regressions.

## 2027-01-02 Audit fix: overlapping duplicate edit matches

- `edit` now detects overlapping occurrences of `oldText` (e.g. `aa` in `aaa`) as ambiguous and rejects the edit without touching the file. Added a tool regression.

## 2027-01-02 Audit fix: clamp grep context and limit

- `grep` now clamps `context` to 100 lines and `limit` to 10,000 matches so model-supplied arguments cannot force unbounded buffering or traversal. Added a functional clamp regression.

## 2027-01-02 Audit fix: linear tail truncation

- `truncate_tail` uses a `VecDeque` instead of inserting at index 0, removing quadratic vector shifts from bash preview updates. Added an ordering regression.

## 2027-01-02 Audit fix: deduplicate wait targets

- `session_wait` deduplicates target session ids before quorum validation, evaluation, and aggregation, matching watch/request behaviour. Added a hub concurrency/protocol regression.

## 2027-01-02 Audit fix: RemoteSession timeout covers enqueue

- `RemoteSession::request_with_timeout` now applies its deadline to both enqueueing onto the bounded outgoing queue and waiting for the response; a full queue no longer hangs past the timeout. Added a blocked-queue regression.

## 2027-01-02 Audit fix: atomic control store lock

- `ControlStore` now writes the PID into a private temp file and publishes the lock with an atomic hard link, so a concurrent reader can never observe an empty lock as stale. Added a concurrent-open regression.

## 2027-01-02 Audit fix: branched session files created immediately

- `create_branched_session` now always writes the new session file (header + copied entries) when persistence is enabled, including conversation-less branches, so fork/clone never return a nonexistent path. Added a store regression.

## 2027-01-02 Audit fix: shared context-edit projection

- Context-edit replacement now lives in one `dipi-session::project_entry_messages` helper used by normal context projection and compaction summarization. Added a shared-projection regression.

## 2027-01-02 Audit fix: shared capped line readers

- Consolidated the three capped line readers into `dipi_ai::util::read_capped_line` (blocking) and `read_capped_line_async` (tokio); session catalog, tools, and MCP stdio now share one implementation. Added sync/async limit regressions.

## 2027-01-02 Audit fix: build MCP tool definitions once

- `build_tool_definitions` builds the MCP definition list once per request instead of once per active MCP tool. Added a selection regression.

## 2027-01-02 Audit fix: async bash output file writes

- Bash live output file writes moved from the async pipe-reader task to a dedicated async writer task using `tokio::fs::File`; capture still enforces the 64 MiB cap and marker in memory before queueing. Existing capped/full-output regressions pass.

## 2027-01-02 Audit fix: cached last assistant text after compaction

- `SessionManager::prune_history_before` caches the newest pruned assistant text, and `get_last_assistant_text` checks the in-memory path before returning that cache instead of calling `load_all_entries()` (which reread the full JSONL file on every live `session_list` poll). Added a disk-independent regression.

## 2027-01-02 Audit fix: skip no-op control store writes

- `ControlStore::mutate` compares the new state with memory and skips `write_state_atomic` when unchanged, so idle watch evaluation no longer rewrites/fsyncs `state.json` and its backup every 100 ms. Added store and hub watch regressions.

## 2027-01-02 Audit fix: cheap idle control loop summaries

- Control loop watch polling now runs on `watchPollIntervalMs` (or on control notifications), `process_requests`/`process_inbox_delivery`/`process_watches`/`sync_leases` read only the records they need through `ControlStore::with_state` instead of cloning the whole store, and `Hub::live_summary` uses cached state/queue counts/last preview instead of rebuilding full message projections. Watch/wait evaluations no longer scan all messages every 100 ms.

## 2027-01-02 Audit fix: request group cancellation aggregation

- Cancelling an individual request now runs group aggregation; group aggregation counts cancelled members as non-success (mixed completed+cancelled is `partialFailure`, all cancelled is `cancelled`) so groups no longer stay pending or report false `completed`. Added unit and hub control regressions.

## 2027-01-02 Audit fix: resume queued prompts after provider errors

- A failed or aborted turn now drains and runs queued steer/follow-up prompts instead of leaving them parked; the run resets the error slot, starts a fresh turn with a fresh cancel token, and continues in order. Added a core functional regression with a mock 500 response followed by a queued prompt succeeding.

## 2027-01-02 Audit fix: keyed request run summaries

- `LastRunSummary` records the originating `request_id`, and `AgentSession` keeps a bounded per-request summary queue (`take_request_summary`). Request/ask completion now consumes the summary for its own request id instead of `last_run_summary`, preventing a later unrelated run from being captured as the request answer. Added core and hub regressions.

## 2027-01-02 Audit fix: independent turn/compaction abort tokens

- Added a dedicated `compaction_abort_slot`; `signal_abort` cancels both turn and compaction tokens, `signal_turn_abort`/`signal_compaction_abort` cancel only their scope. The run loop re-checks the turn token after automatic compaction, so aborts during auto-compaction stop the turn instead of starting the next model request. Added token-scope and streaming auto-compaction abort regressions.

## 2027-01-02 Audit fixes documentation and verification

- Synced README for grep clamping, async bash writes, overlapping edit rejection, abort scope tokens, per-request run capture/group cancellation, wait deduplication, and atomic no-op-eliding ControlStore locks.
- Verification: `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets --offline -- -D warnings` zero warnings; `cargo test --workspace --offline` all suites green (including integration/e2e/PTY); `scripts/check_legacy_brand.sh` clean; Windows GNU `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu --offline` passed; static musl release built and deployed atomically to `~/.me/bin/dipi` (`--version` 0.1.0).

## 2027-01-02 Fifth whole-repository audit plan

- Scope: full repository read of crates/providers, tools, sessions, hub control/engine, MCP, serve transport, client/view model, skills, TUI input/markdown, CLI/doctor, and docs; expected load: one local user with one or more shared serve/TUI sessions plus remote protocol clients.
- Planned findings (20): (1) main loop string heuristic retries permanent provider errors despite explicit `retryable=false`; (2) compaction summarization drops structured retryable/Retry-After metadata; (3) OpenAI Responses incomplete content-filter/refusal stop mapping and non-streaming stop status ignored; (4) Anthropic non-streaming fallback drops thinking text/signatures; (5) thinking budgets ignore configured settings in compaction and Anthropic default/documentation clamps; (6) OpenAI Responses session-affinity headers ignore compat flags; (7) HTTP error-body read swallows abort cancellation; (8) fuzzy `edit` duplicate detection misses overlapping matches; (9) `grep` reports a phantom trailing empty line at EOF; (10) `find`/`ls` limits are unclamped and can materialize unbounded heaps; (11) path normalization pops above absolute root turning `/../x` relative; (12) session loader reads uncapped JSONL lines; (13) embedded/hub session-id scan follows symlinks without depth bounds; (14) session replacement leaves stale system-prompt model/live state across switch/new; (15) pending prompt limit max 5 bypassed by `submit`/embedded RPC steer+follow_up; (16) `notify:none` failed/abnormal watch paths skip durable inbox records; (17) request cancellation bypasses group result/inbox aggregation and any/quorum all-cancelled status; (18) `session_reply` bypasses `sessionControl` action policy; (19) active request timeout clears the target slot before settle (plus deleted-target cleanup clear-slot inversion); (20) MCP stdio `close` does not fail pending requests so reload/shutdown callers hang until timeout.
- Plan: fix each finding in its own focused commit with unit/functional regressions and synced README/AGENTS/DECISIONS/PROGRESS/SUMMARY, then run the full verification matrix, deploy static musl binary, and push.

## 2027-01-02 Audit fix: structured provider retry flag

- The agent loop now retries only when the structured provider error flag is set, so permanent HTTP 400/validation errors with transient-looking text fail immediately without duplicate requests. Added a core mock-provider regression; docs synced.

## 2027-01-02 Audit fix: compaction retry metadata

- Compaction summarization now carries `retryable` and `Retry-After` metadata from the provider response; permanent failures are not retried from message text and retry delays honor `Retry-After` under the configured cap. Added a compactor retry-delay unit test and a mock-provider functional regression; docs synced.

## 2027-01-02 Audit fix: OpenAI Responses stop reason mapping

- OpenAI Responses streaming final responses and non-streaming JSON fallback now map failed/incomplete content-filter/refusal/safety outcomes to `StopReason::Error` with a non-empty error message while preserving `max_output_tokens` as `Length`. Added unit and mock HTTP functional regressions; docs synced.

## 2027-01-02 Audit fix: Anthropic non-streaming thinking blocks

- Anthropic non-streaming JSON fallback now feeds `thinking` text and `signature` into the state deltas, preserving thinking blocks instead of emitting empty ones. Added a mock HTTP functional regression; docs synced.

## 2027-01-02 Audit fix: thinking budget propagation and clamping

- Compaction summarization now receives `settings.thinkingBudgets()` instead of empty defaults, and Anthropic default budgets match the documented values while clamping thinking budget below the model-clamped max_tokens without exceeding the model cap. Added Anthropic budget unit tests and a mock HTTP compaction budget forwarding regression; docs synced.

## 2027-01-02 Audit fix: Responses session affinity compat

- OpenAI Responses header assembly now applies `compat.sendSessionAffinityHeaders` and `compat.sessionAffinityFormat` (defaulting to OpenRouter-only affinity) instead of always sending session headers. Added header unit regressions; docs synced.

## 2027-01-02 Audit fix: abort during HTTP error body read

- Non-success provider response body reads now propagate cancellation as `ProviderError::aborted()` instead of falling back to an HTTP status error that could be retried. Added a stalled-500-body cancellation regression; docs synced.

## 2027-01-02 Audit fix: overlapping fuzzy edit matches

- Fuzzy `edit` matching now uses overlapping occurrence counting like exact matching, rejecting ambiguous smart-quote/whitespace-normalized matches. Added a fuzzy overlap regression; docs synced.

## 2027-01-02 Audit fix: grep phantom trailing line

- Grep now stops at EOF without synthesizing an extra empty line, so `^$`/empty patterns no longer report a phantom final line for empty or newline-terminated files while unterminated final lines still match. Added a file/EOF regression; docs synced.

## 2027-01-02 Audit fix: clamp find/ls limits

- `find` and `ls` now clamp model-supplied `limit` arguments to 10,000 before building their top-K heaps, preventing unbounded directory materialization. Added a >10,000-entry functional regression; docs synced.

## 2027-01-02 Audit fix: absolute-root path normalization

- Path normalization no longer pops above `/` (so `/../../etc/passwd` stays `/etc/passwd` instead of becoming relative `etc/passwd`) and preserves relative leading `..` segments. Added normalization unit regressions; docs synced.

## 2027-01-02 Audit fix: session loader line cap

- `load_raw_entries` now streams JSONL through `read_capped_line` with the 32 MiB line cap, skipping oversized lines after the header and rejecting oversized headers instead of buffering unbounded lines. Added a capped-loader regression; docs synced.

## 2027-01-02 Audit fix: symlink-safe session-id scan

- Runtime session-id lookup now reuses the session catalog's symlink-skipping, depth-limited JSONL file walker instead of following symlink directories recursively. Added a symlink-loop lookup regression; docs synced.

## 2027-01-02 Audit fix: session replacement derived/live state isolation

- `switch_session` now restores the session's saved model/thinking before resource reload refreshes the stored system prompt, and session replacement (`new_session`, `switch_session`, `fork`, `clone_session`) clears stale live assistant/tools/question/compaction state (restoring only the opened session's persisted compaction status). Added a core session-switch/new-session regression; docs synced.

## 2027-01-02 Audit fix: pending prompt limit enforcement

- Core `submit` streaming steer/follow-up, concurrent `prompt`, and embedded RPC `steer`/`follow_up` now enforce the shared max-pending limit via `try_push_*` instead of pushing unbounded queues, returning a queue-full error that preserves the draft. Added core and CLI RPC integration regressions; docs synced.

## 2027-01-02 Audit fix: notify=none watch inbox durability

- Watch fail-fast and continue-mode abnormal notice paths now always record durable inbox entries even with `notify:none` (stored with `deliveryStatus: none`, no model wake) and fail-fast stores the watch inbox id. Added hub watch regressions for both modes; docs synced.

## 2027-01-02 Audit fix: cancelled request group aggregation

- Request cancellation now always re-aggregates the group instead of bypassing `result`/inbox generation, and all-cancelled groups finalize as `cancelled` in any/all/quorum modes. Added aggregation and hub control regressions; docs synced.

## 2027-01-02 Audit fix: session_reply policy check

- `session_reply` now checks `policy_action_allowed("reply")` before processing so disabled session control and action allowlists deny agent replies. Added hub policy regressions; docs synced.

## 2027-01-02 Audit fix: active request slot retention

- Timeout finalization no longer passes `clear_slot=true` for active requests (they hold the target slot until settle), and deleted-target cleanup now explicitly clears the slot. Added hub engine regressions for timeout retention/settle clearing and cleanup clearing; docs synced.

## 2027-01-02 Audit fix: MCP stdio close drains pending requests

- Closing a stdio MCP client now fails every in-flight pending request immediately with `RpcFailure::Closed` before shutting down stdin/process group, so reload/shutdown callers do not hang until timeout. Added a mock-stdio close-while-slow integration regression; docs synced.


## 2027-01-02 Fifth whole-repository audit verification

- All 20 planned findings were fixed in focused commits with unit and functional regressions and synced README/AGENTS/DECISIONS/PROGRESS/SUMMARY/TODO notes: structured provider retryability; structured compaction retry metadata; OpenAI Responses stop mapping; Anthropic non-streaming thinking; thinking budget propagation/clamping; Responses affinity compat; HTTP error-body abort propagation; overlapping fuzzy edit duplicates; grep EOF phantom line; find/ls limit clamps; absolute-root path normalization; session JSONL line cap; symlink-safe session-id scan; session replacement derived/live state isolation; pending queue limit enforcement; watch notify=none inbox durability; all-cancelled group aggregation; session_reply policy; active request slot retention/cleanup; MCP stdio close pending drain.
- Verification: `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets --offline -- -D warnings` zero warnings; `cargo test --workspace --offline` all suites green (457 tests passed); `scripts/check_legacy_brand.sh` clean; Windows GNU `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu --offline` passed; static musl release built with `cargo build --release --target x86_64-unknown-linux-musl --offline`; atomic deploy to `~/.me/bin/dipi` verified (`--version` 0.1.0, static-pie musl binary); all commits pushed to origin/master.

## 2027-01-02 Sixth whole-repository audit plan

- Scope: full repository review of the Rust workspace (providers, core agent/compaction/session projection, tools, session store/catalog, hub control/inbox/watch/engine, MCP client/config, serve transport/auth, client backend/view model/framing/tui config, TUI input/editor/sessions/rpc/markdown, skills, CLI/doctor) and docs; expected load: one local user with shared serve/TUI sessions plus remote protocol clients.
- Planned findings (17): (1) remote TUI attached startup ignores `--session`/`-c`/`-r`/`--fork`/`--session-id`/`--no-session`/`--name` because serve `session_create` strips these options; (2) live session deletion aborts before clearing queued prompts, letting queued continuations run during abort; (3) provider clients reject header-only auth (`x-api-key`, `api-key`, Google non-`x-goog-api-key` headers) even though `ModelRegistry` accepts it; (4) `auth.json` access tokens bypass `$VAR`/`!command` resolution; (5) `models.json` `modelOverrides` bypass `baseUrl`/`headers` resolution and model-level resolution failures silently become empty; (6) provider sampling params can overwrite protocol fields and OpenAI Responses ignores per-thinking-level/request sampling params; (7) TUI async attachment and MCP prompt results apply to the wrong session after a switch; (8) TUI optimistic user reconciliation by text mis-removes entries for repeated identical prompts/failures; (9) TUI `/compact` ignores background RPC errors; (10) `wakeOnResume:false` is never applied to offline inbox delivery; (11) inbox delivery treats transient busy errors as permanent `delivery_failed`; (12) inbox prompt injection uses the full stored result instead of a bounded preview plus `session_inbox_read` hint; (13) `session_set_workspace_name` without `name` silently clears instead of rejecting; (14) model changes neither refresh the derived system prompt nor update shared view meta/TUI model state; (15) remote token resolution ignores `$VAR`/`!command` for CLI/env tokens and only expands `HOME` for `~` file paths; (16) oversized client RPC requests are written as malformed `response` frames instead of failing locally; (17) MCP server `cwd` resolution failures are silently dropped and non-finite timeouts are accepted.
- Plan: fix each finding in its own focused commit with unit and functional regressions plus synced docs (`README`, `AGENTS`, `DECISIONS`, `PROGRESS`, `SUMMARY`, `TODO`), then run the full verification matrix, deploy the static musl binary, and push all commits.


## 2027-01-02 Audit fix: remote TUI startup session selection

- Serve `session_create` now honors explicit request `options` for `session`, `continue_session`, `resume`, `fork`, `session_id`, `no_session`, and `name` (matching embedded CLI startup semantics) while still ignoring connection launch defaults on fresh/new-session requests; the remote TUI attach path therefore opens/continues/forks/ephemeral/names sessions as requested, and subscribe-failure cleanup no longer deletes an explicitly selected existing session. Added client cleanup unit coverage and a real-serve integration regression covering open, continue, fork, session-id, no-session, name, and launch-default isolation; docs synced.


## 2027-01-02 Audit fix: live session deletion discards queued prompts before abort

- Deleting a live session now clears its pending steering/follow-up queues before aborting (and again after), so abort continuation cannot run prompts from the session being deleted. Added a real-serve integration regression that queues a follow-up while a slow turn streams, deletes the session, and verifies the provider receives no second request; docs synced.


## 2027-01-02 Audit fix: provider header-only auth

- OpenAI-compatible, OpenAI Responses, and Google provider clients now accept header-only auth using the same header names as `ModelRegistry` (`Authorization`, `x-api-key`, `x-goog-api-key`, `api-key`) instead of requiring an explicit API key field or only one provider-specific header. Added mock HTTP unit regressions for all three providers and an end-to-end CLI `-p` header-only auth regression; docs synced.


## 2027-01-02 Audit fix: auth.json access token resolution

- `auth.json` OAuth/access token fields now resolve `$VAR`/`!command` helpers through the same checked server-owned resolver as API keys, and failures record a sanitized diagnostic instead of sending the literal command/value as a bearer token. Added model-registry unit regressions (success + failure diagnostics) and an end-to-end CLI `-p` access-token command regression; docs synced.


## 2027-01-02 Audit fix: models.json reference resolution and diagnostics

- Model-level `baseUrl`/`headers` and `modelOverrides` `baseUrl`/`headers` now resolve `$VAR`/`!command` through the checked server-owned resolver, with diagnostics for failures and invalid shapes; unresolved environment variables (including `${VAR}`) now fail resolution instead of silently vanishing or staying literal. Added model-registry unit regressions and an end-to-end CLI `-p` model-override resolution regression; docs synced.


## 2027-01-02 Audit fix: provider sampling parameter precedence and safety

- All providers now apply model defaults, per-thinking-level overrides, then request overrides through a shared filter that refuses to overwrite protocol-critical fields (`model`, `messages`/`input`, tools, streaming, token limits, thinking/reasoning/system fields), and OpenAI Responses/Anthropic/Google now honor per-level and request sampling params like OpenAI-compatible requests. Added per-provider unit regressions and an end-to-end CLI regression proving `samplingParams.stream=false` cannot disable streaming or replace model/messages; docs synced.


## 2027-01-02 Audit fix: TUI async result session scoping

- Asynchronous [`/attach`] loads now carry the originating session key: results arriving after a session switch are stored into that session's saved draft instead of mutating the newly viewed session's attachments/editor. Background `prompt` and `answer_question` RPCs are session-scoped so a stale prompt failure can no longer clear the new session's editor, streaming status, or transcript entry. Added TUI regressions for late attachment restore and stale prompt failure; docs synced.


## 2027-01-02 Audit fix: TUI optimistic prompt reconciliation

- Optimistic user prompts are tracked by registered entry index/op id instead of removing the last matching text anywhere in the transcript; reconciliation/removal only deletes the originating optimistic entry (or an unmapped optimistic fallback), and snapshots/`/clear` drop stale optimistic pending state. Repeated identical prompts and stale optimistic markers no longer remove confirmed messages. Added TUI regressions for duplicate prompts, stale markers, and snapshot cleanup; docs synced.


## 2027-01-02 Audit fix: TUI `/compact` error feedback

- `/compact` now dispatches through the session-tagged background RPC path, reports start failures in the Notification Center as errors (and confirms start with an info notification), ignores stale responses from another session, and warns when no session is active. Added TUI regressions; docs synced.


## 2027-01-02 Audit fix: wakeOnResume policy enforcement

- Inbox delivery now records `deferredOffline` on records first seen while their owner session is offline; when the owner resumes, messages queued offline are marked `deliveryStatus: "held"` (unread, undelivered, no model wake) if `sessionControl.wakeOnResume` is false, while normal live deliveries still follow notify policy. Added hub control-loop/agent regression covering offline deferral, resume hold, unread state, and no injected turn; docs synced.


## 2027-01-02 Audit fix: retryable inbox delivery contention

- Inbox delivery now treats `queue_full`, `busy_compacting`, `busy_streaming`, and `already_streaming` as transient delivery contention (`pending_delivery` with retry attempts) instead of permanently marking the record `delivery_failed`; non-transient errors still fail. Added a retry-classification unit test and a hub regression that holds an owner compacting (steer notice retries), then clears compaction and observes delivery; docs synced.


## 2027-01-02 Audit fix: bounded inbox injection preview

- Inbox prompt injection now uses the bounded `preview` instead of the full stored result text; truncated messages append an instruction to call `session_inbox_read` with the inbox id for the stored result. Added an inbox prompt unit test and an end-to-end serve regression with a large request result verifying the owner wake prompt stays bounded and includes the read hint; docs synced.


## 2027-01-02 Audit fix: workspace-name RPC validation

- `session_set_workspace_name` (hub and embedded RPC) now requires an explicit `name` field: string values set/trim (empty or `-` clears), `null` clears, and missing/non-string values return `invalid_argument` without clearing the existing label. Added embedded and serve integration regressions; docs synced.


## 2027-01-02 Audit fix: model change system prompt and shared view meta

- `set_model`/`cycle_model` now refresh the derived system prompt (including persisted session snapshot) and emit `SessionEvent::ModelChanged`; the shared view-model reducer updates `ViewMeta.model` and broadcasts it, and the TUI applies model results to its local view meta so immediate `/new` inherits the new model. Added core prompt/event, view-model patch, and serve end-to-end regressions; docs synced.


## 2027-01-02 Audit fix: remote token reference resolution

- Remote auth token resolution now applies the same resolver (`@path`, `$VAR`, `!command`) to `--token`, `DIPI_SERVE_TOKEN`, and `tui.json` in precedence order, logging source-tagged diagnostics and falling through invalid values; `@path` tilde expansion uses the shared home resolver (including Windows profile vars). Added resolver unit regressions for CLI/env command resolution and fallback diagnostics; docs synced.


## 2027-01-02 Audit fix: oversized client request frame handling

- The client writer task now serializes outgoing frames as requests; frames over `MAX_WIRE_FRAME_BYTES` fail locally by completing the pending request with a clear `Frame too large after serialization` error and writing nothing to the wire, instead of sending a mislabeled `response` frame that produced a misleading server error. Added a duplex-stream regression verifying immediate error, pending cleanup, and no bytes written; docs synced.


## 2027-01-02 Audit fix: MCP cwd resolution and timeout validation

- MCP server configuration now rejects non-positive/non-finite/overflowing timeout values and, when a configured `cwd` cannot resolve `$VAR`/`!command`, skips that server with a diagnostic instead of launching it in the default workspace directory. Added MCP config regressions for timeout bounds and unresolved cwd; docs synced.


## 2027-01-02 Sixth whole-repository audit verification

- All 17 planned findings fixed in focused commits with unit and functional regressions and synced docs: remote TUI startup session selection; live delete queue-before-abort ordering; provider header-only auth; `auth.json` access-token resolution; `models.json` model/override reference resolution and diagnostics; provider sampling-parameter safety/precedence; TUI async attachment/prompt session scoping; TUI optimistic prompt identity reconciliation; TUI `/compact` error feedback; `wakeOnResume` enforcement; retryable inbox busy errors; bounded inbox injection previews; workspace-name RPC validation; model-change system prompt/view-meta refresh; unified remote token resolution; local rejection of oversized client frames; MCP cwd/timeout validation.
- Verification: `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets --offline -- -D warnings` (zero warnings); `cargo test --workspace --offline` (all suites green: 38 AI, 86 CLI integration/e2e/PTY, 47 client, 57 core, 1 legacy-brand, 32 hub, 8+9 MCP, 18 serve, 19 session, 3 session-api, 5 skills, 25 tools, 144 TUI, doc-tests); `scripts/check_legacy_brand.sh` clean; Windows GNU `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu --offline` passed; static musl release build passed with `cargo build --release --target x86_64-unknown-linux-musl --offline`; atomically deployed to `~/.me/bin/dipi` and verified `--version` 0.1.0 (static-pie musl); all commits pushed to origin/master. No real `~/.dipi`, running services, or existing `dipi` processes were touched.


## 2027-01-02 Seventh whole-repository audit plan

- Scope: full repository review of the Rust workspace (`dipi-ai` providers/redaction, `dipi-core` agent/compaction/model registry, `dipi-tools` bash/file tools, `dipi-session` store/catalog/export/projection, `dipi-hub` live entry/control/RPC, `dipi-serve` connection/options, `dipi-mcp` client/config, `dipi-tui` render safety, `dipi-client` modes/transport, `dipi-cli`, `dipi-skills`, tests, scripts, packaging); expected load: one local user with shared serve/TUI sessions plus remote protocol clients.
- Planned findings (20): (1) `redact_sensitive` corrupts escaped JSON strings and misses digit-free opaque tokens plus `x-goog-api-key`/`client_secret` values; (2) shared provider HTTP client follows cross-host redirects, leaking custom auth headers and bodies; (3) non-SSE/error provider response bodies are read without size limits and JSON error messages are unbounded; (4) provider SSE error frames are always retryable and do not stop stream consumption; (5) Anthropic header-only `Authorization: Bearer ...` produces a malformed `x-api-key`; (6) provider/compaction error text is persisted and emitted without secret redaction; (7) `bash` panics when process environment contains non-UTF-8 values; (8) `write`/`edit` replace symlinks with regular files instead of updating targets; (9) crafted session header IDs enable `--export` path traversal and are accepted on open; (10) pruned session rewrites can erase pre-compaction history when disk reload fails and the migration flag clears before rewrite success; (11) session lookup prefers a newer prefix match over an exact ID, fails on non-session direct files, and `--session-id` accepts prefixes; (12) duplicate open of an already-live session rewrites the live JSONL and unchanged system prompts are rewritten; (13) client-supplied `agentDir`/`sessionDir` override server-owned config and session roots; (14) live rename/workspace/cwd mutations by `sessionId` bypass canonical session-file validation; (15) compaction start races with prompt submission (deadlock) and publishes its abort token too late; (16) pending prompts can be stranded at run settlement (submit/finish race, error and maxTurns exits); (17) `--no-mcp` is ignored by reload/switch/fork/clone; (18) empty compaction summaries are accepted and prune history; (19) TUI input-footer cwd/model text reaches the terminal without control-character sanitization; (20) MCP stdio writes have no timeout/cancel handling and `close` can hang on the stdin lock.
- Plan: fix each finding in its own focused commit with unit and functional regressions plus synced docs (`README` when user-facing, `AGENTS`, `DECISIONS`, `PROGRESS`, `SUMMARY`, `TODO`), then run the full verification matrix, deploy the static musl binary, and push all commits.


## 2027-01-02 Audit fix: redaction preserves JSON escapes and covers opaque secrets

- `redact_sensitive` now preserves raw JSON string spans for non-sensitive keys/values (so escaped quotes, newlines, and backslashes survive and JSONL logs stay valid), redacts the raw key span only when replacing sensitive values, includes `x-goog-api-key`/`client_secret`/`secret` in both JSON and line scanners, and redacts every >=32-char opaque token run without the previous digit/`sk-`/`http` exemptions. Added unit tests for escape-preserving JSON and digit-free/header secrets plus a debug-log JSONL round-trip assertion; docs synced.


## 2027-01-02 Audit fix: provider HTTP client refuses redirects

- The shared provider reqwest client is built with `redirect::Policy::none()`, so a 3xx from a provider/proxy is returned as an error instead of forwarding prompts and custom auth headers (`x-api-key`, `x-goog-api-key`, `api-key`) to another host. Added a local two-listener regression proving a 307 never reaches the redirect target; docs synced.


## 2027-01-02 Audit fix: bounded provider non-SSE response bodies and error snippets

- Non-streaming provider JSON bodies now stream through `collect_bounded_body` with a 16 MiB cap and error bodies with a 64 KiB cap, suspending on timeout/abort without buffering unbounded data; oversized bodies fail with a non-retryable provider error. `error_body_snippet` truncates JSON `message`/`error` strings to 500 chars as well as raw bodies. Added a local HTTP regression for oversized-body rejection and a snippet-truncation unit test; docs synced.


## 2027-01-02 Audit fix follow-up: uniform runs stay readable

- Long runs made of a single repeated character are not opaque secrets, so the redactor keeps them intact (allowing truncation/cleanup paths to report long uniform text as before) while still redacting varied >=32-character token runs. Added a unit assertion; docs synced.


## 2027-01-02 Audit fix: provider SSE errors stop streams with explicit retryability

- Added `SseFlow::{Continue,Stop}` to `consume_sse` and a shared `provider_error_from_value` classifier honoring explicit structured `type`/`code`/`status` retryability. Anthropic/OpenAI-compatible/Google/Responses stream error events now return classified errors immediately (permanent invalid/auth errors are non-retryable), terminal `[DONE]`/`message_stop`/`response.completed`/`response.incomplete`/`response.failed` events stop reading without waiting for EOF, and MCP SSE stops via `SseFlow::Stop` instead of cancelling. Added classifier unit tests plus open-connection regressions for Anthropic error events and Responses `response.completed`; docs synced.


## 2027-01-02 Audit fix: Anthropic header-only bearer auth

- Anthropic request setup now extracts the raw key from `x-api-key` or an `Authorization: Bearer ...` header (case-insensitive, trimmed), so header-only bearer auth no longer produces `x-api-key: Bearer ...` while keeping the existing Authorization header. Added a unit test for bearer extraction and a mock-HTTP regression asserting the captured `x-api-key` is the raw key; docs synced.


## 2027-01-02 Audit fix: provider and compaction errors are redacted before persistence/emission

- `stream_model` redacts every provider error message before creating `AssistantMessage`, registry resolution errors in the run loop/compaction start are redacted, and compaction summarization failures redact the response error text before `SummarizationError`, `CompactionEnd`, and `compaction_result` persistence. Added an API mock-HTTP redaction test plus a core agent integration test that runs a provider 401 carrying an API key and verifies neither emitted/persisted assistant text nor session JSONL contains the secret; docs synced.


## 2027-01-02 Audit fix: bash environment handles non-UTF-8 variables

- `bash` now builds its child environment from `std::env::vars_os()` via `build_command_env`, removing managed `DIPI_*` keys by `OsStr` and inserting session metadata as `OsString`, so non-UTF-8 process variables no longer panic or get lossily rewritten. Added a unit regression with a non-UTF-8 value and a functional bash command test for injected metadata; docs synced.


## 2027-01-02 Audit fix: write/edit preserve symlink targets

- Added `dipi_ai::util::resolve_symlink_write_target` to follow symlink chains (including dangling links) without replacing the link, and wired `write`/`edit` through it so atomic writes update the link target while the symlink remains intact. Added a util symlink test plus Unix functional regressions for `WriteTool` and `EditTool`; docs synced.


## 2027-01-02 Audit fix: session header IDs validated and export path confined

- `SessionHeader::from_value` now rejects ids failing `assert_valid_session_id` (empty, path separators, traversal, leading/trailing punctuation), so `SessionManager::open` and session catalog scans refuse crafted headers; default `--export` output re-validates the session id before joining `<session_dir>/<id>.html`. Added tests rejecting malicious header ids (`/tmp/evil`, `../../outside`, empty, leading hyphen) and confirming valid export stays in the session directory while an invalid in-memory id fails closed; docs synced.


## 2027-01-02 Audit fix: pruned-session rewrites fail closed and migration retries

- `rewrite_file` now uses fallible `try_load_all_entries` and returns an error when the pruned session's on-disk history cannot be loaded, instead of silently rewriting the file with only the post-compaction working set; read-only fallback remains for query APIs. `persist_entry` clears `migrated` only after the rewrite succeeds so a transient failure retries the full migration rewrite instead of appending migrated entries to an unmigrated file. Added regressions for missing-history rewrite refusal and migration retry after a failed write; docs synced.


## 2027-01-02 Audit fix: exact session IDs and session resolution fallthrough

- `resolve_session_path` now collects exact and prefix matches separately and always prefers the newest exact ID; non-session direct files (for example a workspace binary or invalid `.jsonl`) fall through to session ID scanning instead of falsely reporting not found, and `resolve_session_path_unique` uses the same fallthrough. Hub `find_session_by_id` accepts only exact matches so explicit `--session-id abc` never opens `abc123`. Added catalog and hub-runtime regressions; docs synced.


## 2027-01-02 Audit fix: duplicate live session opens reuse entries without rewriting JSONL

- `Hub::build_entry` now resolves the requested session selection (`session`, `session_id`, `continue`/`resume`) against live entries under `create_lock` before calling `runtime::setup`, returning the existing live entry (applying an explicit `name` update) instead of opening a second `SessionManager` over the same file; `apply_current_system_message` only marks entries changed when the serialized system message actually differs, preventing identical refreshes from persisting a snapshot. Added a core no-op refresh test and hub regressions for duplicate `session_id` and path opens asserting Arc reuse, single live entry, and unchanged JSONL; docs synced.


## 2027-01-02 Audit fix: server-owned config and session roots

- `Hub::launch_dirs` now always resolves the server agent dir from `HubConfig`/server environment and derives custom session directories only from server `DIPI_SESSION_DIR` or server agent-dir settings; client-supplied `agent_dir`/`session_dir` launch options are ignored. `Hub::build_entry` overwrites request `agent_dir` with the server dir and clears `session_dir` before `runtime::setup`, preventing remote clients from choosing config/credential files or widening destructive session validation roots. Added a hub regression with conflicting client config and an evil session root asserting server model/session storage are used; docs synced.


## 2027-01-02 Audit fix: live metadata mutations validate canonical session files

- Live `session_rename`, `session_set_workspace_name`, and `session_set_cwd` by `sessionId` now validate the live entry's session file with `validated_live_session_file` against server session roots before any mutation, rejecting live sessions opened from outside-root paths just like `session_delete` and `sessionPath` rename. Extended the hub destructive RPC regression to cover all three by-id mutations against the outside session file; docs synced.


## 2027-01-02 Audit fix: compaction start coordination and early abort token

- `start_compaction` now creates and publishes `compaction_abort_slot` synchronously, waits for an active turn with repeated `signal_turn_abort()` plus short wake timeouts (closing the token-publication race), and passes the token into `run_compaction_internal_marked`; an already-cancelled token emits a cancelled `CompactionEnd` and persists status before any provider call. Prompt starts no longer hold `is_streaming` while waiting for compaction: `submit`/`prompt` wait with wakeup before claiming streaming, and `send_with_mode` Auto/Prompt while compacting queues into the follow-up queue, returns `WaitingCompaction` (with a receipt queue id), and lets `resume_pending_after_compaction` run it. Added races tests for submit/send waiting without holding streaming and abort-before-stream-stop; docs synced.


## 2027-01-02 Audit fix: settlement drains pending prompts and serializes submit

- `submit` and `prompt` now serialize streaming/queue transitions through `dispatch_lock`, closing the enqueue-vs-settle window where a prompt could be reported queued after the final settle. The run settlement path now drains pending steering/follow-up prompts regardless of `result.error` (unless compacting), clears `result.error`, and continues the run instead of exiting with stranded queues after maxTurns/error exits; the lock is held through the settlement check/drain so no enqueue can slip past. Added regressions for submit blocking on dispatch_lock and maxTurns with a pending steering prompt draining at settlement; docs synced.


## 2027-01-02 Audit fix: `--no-mcp` persists across reloads and session switches

- `AgentSessionConfig`/`AgentSession` now retain `no_mcp` from runtime setup; `reload_resources` (used by `/reload`, `switch_session`, fork/clone resource refresh) skips MCP config loading/connection and swaps in an empty `McpManager` when `no_mcp` is set, shutting down any previous manager. Added a core regression with an MCP config whose command would create a marker file, asserting `reload_resources` and `switch_session` never spawn it; docs synced.


## 2027-01-02 Audit fix: empty compaction summaries rejected

- `generate_summary` now rejects a successful provider response whose text is empty/whitespace with a non-retryable `SummarizationError("Compaction failed: empty summary")` before `finalize_compaction` can append/prune history; added a mock-HTTP regression verifying the empty summary error and that session entries remain unchanged; docs synced.



## 2027-01-02 Audit fix: TUI footer sanitizes cwd and model text

- Input-footer content construction and rendering now pass cwd, model, thinking, and context fields through `sanitize_control_chars` with newlines shown as `␊`, and `truncate_left_with_ellipsis` sanitizes its input as well, preventing raw ESC/OSC/newline injection from session cwd or model display names. Added footer unit regressions and a TUI render functional test with malicious cwd/model control sequences; docs synced.


## 2027-01-02 Audit fix: MCP stdio writes honor timeout/cancel and close kills first

- MCP stdio requests/notifications now write through `write_stdio_line`, bounding both the stdin-lock wait and write/flush with the configured timeout and cancel token (returning `Timeout`/`Cancelled` and removing the pending entry on failure). `McpClient::close` marks closed, drains pending, sends SIGTERM to the process group before attempting a bounded 100ms stdin shutdown, and bounds the child-lock/exit wait so an unresponsive server cannot block shutdown. Added a Unix mock-stdio regression that blocks a large write, asserts timeout, and verifies `close()` returns promptly; docs synced.


## 2027-01-02 Seventh whole-repository audit verification

- All 20 planned findings fixed in focused commits with unit and functional regressions and synced docs: redaction escape/coverage fidelity; provider redirect refusal; bounded non-SSE/error bodies; provider SSE error classification and terminal stop; Anthropic header-only bearer extraction; provider/compaction error redaction; bash OS-string environments; symlink-preserving writes/edits; session header ID validation/export confinement; pruned rewrite fail-closed/migration retry; exact-first session resolution; duplicate live-session reuse/no-op system refresh; server-owned hub config/session roots; live metadata canonical validation; compaction start coordination/abort token; run settlement queue draining; `--no-mcp` persistence; empty compaction summary rejection; TUI footer terminal sanitization; MCP stdio write/close bounds. Two small follow-ups refined uniform-run redaction and Windows test imports, and stabilized SSE timing regressions.
- Verification: `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets --offline -- -D warnings` (zero warnings); `cargo test --workspace --offline` (all suites green); `scripts/check_legacy_brand.sh` clean; Windows GNU `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu --offline` passed; static musl release built with `cargo build --release --target x86_64-unknown-linux-musl --offline`; atomically deployed to `~/.me/bin/dipi` and verified `--version` 0.1.0 (static-pie musl); all commits pushed to origin/master. No real `~/.dipi`, running services, or existing `dipi` processes were touched.


## 2027-01-02 Eighth whole-repository audit plan

- Scope: full repository review of the Rust workspace (`dipi-ai` providers/redaction, `dipi-core` agent/run/compaction/model registry, `dipi-tools` search/file tools, `dipi-skills` discovery/frontmatter/templates, `dipi-session` store/catalog/export/projection, `dipi-hub` live entry/control/store, `dipi-mcp` client/config, `dipi-serve` connection/HTTP/WebSocket, `dipi-client` transport/backend/view-model, `dipi-tui` input/editor/markdown/render/sessions, `dipi-cli`, docs/scripts/tests); expected load: one local user with shared serve/TUI sessions plus remote protocol clients and multiple concurrent requests.
- Planned findings (19): (1) system-prompt refresh compares generated timestamps so unchanged system prompts report changed and rewrite session files (making the no-op refresh test timing-dependent); (2) run startup-failure settlement returns before draining pending steering/follow-up queues, stranding prompts and executing them unexpectedly in a later run; (3) overflow-recovery and retry-abort paths emit duplicate assistant MessageStart/MessageEnd and AutoRetryEnd events and can duplicate transcript entries; (4) `switch_session` leaks the previous session's model/thinking when the opened session has no `model_change` entry; (5) `Hub::find_live` can return a newer/short prefix match before an exact live session ID during `session_open`; (6) failed provider-level `models.json` `baseUrl` resolution replaces model base URLs with empty strings; (7) MCP HTTP SSE requests only apply an idle timeout and can hang indefinitely on keepalive traffic; (8) the MCP HTTP client follows redirects and can forward custom auth headers to another host; (9) redaction of non-string sensitive JSON values emits invalid JSON; (10) skill slash-command expansion emits unescaped XML attribute values; (11) prompt-template `$0`/`${0:-...}` substitutes the first argument instead of empty/default; (12) YAML double-quoted scalar unescaping corrupts backslash escapes; (13) `grep`/`find` gitignore matching misses nested directory patterns and traverses ignored directories; (14) an empty bracketed paste clears the editor; (15) bracketed paste beyond 10 MiB leaves the remainder as keyboard input; (16) ControlStore group GC uses `created_at` instead of `finished_at` for retention; (17) TUI view-meta application does not clear stale session file/name fields when metadata is absent/cleared; (18) TUI compaction transcript rebuild keeps stale optimistic prompt entries/indexes; (19) structured provider error classification lets an earlier retryable type label override an explicit permanent status/code.
- Plan: fix each finding in its own focused commit with unit and functional regressions plus synced docs (`README` when user-facing, `AGENTS`, `DECISIONS`, `PROGRESS`, `SUMMARY`, `TODO`), then run the full verification matrix, deploy the static musl binary, and push all commits.


## 2027-01-02 Audit fix: system prompt refresh ignores timestamps

- `apply_current_system_message` now compares stored and freshly rebuilt system-message JSON ignoring the generated top-level `timestamp` field, so unchanged prompts return `false` instead of rewriting the session file (and the no-op refresh test is deterministic across millisecond boundaries). Added a delayed second-refresh regression assertion; docs synced.


## 2027-01-02 Audit fix: startup failure settlement drains pending queues

- Moved system-message and initial-prompt startup checks into the labeled run loop so failures emit the error assistant/TurnEnd and fall through to the shared settlement path rather than an early return. Settlement now drains pending steering/follow-up queues under `dispatch_lock`; changed handling retries system-message creation when needed, and added a regression proving a pending prompt is drained and `AgentSettled` is emitted after a persistence startup failure; docs synced.


## 2027-01-02 Audit fix: retry and overflow recovery emit single error events

- `run_assistant_with_retries` now tracks whether the current failed assistant's MessageStart/MessageEnd events were already emitted/closed. Failed overflow compaction returns the failed error assistant with `finished=true` instead of leaving outer persistence to emit a second MessageStart/MessageEnd, and session abort/`abort_retry` during retry backoff both complete the already-emitted failed assistant with one AutoRetryEnd (clearing `retried_attempt` to prevent outer duplicate AutoRetryEnd). Added mock-HTTP regressions for overflow-compaction failure event counts and retry abort event counts; docs synced.


## 2027-01-02 Eighth whole-repository audit plan addendum

- Additional findings from the same pass (19, recorded before their fixes): (20) `prune_inactive` replaces the whole live-entry vector from a stale snapshot, dropping sessions created concurrently; (21) concurrent `dipi serve` startups destroy each other's socket by removing/binding before acquiring the ControlStore lock; (22) viewed-session delete guard compares relative `sessionPath` against the server cwd, allowing deletion of the viewed session; (23) `session_view_unsubscribe` is handled inline while `session_view_subscribe` is queued, allowing a stale subscription to win; (24) oversized bulk view frames become ignored error responses that the broadcaster counts as delivered, desyncing revisions; (25) `constant_time_eq` truncates length XOR to `u8`, accepting tokens 256 bytes longer with NUL padding; (26) stale-lock reclaim can steal and delete a fresh replacement lock, and lock drop removes any lock at the path; (27) embedded `session-file` validation trusts the active session's parent directory as an allowed root; (28) live `session_list` entries drop `firstMessage`, making unnamed titles change after reload; (29) `read_bounded_line` counts the trailing newline against the frame limit, rejecting frames the sender accepted at exactly 32 MiB; (30) MCP transport/server error text is not redacted before becoming tool results/statuses; (31) cancelled/timed-out MCP stdio writes can leave a partial JSON-RPC line and corrupt the stream; (32) MCP stdio reader mistakes server-initiated requests with colliding ids for responses; (33) embedded RPC reads and awaits bash inline, blocking `abort_bash`/control commands until the command finishes; (34) embedded RPC uses unbounded `read_line` for stdin frames; (35) MCP HTTP keeps sending `LATEST_PROTOCOL_VERSION` instead of the server-negotiated protocol version; (36) workspace `read_file` only rejects directories, allowing FIFOs/non-regular files to hang reads; (37) print mode ignores stdout write/flush failures and returns 0, and JSON event callback write failures are ignored; (38) `normalize_modified_path` mishandles Windows drive prefixes with `..`.
- Plan: fix each in its own focused commit with unit/functional regressions and synced docs, then complete the full verification matrix, deploy the musl binary, and push.


## 2027-01-02 Audit fix: session switch restores model/thinking defaults

- `AgentSession::switch_session` now snapshots the custom session dir safely, resolves the saved model from registry or falls back to the configured default (instead of retaining the previous session's model), and restores saved/default thinking clamped to that model; it updates model/thinking/cwd before resetting live state and reloading resources. Added a regression switching from a reasoning mock model/high thinking to a session without model entries and asserting the default model/medium thinking; docs synced.


## 2027-01-02 Audit fix: exact-first live session lookup on open

- `Hub::open_session_from_launch` now resolves live entries with `find_live_unique` (exact id/path matches first, ambiguity errors propagated), removing the old `find_live` that returned an earlier prefix match before an exact ID. Added a hub regression creating `open-exact-long` before `open-exact` and asserting exact open and ambiguous-prefix rejection; docs synced.


## 2027-01-02 Audit fix: failed provider baseUrl resolution no longer clears URLs

- `load_models_file` now treats a failed provider-level `baseUrl` reference as unset (diagnostic recorded) instead of `Some("")`, so built-in models retain their catalog URL and new models fall back to the default base URL. Added a regression with an undefined `$VAR` provider URL verifying both preserved URLs and diagnostic; docs synced.


## 2027-01-02 Eighth whole-repository audit plan addendum 2

- Further findings from full-crate review (18 new; overlaps already planned/fixed are not repeated): (39) `read` `offset:2, limit:1e30` overflows `start_line + limit` (panic/wrap) and `limit:0` returns a self-referential continue offset; (40) `edit` converts all line endings to CRLF when a mixed-ending file contains any CRLF; (41) `grep` keeps trailing `\r` on CRLF lines so `$`/`^$` fail and outputs stray CR; (42) relative cwd passed to session create/fork/default dir is normalized against itself, duplicating path segments; (43) `session_send`/`session_ask` tool `message` values are trimmed, altering indentation/trailing newlines; (44) session loader errors on invalid UTF-8 lines after a valid header and accepts malformed pre-header lines that catalog rejects; (45) bash partial-line truncation diagnostic reports final line length instead of cut line length; (46) prompt-template argument parser mis-splits quotes embedded in a token / backslash escapes; (47) `estimate_context_tokens_fast` ignores `context_edit` replacements/removals; (48) SSE streams ending at EOF without terminal events are silently accepted as successful partial messages; (49) post-loop continuation after abort/timeout does not install a fresh cancel token/clear run_aborted, so queued prompt is persisted then immediately aborted; (50) provider/model/override header merges are case-sensitive, allowing provider headers to win over model headers; (51) model changes that clamp thinking level do not persist/emit the clamped level; (52) compaction error aborts are classified by `contains("cancelled")` substring; (53) sampling params can inject/override `reasoning_effort`/`enable_thinking`; (54) TUI `overlay_ansi_columns` corrupts width when overlay cuts a wide CJK character; (55) copying an empty editor row includes the `> ` prefix; (56) in-memory TUI unread cursor never rebaselines downward after compaction.
- Plan: fix each in its own focused commit with regression tests and synced docs, then complete full verification, musl deployment, and push.


## 2027-01-02 Audit fix: bound MCP HTTP SSE requests with an overall timeout

- MCP HTTP SSE consumption now runs under an overall `timeout_ms` deadline in addition to per-chunk idle timeout; keepalive traffic without a matching response id returns `RpcFailure::Timeout` within bounded time. Added a mock keepalive SSE regression asserting prompt timeout; docs synced.


## 2027-01-02 Audit fix: MCP HTTP client refuses redirects

- MCP HTTP clients now disable redirect following; a 3xx response fails as a non-success status error instead of replaying headers/body to another host. Added a two-listener regression proving a 307 never reaches the target; docs synced.


## 2027-01-02 Audit fix: redaction keeps JSON valid for non-string sensitive values

- `redact_json_fields` now wraps replacements for non-string sensitive values (null/number/bool/etc.) in quotes so redacted JSON remains parseable. Added a regression parsing redacted null/number tokens while preserving unrelated booleans; docs synced.


## 2027-01-02 Audit fix: skill command expansion escapes XML attributes

- `expand_skill_command` now escapes the skill name and file path with `escape_xml` before embedding them in `<skill ...>` attributes, preventing path/name quote or markup injection. Added a regression with `"`, `<`, `&` in the path; docs synced.


## 2027-01-02 Audit fix: prompt-template `$0` no longer aliases first argument

- `substitute_args` now treats `$0`/`${0:-default}` as a missing argument (empty or default) instead of clamping index 0 to argument 1. Extended substitution regression; docs synced.


## 2027-01-02 Audit fix: YAML double-quoted escape decoding order

- Frontmatter double-quoted scalars now decode escapes with a single left-to-right scanner supporting `\n`, `\t`, `\r`, `\"`, and `\\`, preserving unknown escapes and making `\\n` a literal backslash+n. Added regressions for escaped newline/tab/quotes/backslashes; docs synced.


## 2027-01-02 Audit fix: nested gitignore matching and pruning

- Replaced flat `GitIgnore` loading with `GitIgnoreMatcher` caching per-directory `.gitignore` rules, preserving leading `/` anchors, matching directory/component patterns at any depth, applying nested `.gitignore` overrides in order, and pruning ignored directories via `filter_entry` in both `grep` and `find`. Added a regression covering anchored root patterns, nested `target/`/`node_modules` dirs, and a nested `.gitignore`; docs synced.


## 2027-01-02 Audit fix: empty bracketed paste no longer clears editor

- `handle_key(Key::Paste(text))` only inserts non-empty pastes, leaving existing input intact for empty bracketed paste sequences. Extended the paste regression; docs synced.


## 2027-01-02 Audit fix: permanent provider error metadata overrides retryable labels

- `provider_error_from_value` now scans all explicit type/code/status metadata and gives any permanent classification precedence over retryable labels, so e.g. `type: api_error` + `status: 401` is non-retryable. Added a unit regression; docs synced.


## 2027-01-02 Audit fix: viewed-session delete guard resolves relative targets

- `session_delete` RPC target selection now ignores empty/null `sessionId` and falls back to `sessionPath`/`path`; the connection viewed-session guard resolves the target with launch cwd/session dirs and compares canonical paths, closing relative-path bypasses. Extended the served viewed-delete prefix regression with a relative `sessionPath` + empty `sessionId`; docs synced.


## 2027-01-02 Audit fix: modified-path normalization preserves Windows roots

- `normalize_modified_path` now recognizes drive (`C:`) and UNC prefixes as absolute roots and clamps `..` without dropping them. Added unit regressions for drive and UNC traversal; docs synced.


## 2027-01-02 Audit fix: edit preserves mixed line endings

- `edit` now restores per-line terminators from the original file instead of converting every line to CRLF when any CRLF exists, preserving untouched LF/CR lines in mixed-ending files. Added mixed/CRLF restoration unit regressions; docs synced.


## 2027-01-02 Audit fix: truncated SSE streams fail instead of succeeding partially

- `consume_sse` now reports whether a callback stopped consumption; Anthropic requires `message_stop`, Responses requires a terminal response event, Google requires `finishReason` (stopping once seen), and OpenAI completions require `[DONE]` or `finish_reason`. Premature EOF returns retryable `unexpected EOF before terminal SSE event`. Added a truncated completions mock-HTTP regression; docs synced.


## 2027-01-02 Audit fix: model changes persist and emit clamped thinking levels

- Extracted `apply_model_selection` used by `set_model`/`cycle_model`: when clamping changes thinking level, a `thinking_level_change` entry is appended and `ThinkingLevelChanged` emitted, keeping reopens and multi-switch sequences consistent. Added a regression across reasoning/non-reasoning models; docs synced.


## 2027-01-02 Audit fix: compaction cancellation uses structured errors

- Added `SummarizationError.cancelled` (set by Aborted stop reason and cancelled retry sleeps) and used it for `CompactionEnd.aborted` and abort/error sequence accounting instead of `err.contains("cancelled")`. Added a regression where a provider 400 error contains "cancelled" and verifies aborted=false/error_seq increment; docs synced.


## 2027-01-02 Audit fix: sampling params cannot override reasoning controls

- Added `reasoning_effort` and `enable_thinking` to the reserved sampling keys and extended the OpenAI-compatible sampling regression to assert thinking-derived values win; added a reserved-key unit test. Docs synced.


## 2027-01-02 Audit fix: column overlays keep width across wide CJK characters

- `overlay_ansi_columns` now replaces partially overlapping wide characters with spaces outside the overlay range instead of dropping them, preserving line display width and style restoration. Added boundary regressions for wide characters starting before/ending after the overlay; docs synced.


## 2027-01-02 Audit fix: copying an empty editor row yields empty text

- Editor row rendering now always records the copy prefix boundary even when the visible content width is zero, so selecting/copying an empty input row excludes `> `/`  `. Added a render-and-extract regression; docs synced.


## 2027-01-02 Audit fix: in-memory unread cursor rebaselines after compaction

- `observe_session_unread` now drops its seen cursor to the current message count when entries disappear, so later messages above the compacted count mark a non-current session unread. Added a compaction/growth regression; docs synced.


## 2027-01-02 Audit fix: bracketed paste overflow drains remainder without leaking input

- `read_bracketed_paste_with` now drains beyond the 10 MiB storage cap until the `201~` marker (including split markers), preventing overflow bytes from returning to the keyboard parser. Covered by the paste reader regression; docs synced.


## 2027-01-02 Audit fix: ControlStore group retention uses finished_at

- GC keeps terminal groups for the retention window based on `finished_at.max(created_at)`; extended GC regression verifies a long-running recently finished group survives; docs synced.


## 2027-01-02 Audit fix: TUI view-meta application clears stale session metadata

- `apply_view_meta`/`apply_view_snapshot` now always replace `current_session_file`/`current_session_label` from incoming meta (clearing absent values and clearing labels on identity change). Added regression; docs synced.


## 2027-01-02 Audit fix: TUI compaction rebuild clears optimistic prompt state

- Compaction/snapshot rebuilds clear stale optimistic entry indexes and pending markers; regression covers state reset; docs synced.


## 2027-01-02 Audit fix: prune_inactive preserves concurrently created sessions

- `prune_inactive` now evicts only the exact checked `Arc<SessionEntry>` pointers from the current entry vector instead of overwriting it with a stale snapshot; added concurrency regression; docs synced.


## 2027-01-02 Audit fix: dipi serve acquires store lock before touching socket

- Hub/ControlStore lock acquisition now happens before socket unlink/bind, with release on bind failure; concurrent-startup regression verifies only one serve takes ownership; docs synced.


## 2027-01-02 Audit fix: session_view_unsubscribe ordered after subscribe

- Unsubscribe is handled on the ordered normal dispatcher instead of the control lane; regression verifies ordering; docs synced.


## 2027-01-02 Audit fix: oversized bulk frames rejected and resynced

- Bulk frame enqueue rejects frames over per-frame/budget limits without pending accounting; broadcaster marks degraded and requests resync. Added outbox regression; docs synced.


## 2027-01-02 Audit fix: constant_time_eq uses usize length difference

- Length XOR now uses `usize` so 256-byte longer tokens are rejected; regression verifies extended NUL padding fails; docs synced.


## 2027-01-02 Audit fix: Unix ControlStore lock uses flock ownership

- Unix lock acquisition uses advisory flock with inode verification and own-file-only cleanup on drop; concurrent writer/drop ownership regressions; docs synced.


## 2027-01-02 Audit fix: embedded session-file validation excludes active session parent

- Embedded validation roots include only server agent/session directories, rejecting a sibling file in the active session parent; regression added; docs synced.


## 2027-01-02 Audit fix: live session_list includes firstMessage

- Hub live summary populates `firstMessage` from cached preview metadata so unnamed titles stay stable; hub test updated; docs synced.


## 2027-01-02 Audit fix: read_bounded_line excludes trailing newline

- Bounded line reader counts payload excluding the newline delimiter; regression covers an exactly-limit frame; docs synced.


## 2027-01-02 Audit fix: MCP transport/server errors redacted

- MCP error Display, manager diagnostics, and JSON-RPC error handling pass through `redact_sensitive` before exposure; regression added; docs synced.


## 2027-01-02 Audit fix: MCP stdio writes poison transport on interruption

- Cancelled/timed-out/failed stdio writes poison/close the transport and fail pending calls so partial lines cannot corrupt the stream; regression added; docs synced.


## 2027-01-02 Audit fix: MCP stdio parser ignores server requests

- `parse_stdio_response` skips messages containing `method`, preventing id-colliding server requests from being treated as responses; tests extended; docs synced.


## 2027-01-02 Audit fix: embedded RPC spawns long-running bash/get_mcp_prompt

- Embedded RPC now spawns `bash` and `get_mcp_prompt` with abort tokens so `abort_bash` stays responsive; integration regression added; docs synced.


## 2027-01-02 Audit fix: embedded RPC uses bounded stdin frames

- Embedded RPC reads stdin lines with `read_bounded_line` and `MAX_WIRE_FRAME_BYTES`, returning explicit oversized errors and continuing; regression added; docs synced.


## 2027-01-02 Audit fix: MCP uses negotiated protocol version

- HTTP and stdio transports persist the initialize `protocolVersion` and send it on later requests; negotiation regression added; docs synced.


## 2027-01-02 Audit fix: workspace read_file rejects non-regular files

- Workspace read checks `metadata.is_file()` before opening so FIFOs/devices cannot hang reads; Unix FIFO regression added; docs synced.


## 2027-01-02 Audit fix: print and JSON modes propagate stdout failures

- Print mode returns nonzero on stdout write/flush errors; JSON event callbacks record write failures and fail the run; unit/integration regressions added; docs synced.


## 2027-01-02 Audit fix: read clamps offset/limit overflow

- Read tool saturates `start_line + limit`, clamps huge limits, and treats `limit: 0` as empty output without a bogus continuation offset; regressions added; docs synced.


## 2027-01-02 Audit fix: grep strips CR from CRLF lines

- Grep trims trailing `\r` per CRLF line before regex/context/output; CRLF regression added; docs synced.


## 2027-01-02 Audit fix: relative session cwd resolves against process directory

- Added `normalize_session_cwd` and used it for session create/open/fork and `default_session_dir` so relative cwd paths do not duplicate segments; regression added; docs synced.


## 2027-01-02 Audit fix: session tool messages preserve whitespace

- `session_send`/`session_ask`/legacy request messages validate non-blank without trimming (`arg_content_str`), preserving indentation/trailing newlines; regression added; docs synced.


## 2027-01-02 Audit fix: session loader matches catalog header/line rules

- `load_raw_entries_limited` rejects malformed/invalid-UTF-8 content before the header and skips invalid UTF-8/JSON lines after a valid header; tests extended; docs synced.


## 2027-01-02 Audit fix: bash partial-line diagnostic reports cut line length

- CaptureState tracks bounded recent line lengths and truncation diagnostics report the original cut line's total length; regression added; docs synced.


## 2027-01-02 Audit fix: template args handle embedded quotes and escapes

- `parse_command_args` supports quotes inside tokens and unquoted backslash escapes; extended regression; docs synced.


## 2027-01-02 Audit fix: fast token estimate honors context edits

- `estimate_context_tokens_fast` projects messages with `context_edit` replacements/removals when edits exist; regression added; docs synced.


## 2027-01-02 Audit fix: post-loop continuation resets abort token

- Settlement continuation after a just-before-idle abort installs a fresh cancel token/abort slot and clears `run_aborted`; mock-HTTP race regression added; docs synced.


## 2027-01-02 Audit fix: provider/model/override headers merge case-insensitively

- Header maps merge case-insensitively across provider/model/modelOverride/resolved scopes so model headers win and duplicates are removed; regression added; docs synced.


## 2027-01-02 Audit cleanup: remove orphaned modes test file

- Removed unreferenced `crates/dipi-client/src/modes/tests.rs` that was not declared by `modes/mod.rs` and referenced removed APIs. Docs synced.


## 2027-01-02 Eighth whole-repository audit verification

- All 56 planned findings (19 original + 19 addendum + 18 addendum 2) plus removal of the orphaned `modes/tests.rs` file are fixed with focused regressions and synced docs.
- Verification passed: `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets --offline -- -D warnings`; `cargo test --workspace --offline` (153 dipi-tui tests including perf, full integration/PTY suite); `bash scripts/check_legacy_brand.sh`; `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu --offline`; `cargo build --release --target x86_64-pc-windows-gnu --offline`; `cargo build --release --target x86_64-unknown-linux-musl --offline`.
- Deployed static musl binary atomically to `~/.me/bin/dipi` and verified `dipi --version` reports `0.1.0` (static-pie ELF).


## 2027-01-02 Ninth whole-repository audit plan

- Scope: full repository review across all workspace crates (`dipi-ai`, `dipi-core`, `dipi-tools`, `dipi-skills`, `dipi-mcp`, `dipi-session`, `dipi-hub`, `dipi-serve`, `dipi-client`, `dipi-tui`, `dipi-cli`), docs/scripts, and tests; expected load: one local user with shared serve/TUI sessions plus remote protocol clients and parallel requests/tools.
- Planned findings (20): (1) `abort_retry` is lost when called after `AutoRetryStart` is emitted but before the retry cancel token is installed, and the existing retry abort integration test fails under the race; (2) retry exhaustion emits two `AutoRetryEnd` events because both the retry loop and the outer run loop emit the terminal failure; (3) `--name` persistence failures are silently discarded for embedded CLI startup and new hub sessions; (4) empty `DIPI_AGENT_DIR`/`DIPI_SESSION_DIR` env values resolve to the current directory instead of being ignored like `doctor`; (5) `normalize_modified_path` still pops UNC share roots (`//server/share/..`) and its test encodes the wrong result; (6) prompt file/context markup inserts raw paths/names into XML attributes (`@file`, TUI pending text files, project context paths); (7) `read`/`edit`/`grep` open non-regular files (FIFO/devices) and hang or loop forever; (8) `read`/`ls` ignore cancellation during long scans; (9) session tool array targets and request targets are not trimmed unlike scalar IDs; (10) YAML frontmatter inline comments misparse booleans and quoted scalars; (11) MCP prompt catalog names/argument names and prompt message roles are not sanitized/redacted/bounded; (12) concurrent MCP HTTP 404 reinitializations race on session IDs; (13) MCP HTTP single-object responses accept mismatched/missing JSON-RPC ids; (14) MCP `resource_link` blocks drop their description; (15) MCP `!command` config resolution ignores the resolved env map; (16) secret redaction produces invalid JSON for object/array sensitive values; (17) debug logs are created with default permissions and Windows `~`/`USERPROFILE` expansion is missing; (18) failed TUI prompts lose drained pending attachments; (19) TUI state saves use a fixed temp path/default permissions and race across concurrent TUIs; (20) TUI markdown closes code fences without checking fence length or trailing info.
- Plan: fix each finding in its own focused commit with unit and functional regressions plus synced docs (`README` when user-facing, `AGENTS`, `DECISIONS`, `PROGRESS`, `SUMMARY`, `TODO`), then run the full verification matrix, deploy the static musl binary, and push all commits.


## 2027-01-02 Audit fix: publish retry abort token before retry events

- `run_assistant_with_retries` now installs the retry cancel token in `abort_retry_slot` before emitting `AgentEnd`/`AutoRetryStart`, and clears it after the retry wait completes. Added a deterministic core regression whose event callback calls `abort_retry` synchronously on `AutoRetryStart`; the existing retry-abort integration regression no longer races. Docs synced.


## 2027-01-02 Audit fix: emit AutoRetryEnd exactly once

- Retry loop now owns every `AutoRetryEnd` emission, including resolve-for-stream failures and aborted retried attempts, and the outer run loop no longer duplicates it. Added an exhausted-retry mock-HTTP regression asserting one failure event; docs synced.


## 2027-01-02 Audit fix: propagate startup session-name persistence failures

- Embedded CLI `--name` now reports and fails on `append_session_info` errors, and Hub new-session creation propagates `set_session_name` failures. Added a core persistence-error regression; docs synced.


## 2027-01-02 Audit fix: ignore empty agent/session directory env overrides

- Added `env_path` to ignore empty `DIPI_AGENT_DIR`/`DIPI_SESSION_DIR` values and wired it through `AppPaths`, hub runtime/hub, CLI, and doctor. Added pure unit and CLI integration regressions (`--list-models` with empty env reads `<home>/.dipi`); docs synced.


## 2027-01-02 Ninth whole-repository audit plan addendum

- Additional findings from crate-level review (22 new): (21) a synchronous `abort_retry` reaction to `AutoRetryStart` could observe a not-yet-installed token (covered by fix above); (22) retry exhaustion duplicated `AutoRetryEnd` and aborted retried attempts reported success (covered above); (23) an abort issued immediately after prompt submission is lost because the fresh cancel token is installed inside the spawned run task; (24) standalone bash results can be appended to a different session after switch/new/fork; (25) compaction credential-resolution failure does not increment `error_seq`; (26) OpenAI-completions non-streaming fallback appends thinking after answer text; (27) present-but-null `error` fields abort otherwise successful OpenAI-compatible/Google streams; (28) `Retry-After` millisecond conversion can overflow on large headers; (29) TUI optimistic prompts with pending text-file attachments are never reconciled against authoritative view items; (30) delete-confirmation modal hit columns omit the main-pane x offset, so clicks on Cancel can confirm deletion; (31) `/delete 0` and `/resume 0` resolve to the first session; (32) session switches leave stale autocomplete state; (33) accepting autocomplete with the cursor mid-token corrupts the remaining suffix; (34) autocomplete acceptance and Tab insertion corrupt editor undo granularity; (35) autocomplete overlay hit-testing ignores pane columns and steals sidebar clicks; (36) modal/fold hit maps ignore x bounds so sidebar/right-panel clicks can answer questions or toggle folds; (37) `session_request_status`/`session_request_cancel` bypass `sessionControl` action policy; (38) watch creation wrongly applies `allowedTargets` to the caller's own notify-owner session; (39) session catalog accepts malformed pre-header lines/UTF-8 that open rejects; (40) `session_delete` with a relative `sessionPath` can take the saved branch for a live session and delete it without aborting/clearing queues; (41) `remove_live_by_file` matches when both canonicalizations fail; (42) idempotent `session_request` replay fails after the target is no longer live; (43) `create_branched_session` with `persist=false` returns a non-existent session file; (44) attached remote sessions never send `init_client`, leaving connection launch cwd/options unset.
- Plan: fix each additional finding in its own focused commit with unit/functional regressions and synced docs, then complete full verification, static musl deployment, and push.


## 2027-01-02 Audit fix: preserve UNC share roots in path normalization

- `normalize_modified_path` now protects the `//server/share` root from `..` popping and updated the regression expectation plus deeper traversal cases; docs synced.


## 2027-01-02 Audit fix: escape XML attributes in prompt file/context markup

- Centralized `escape_xml` in `dipi_ai::util`, reused by skills, and escaped CLI `@file` and TUI pending text-file `<file name>` attributes and project-context paths. Added unit regressions for helper, file markup, project context, and TUI pending-file markup; docs synced.


## 2027-01-02 Audit fix: file tools reject non-regular files

- `read`, `edit`, and explicit-file `grep` now reject FIFOs/devices/directories with a clear error instead of blocking or looping indefinitely. Added Unix FIFO/`/dev/zero` regressions for all three tools; docs synced.


## 2027-01-02 Audit fix: read and ls honor mid-scan cancellation

- Added per-line cancellation checks in `read` and per-entry checks in `ls`; multi-thread regressions cancel a large line scan and directory iteration and assert `Operation aborted`. Docs synced.


## 2027-01-02 Audit fix: trim session tool array target IDs

- Array targets and request entries now trim session IDs and reject blank string targets consistently with scalar IDs. Added unit regressions; docs synced.


## 2027-01-02 Audit fix: YAML frontmatter inline comments

- Frontmatter scalars now strip unquoted inline comments respecting quotes/escapes before boolean/null/quoted parsing. Added regression covering commented boolean, double-quoted description, and unquoted `#` values; docs synced.


## 2027-01-02 Audit fix: sanitize MCP prompt catalog metadata and roles

- MCP prompt/argument names and prompt message roles are now redacted, control/whitespace-sanitized and length-bounded in catalog lines, `prompts_json`, and rendered prompt content. Added unit regressions for malicious long/newline/secret labels and roles; docs synced.


## 2027-01-02 Audit fix: serialize MCP HTTP 404 reinitialization

- HTTP MCP 404 recovery now takes a reinitialization lock and skips duplicate reinit using an epoch check, then retries each request on the fresh session. Added a concurrent `join!(list_tools, list_tools)` regression asserting one shared second initialize and both calls succeeding; docs synced.


## 2027-01-02 Audit fix: reject mismatched MCP HTTP response IDs

- Single-object MCP HTTP responses now require the matching JSON-RPC id, rejecting missing/mismatched ids instead of returning another request's result. Added response-normalization unit regressions; docs synced.


## 2027-01-02 Audit fix: keep MCP resource_link descriptions

- MCP `resource_link` content blocks now include their description (and mime type) in the rendered text. Added a unit regression; docs synced.


## 2027-01-02 Audit fix: MCP config !command sees resolved env

- MCP config `!command` resolution now applies the resolved env map to the helper process so it can reference earlier env entries. Added integration assertion for `!printf "$TOKEN"`; docs synced.


## 2027-01-02 Audit fix: redact nested JSON container secrets

- JSON redaction now consumes whole balanced object/array values under sensitive keys instead of stopping at the first comma/bracket, keeping redacted JSON valid and leak-free. Added array/object container regressions; docs synced.


## 2027-01-02 Audit fix: debug log permissions and home expansion

- Debug log files now use owner-private 0600 permissions (new parent dirs 0700) and `~/`/`~\` expand through the shared HOME/USERPROFILE/HOMEDRIVE+HOMEPATH resolver. Extended debug-log tests for permissions and Windows-style home lookup; docs synced.


## 2027-01-02 Audit fix: reconcile TUI optimistic prompts with attachments

- Optimistic prompt pending keys now use the full sent message when text files are attached, and indexed removal trusts the op-id index. Added a spawn/reconciliation regression with a pending text file; docs synced.


## 2027-01-02 Audit fix: restore TUI prompt attachments on failure

- Failed TUI prompt RPCs now restore drained pending images/text files (merging ahead of newly added pending attachments) and restore raw editor text; backups are dropped on success and stale-session results. Added a failure-restoration regression; docs synced.


## 2027-01-02 Audit fix: TUI state uses unique private atomic saves

- `save_tui_state_to` now writes via `write_private_file_atomic` (0600) and creates missing parent dirs 0700. Added concurrent multi-thread writer regression checking valid load, no temp leftovers, and private permissions; docs synced.


## 2027-01-02 Audit fix: TUI markdown fence closing rules

- TUI markdown now requires closing fences to use the opening marker char, a length at least as long as the opener, and only trailing whitespace, keeping inner shorter/info fences as code. Added nested-fence regression; docs synced.


## 2027-01-02 Audit fix: abort immediately after submit is not lost

- Fresh run cancel tokens are now installed under `dispatch_lock` before spawning the run loop, preventing an abort in the scheduling window from being ignored. Added a deterministic current-thread test with a stalled provider that expects `abort()` to settle before the model request; docs synced.


## 2027-01-02 Audit fix: standalone bash output stays with its session

- Standalone/RPC bash now persists its `BashExecutionMessage` only if the active session id/file still matches the captured starting identity. Added an async switch test verifying old command output is absent from the new session; docs synced.


## 2027-01-02 Audit fix: compaction credential failure advances error_seq

- Compaction credential resolution failures now increment `error_seq` like other compaction errors. Added a unit regression with a missing-api-key provider; docs synced.


## 2027-01-02 Audit fix: OpenAI non-streaming fallback thinking order

- Reordered non-streaming OpenAI-compatible response conversion so thinking precedes answer text. Added JSON-fallback regression asserting block order; docs synced.


## 2027-01-02 Audit fix: ignore present-but-null provider error fields

- OpenAI-compatible, Google, and OpenAI Responses stream parsing now ignores `"error": null` instead of raising synthetic retryable errors. Added per-provider null-error streaming regressions; docs synced.


## 2027-01-02 Audit fix: Retry-After overflow safety

- `header_retry_after` now saturates seconds-to-milliseconds conversion. Added a unit test with an overflowing header value and normal value; docs synced.


## 2027-01-02 Audit fix: delete confirmation hit columns include main_x

- Delete modal button hit ranges now include the main-pane x offset; clicking visible Cancel cancels instead of falling outside/mis-hitting Delete. Added a render-and-click regression with sidebar visible; docs synced.


## 2027-01-02 Audit fix: reject /resume 0 and /delete 0

- Numeric session indexes now require a positive 1-based value; zero emits an error notification and sends no RPC. Added a slash-command regression for both commands; docs synced.


## 2027-01-02 Audit fix: autocomplete replaces the whole token

- Mid-token autocomplete acceptance now splices through the token end and avoids double separators; added file and slash completion regressions; docs synced.


## 2027-01-02 Audit fix: autocomplete and Tab undo granularity

- Autocomplete acceptance now records an undo snapshot and Tab inserts two spaces as one edit. Added single-step undo regressions for both; docs synced.


## 2027-01-02 Audit fix: autocomplete overlay ignores out-of-pane clicks

- Autocomplete click hit testing now requires the main-pane x range, preventing sidebar rows under the overlay from accepting completions. Added render/click regression; docs synced.


## 2027-01-02 Audit fix: modal and fold hits are pane-safe

- Question modal options now require the modal box column range, sidebar clicks no longer fall through to transcript folds, and right-panel/border clicks cannot toggle folds. Added combined render/click regression; docs synced.


## 2027-01-02 Audit fix: session switch clears stale autocomplete

- View snapshot identity changes now clear autocomplete state before restoring the target draft. Added a two-session snapshot regression; docs synced.


## 2027-01-02 Audit fix: request status/cancel enforce sessionControl policy

- Added action-policy checks to `control_request_status` and `control_request_cancel`. Added hub unit regressions for disabled and allowlisted policies; docs synced.


## 2027-01-02 Audit fix: watch allowedTargets does not reject self owner

- Watch creation no longer applies allowedTargets to an Agent caller's own notify owner session while still enforcing target policy. Added a restricted-policy watch regression; docs synced.


## 2027-01-02 Audit fix: session catalog rejects malformed pre-header lines

- Session catalog info scanning now mirrors loader/header rules by requiring the first non-empty line to be a valid UTF-8 session header. Added malformed JSON/UTF-8 regression; docs synced.


## 2027-01-02 Audit fix: missing live-session files do not cross-match

- `remove_live_by_file` now requires successful canonicalization on both sides (or exact string equality). Added a hub test with a deleted live file and unrelated missing path asserting the live entry remains; docs synced.


## 2027-01-02 Audit fix: relative live session delete aborts and removes live entry

- Session delete now resolves relative path targets against connection launch cwd before live lookup, and `remove_live_by_file` defensively aborts/clears matched live sessions. Added a hub RPC regression using `../agent/...` relative path; docs synced.


## 2027-01-02 Audit fix: idempotent request replay survives target removal

- Moved idempotency-ledger lookup before target/owner/chain resolution while retaining the transactional recheck. Added a hub test replaying a key after `delete_live_by_session`; docs synced.


## 2027-01-02 Audit fix: non-persisted sessions reject branching

- `create_branched_session` now errors clearly for `persist=false` sessions instead of claiming a phantom JSONL path. Added store regression asserting no state mutation; docs synced.


## 2027-01-02 Audit fix: attached remote connections initialize launch context

- `create_remote_session` now sends `init_client` with options/cwd before `session_create`, matching unattached connect and reconnect behavior. Updated backend mock tests and added cwd/options assertions; docs synced.


## 2027-01-02 Ninth whole-repository audit verification

- All 42 distinct findings (20 planned + 22 addendum; the addendum repeated the two already-fixed retry findings) are fixed in focused commits with unit/functional regressions and synced docs: retry abort token/event ordering, early run abort token, standalone bash session identity, compaction error sequence, provider fallback/order/null-error/Retry-After handling, nested JSON secret redaction, empty env dirs, startup name persistence, UNC normalization, XML prompt escaping, file tool non-regular/cancellation safety, session target trimming, YAML comments, MCP prompt metadata/HTTP id/reinit/resource_link/config-env, debug log privacy/home, TUI attachment reconciliation/restore, state atomic saves, markdown fences, delete-modal/zero-index/autocomplete/undo/pane-safe interactions, control policy checks, catalog pre-header validation, relative live delete/remove matching, idempotent replay, non-persisted branching, and attached remote `init_client`.
- Verification passed: `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets --offline -- -D warnings`; `cargo test --workspace --offline`; `bash scripts/check_legacy_brand.sh`; `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu --offline`; `cargo build --release --target x86_64-pc-windows-gnu --offline`; `cargo build --release --target x86_64-unknown-linux-musl --offline`.
- Deployed the static musl binary atomically to `~/.me/bin/dipi` and verified `dipi --version` reports `0.1.0` (static-pie ELF).

## 2027-01-02 Tenth whole-repository audit planned

- Planned 20 findings plus 4 addendum findings for focused one-problem-per-commit fixes with unit/functional regressions and synced docs: local user prompt source-header corruption and `clientOpId` optimistic reconciliation; TUI `/clear` view resurrection; serve socket/token parent-directory chmod; TUI `/model` exact-match selection; delete-current fallback session inheritance; stale hub session leases after entry replacement; `ensure_live_target` session-id verification; idempotent request replay mode; relative live session rename; redaction JSON corruption; `modelThinkingLevels` clamping; retry-abort aborted status; MCP prompt metadata in commands; MCP url/command transport conflict; embedded steer/follow_up idle rejection; print/JSON multi-message exit status; grep byte-boundary omission notice; `/ws` bearer scheme parsing; iterative session tree building; plus addendum fixes for `WsStream` task cancellation, workspace-name persistence rollback, HTTP startup cleanup, and MCP stdio EOF close ordering.

## 2027-01-02 Audit fix: user send prompts stay verbatim

- `Hub::control_send` now prepends the cross-session source header only for Agent senders; local User/TUI prompts persist exactly as typed. `source_header` for User returns `user` for ask envelopes. Added hub regression asserting verbatim User prompts and preserved Agent source headers; docs synced.

## 2027-01-02 Audit fix: clientOpId reconciles expanded optimistic prompts

- `OutgoingMessage.clientOpId` is now recorded in the persisted prompt origin (`PromptOrigin.clientOpId`), copied into user view items (`ViewItemKind::User.client_op_id`), and used by the TUI to remove the local optimistic entry even when the server expands skill/template text so raw text no longer matches. Added hub origin regression and TUI/view-model reconciliation tests; docs synced.

## 2027-01-02 Audit fix: /clear hides old view items until snapshot

- TUI `/clear` records current view item ids as cleared; subsequent streaming patches updating those items no longer resurrect transcript rows, while new items and the next snapshot display normally. Added streaming-clear/snapshot regression; docs synced.

## 2027-01-02 Audit fix: serve never chmods existing parent directories

- `dipi serve` socket setup and HTTP token generation now create missing parent directories owner-private (0700) but leave existing shared directories (e.g. `/tmp` or home) untouched; socket/token files remain 0600. Added permission regression; docs synced.

## 2027-01-02 Audit fix: /model prefers exact identifier matches

- TUI `/model <query>` now checks exact provider/id, id, and display-name matches before substring/name search, so `gpt-5.1` no longer selects an earlier `gpt-5.1-codex` entry. Added RPC request capture regression; docs synced.

## 2027-01-02 Audit fix: delete-current fallback inherits session settings

- TUI `/new` request payload construction is shared with the delete-current fallback flow, so deleting the only session now creates the fresh session with the current model/thinking and workspace cwd instead of launch defaults. Added request-builder and mocked delete-flow regressions; docs synced.

## 2027-01-02 Audit fix: sync_leases replaces stale entry guards

- `Hub::sync_leases` now verifies each stored `LeaseGuard` still belongs to the currently resolved `SessionEntry` (by `Arc` identity) and replaces stale guards left after a session is evicted and reopened under the same id, so the reopened entry stays leased and protected from TTL pruning. Added a hub regression covering watch-pinned reopen; docs synced.

## 2027-01-02 Audit fix: ensure_live_target verifies opened session id

- `Hub::ensure_live_target` now requires the opened entry's `sessionId` to equal the requested target id; a session file belonging to another session is rejected, and a newly opened mismatched entry is evicted from the live index (an already-live other session is left untouched). Added hub regression; docs synced.

## 2027-01-02 Audit fix: idempotent request replay preserves group mode

- Durable request replay now returns the recorded request group's aggregate mode (parsed from `group.mode`) instead of echoing the caller's new `spec.mode`; added regression replaying a stored key with a different mode; docs synced.

## 2027-01-02 Audit fix: relative sessionPath rename targets live session

- `session_rename` now resolves relative `sessionPath` strings against the connection launch cwd before live lookup (and before disk resolution), so a live session addressed by relative path is renamed in memory/JSONL instead of opening a duplicate disk handle. Added hub RPC regression; docs synced.

## 2027-01-02 Audit fix: redaction keeps JSON valid

- Secret-like text inside valid JSON string values (for example `Authorization:`, `password:`, `token=`) is now redacted on decoded content and re-encoded, with sensitive field values replaced structurally, so `redact_sensitive` preserves valid JSON and raw spans for unchanged strings. Added JSON-string redaction regression; docs synced.

## 2027-01-02 Audit fix: per-model thinking levels are clamped

- `resolve_session_model_settings` now applies `model.clamp_thinking` to configured `modelThinkingLevels` values (like default level) so non-reasoning models or maps hiding a level never report an unsupported thinking level. Added model-registry regression; docs synced.

## 2027-01-02 Audit fix: retry-loop early cancel marks run aborted

- `run_assistant_with_retries` now sets `run_aborted` when it observes cancellation at loop entry (including an in-flight retried attempt), so aborting in the window between outer loop checks and retry entry settles with `aborted: true` and still emits the retry-end event. Added agent regression; docs synced.

## 2027-01-02 Audit fix: MCP command metadata uses sanitized prompt catalog

- `AgentSession::get_commands` now builds MCP prompt commands from `McpManager::prompts_json` so `/mcp:server:prompt` entries, source info, argument labels, and descriptions inherit redaction, control-stripping, and length bounds instead of exposing raw server metadata. Added agent regression; docs synced.

## 2027-01-02 Audit fix: reject conflicting MCP command+url servers

- MCP config validation now rejects entries specifying both `command` and `url` instead of letting validation accept one transport while resolution silently picked stdio; `resolve_servers` also skips manually constructed dual-transport configs with a diagnostic. Added config regression; docs synced.

## 2027-01-02 Audit fix: embedded RPC steer/follow_up reject idle targets

- Embedded RPC `steer` and `follow_up` now dispatch through `AgentSession::send_with_mode` (Steer/FollowUp) so idle sessions return `not_streaming` instead of silently stranding a queued prompt, matching serve v2 semantics. Added CLI RPC integration regression verifying rejection and empty queues; docs synced.

## 2027-01-02 Audit fix: print/JSON exit nonzero on any failed multi-prompt

- Print mode now checks every prompt result (not only the last) and reports errors from all failed/aborted prompts before returning nonzero; JSON mode computes its exit code from all prompt results. Added CLI integration regression with failing then succeeding prompts in both modes; docs synced.

## 2027-01-02 Audit fix: grep reports omission at exact byte boundary

- `push_grep_output` now reports when a line is omitted; grep marks truncation true (`bytes`) when an omitted line leaves retained output exactly at the 50KB limit so the truncation notice/details cannot disappear at that boundary. Added byte-boundary regression; docs synced.

## 2027-01-02 Audit fix: /ws accepts case-insensitive Bearer scheme

- Serve HTTP `/ws` Authorization parsing now trims header whitespace, matches `Bearer` case-insensitively (RFC 7235 auth schemes), and tolerates extra spaces between scheme/token while rejecting extra fields; added handshake regressions. Docs synced.

## 2027-01-02 Audit fix: iterative session tree building

- `SessionManager::get_tree_value` now builds nodes with an explicit stack instead of recursion, avoiding stack overflow on very long linear session chains. Added 25k-entry linear-chain regression; docs synced.

## 2027-01-02 Audit fix: WsStream drop cancels bridge tasks

- `WsStream` now owns a cancel token that its reader/writer bridge tasks select on; dropping the stream cancels both tasks (including blocked socket reads/pong/writes) so underlying split socket halves are released and the peer sees EOF instead of a leaked reader task. Added client regression; docs synced.

## 2027-01-02 Audit fix: workspace-name header rolls back on persist failure

- `AgentSession::set_workspace_name` now restores the previous in-memory `workspaceName` header value (including absent) when `persist_snapshot` fails, so failed persistence cannot leave memory diverging from disk. Added agent persistence-failure regression; docs synced.

## 2027-01-02 Audit fix: failed HTTP startup cleans bound local socket

- Serve startup failures while resolving the HTTP token or binding the HTTP listener now drop the local listener, remove the Unix socket path, shut down the hub, and release the store lock instead of returning while leaving a stale socket/lock. Added serve startup-cleanup regression; docs synced.

## 2027-01-02 Audit fix: MCP stdio EOF marks closed before draining pending

- The MCP stdio reader now marks `closed` before draining pending requests while holding the pending lock, and request insertion re-checks `closed` under that lock before inserting; this closes the EOF race where a new request could insert after drain and wait until timeout. Added stdio EOF regression; docs synced.

## 2027-01-02 Audit fix: session_ask enforces pending request quota

- `Hub::control_ask` now applies the Agent `maxPendingRequestsPerSession` quota inside its durable-store mutation before inserting the ephemeral active request (matching `session_request`), so synchronous asks cannot bypass the pending-request limit. Added hub quota regression; docs synced.

## 2027-01-02 Audit cleanup: clippy warning-free audit changes

- Collapsed nested conditionals and removed redundant `trim` before `split_whitespace` introduced/left by the tenth-audit fixes so `clippy --workspace --all-targets --offline -- -D warnings` passes cleanly.

## 2027-01-02 Audit fix: deterministic question-option hit test

- The TUI modal click regression now selects the known first question option (`idx == 0`) instead of an arbitrary `HashMap` row; previously random iteration could pick the free-text custom option row, causing flaky failures. Docs synced.

## 2027-01-02 Audit cleanup: Windows startup cleanup warning

- Marked the cleanup socket path as used on non-Unix targets so Windows GNU checks stay warning-free while preserving Unix socket removal.

## 2027-01-02 Tenth whole-repository audit verification

- All 20 planned findings + 4 addendum findings + 2 follow-up findings (session_ask pending quota, deterministic question-hit regression) are fixed in focused commits with unit/functional/integration regressions and synced docs: user prompt headers/clientOpId reconciliation; `/clear` view isolation; serve existing-parent permissions; exact-first `/model`; delete-fallback inheritance; stale hub leases; target id verification; idempotent replay mode; relative live rename; JSON-valid redaction; per-model thinking clamp; early retry-loop abort status; sanitized MCP command metadata; MCP dual transport rejection; embedded idle steer/follow_up rejection; multi-prompt print/JSON failure status; grep byte-boundary notice; case-insensitive `/ws` Bearer; iterative session trees; WsStream task cancellation; workspace-name rollback; HTTP startup cleanup; MCP stdio EOF ordering; ask quota; deterministic hit test; plus clippy/non-Unix warning cleanups.
- Verification passed: `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets --offline -- -D warnings`; `cargo test --workspace --offline` (including integration/PTY/performance/doc tests); `bash scripts/check_legacy_brand.sh`; `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu --offline`; `cargo build --release --target x86_64-pc-windows-gnu --offline`; `cargo build --release --target x86_64-unknown-linux-musl --offline`.
- Deployed the static musl binary atomically to `~/.me/bin/dipi` and verified `dipi --version` reports `0.1.0` (static-pie ELF); commits pushed to origin master.

## 2027-01-02 README split into topic docs

- Split the monolithic README into a concise overview/quick-start file and topic-focused documents under `docs/` covering build, CLI, configuration, providers, MCP, tools/attachments, skills, sessions, JSON/RPC interfaces, serve protocol, shared serve, TUI layout/input/transcript/commands/sync, terminal support, diagnostics/logging, architecture, icon, and testing. All prior README content is preserved in the matching topic document.

## 2027-01-02 Eleventh whole-repository audit planned

- Whole-repository hardening audit completed across all crates with the ponytail-audit checklist; selected 20 planned findings plus 9 addendum findings for focused one-problem-per-commit remediation with unit/functional regressions, doc sync, full verification, static-musl deployment, and push:
  1. Non-streaming provider HTTP-200 error payloads and failed Responses status handling;
  2. Provider reasoning/refusal/safety content and blocked finish-reason preservation;
  3. Secret redaction field-name variants, JSON string line boundaries, tabs, Bearer values, and escaped quotes;
  4. Provider auth-header conflicts, Azure Responses API-key/query URL construction, and Anthropic OpenRouter affinity defaults;
  5. Path helper safety for existing directories and tilde double-separator expansion;
  6. Mixed line-ending preservation through edit insertions/deletions;
  7. Edit file-size/diff-detail bounds and cancellation during expensive work;
  8. Gitignore ancestor boundary (stop outside repo/workspace root);
  9. Grep context buffer bounded to truncated previews;
  10. Session projection model/timestamp fidelity after reload and pruning;
  11. Session HTML export overwrite guard and complete path history;
  12. Session branch/persistence integrity (fail-closed history reload, branch session_dir update, migrated flag clearing);
  13. Watch cleanup semantics (targetClosed/continue, terminal watch history untouched);
  14. Empty idempotency keys must not alias all requests;
  15. Degraded subscriber resync must not starve under constant traffic;
  16. Inbox delivery must not overwrite a concurrent ack;
  17. Serve graceful shutdown must stop HTTP accept and handle SIGINT;
  18. WebSocket handshake must preserve bytes after header terminator (server and client);
  19. HTTP/WebSocket incoming request validation (duplicate headers, strict header cap, invalid UTF-8 rejection);
  20. Serve directory resolution/normalization (env agent dir, empty --agent-dir, relative init cwd).
- Addendum findings:
  21. Core persistence failure settlement/LiveState streaming consistency;
  22. Core set_cwd rollback on persistence failure;
  23. Core streaming queue push vs run-settlement race stranding prompts;
  24. Client RemoteSession timed-out queued request must not be sent later;
  25. Client view-model malformed patch allocation/overflow bounds;
  26. Client attachment validation (zero-byte image rejection, NUL check before truncation);
  27. TUI session targeting safety (ambiguous /delete prefix, stale rename target);
  28. TUI rendered line metadata/style preservation (sidebar filter style, OSC8 link spans after prefix, search copy metadata);
  29. TUI input parsing (plain CSI-u Enter must be Enter, not Ctrl+Enter).

## 2027-01-02 Eleventh audit fix: reject non-streaming JSON error payloads

- OpenAI-compatible, Anthropic, and Responses non-streaming fallbacks now return structured ProviderErrors for top-level error payloads and Responses `status:"failed"` (previously silently empty success and unredacted/retryability-losing failures); added provider regressions and synced docs.

## 2027-01-02 Eleventh audit fix: preserve refusal, safety, reasoning, and redacted-thinking content

- OpenAI-compatible refusal finish reasons/fields, Google safety/malformed-tool finish reasons, Responses non-streaming reasoning summaries/refusals, and Anthropic redacted_thinking blocks now map to visible content/errors and round-trip; added provider regressions and synced docs.

## 2027-01-02 Eleventh audit fix: close secret-redaction field and line-scan gaps

- Extended redaction to normalize field-name case/separators, treat newline/bracket boundaries inside JSON strings, skip tabs around separators, redact header-like token/access-token/secret values on `:`, and honor escaped quotes; added redaction regressions and synced docs.

## 2027-01-02 Eleventh audit fix: provider auth and request-route construction

- Configured auth headers now suppress generated Bearer/Google keys across completions, Responses, and Google; Azure Responses uses `api-key` and appends `/responses` before query strings; Anthropic OpenRouter affinity defaults to `x-session-id`; added regressions and synced docs.

## 2027-01-02 Eleventh audit fix: path helpers preserve existing directories and home-relative paths

- `ensure_private_dir` now leaves existing directories' permissions untouched (only newly created directories become 0700), and tilde expansion strips repeated separators so `~//etc/passwd` resolves under home; added util regressions and synced docs.

## 2027-01-02 Eleventh audit fix: edit preserves mixed line endings across insertions/deletions

- Edit now maps each original newline's terminator through matched edit spans so deleting/inserting lines no longer shifts later CRLF/LF/CR endings (new newlines inherit neighboring/default terminator); added mixed-ending regressions and synced docs.

## 2027-01-02 Eleventh audit fix: bound edit file/diff work and cancellation

- Edit now enforces a 16 MiB file-size cap before reading, honors cancellation across stages, bounds diff/patch details to 50 KiB with truncation markers, and uses overflow-safe diff size checks; added bounds/cancel regressions and synced docs.

## 2027-01-02 Eleventh audit fix: bound gitignore ancestor lookup

- Gitignore matching now stops ancestor `.gitignore` loading at the nearest `.git` repository root (or search root when no repo exists), preventing `/`, `$HOME`, or unrelated parent ignore rules from hiding workspace files; added boundary regression and synced docs.

## 2027-01-02 Eleventh audit fix: bound grep context buffer memory

- Grep before-context entries now store truncated previews and a truncation flag instead of up to 100 full 1 MiB lines; added regression and synced docs.

## 2027-01-02 Eleventh audit fix: preserve session projection model and timestamps

- Projection now parses stored entry RFC3339 timestamps for custom/branch/compaction messages, ignores empty provider/model assistant fields, and updates pruned model state from removed assistant messages; added session regressions and synced docs.

## 2027-01-02 Eleventh audit fix: HTML export overwrite guard and full history

- Export now rejects output paths resolving to the active session file and renders all path entries (including compacted history/summaries) instead of only active context; added regressions and synced docs.

## 2027-01-02 Eleventh audit fix: session branch and persistence metadata integrity

- Branch creation now uses fallible full-history loading (no partial branch on unreadable pruned history), updates `session_dir` on commit, and `persist_snapshot` clears the migrated flag after rewriting; added store regressions and synced docs.

## 2027-01-02 Eleventh audit fix: preserve watch cleanup and multi-target semantics

- Session cleanup no longer rewrites terminal watch history, cancels only owned watches, and marks observed deleted targets `targetClosed` so normal aggregation/continue notifications apply; added hub regression and synced docs.

## 2027-01-02 Eleventh audit fix: ignore blank idempotency keys

- Request idempotency now ignores empty/whitespace keys and stores trimmed keys, preventing unrelated requests from aliasing one dedup entry; added hub regression and synced docs.

## 2027-01-02 Eleventh audit fix: degraded subscriber resync under continuous traffic

- Publisher task no longer `continue`s past the resync tick when degraded and inputs keep arriving; added timing regression proving resync occurs during continuous events; docs synced.

## 2027-01-02 Eleventh audit fix: make inbox delivery ack-race safe

- Delivery rechecks pending/unacked immediately before enqueue and success/retry/held mutations guard on unacked pending state, preventing a concurrent ack from being overwritten to delivered/pending_delivery; added unit regression and synced docs.

## 2027-01-02 Eleventh audit fix: complete serve shutdown coverage

- HTTP accept loop now selects hub shutdown, active local/WebSocket connections are cancelled through a shutdown bridge, and SIGINT (Unix) / Ctrl+C (non-Unix) join SIGTERM in the orderly shutdown path; added accept-loop regression and synced docs.

## 2027-01-02 Eleventh audit fix: preserve WebSocket bytes buffered with handshake

- Server `/ws` upgrade now chains request body-prefix bytes into the frame reader and the remote client feeds handshake leftover bytes through a prefixed stream; added server/client regressions and synced docs.

## 2027-01-02 Eleventh audit fix: strict HTTP/WebSocket/local incoming validation

- Enforced strict 64 KiB HTTP header cap, merged duplicate headers safely (reject duplicate Content-Length), rejected invalid UTF-8 in local IPC frames (parse error) and WebSocket text frames (1007 close) instead of lossy replacement; added serve regressions and synced docs.

## 2027-01-02 Eleventh audit fix: unify serve agent directory and init cwd resolution

- Serve now resolves the effective agent dir (explicit/env/default) once for hub, policy settings, and debug logging, rejects empty `--agent-dir`, and normalizes relative `init_client` cwd against server cwd once; added regressions and synced docs.

## 2027-01-02 Eleventh audit fix: persistence failure settlement and LiveState consistency

- LiveState streaming is no longer toggled by assistant MessageStart/Update events; fatal assistant/tool persistence failures block settlement continuation; append_queued_prompts re-queues failing/remaining prompts; updated/added core regressions and synced docs.

## 2027-01-02 Eleventh audit fix: roll back in-memory cwd on persist failure

- `AgentSession::set_cwd` now restores cwd/session header/resources/system prompt when applying or persisting the snapshot fails; added agent regression and synced docs.

## 2027-01-02 Eleventh audit fix: serialize queue pushes with run settlement

- Public try-push queue APIs now take `dispatch_lock` and reject non-streaming targets, internal locked helpers serve run-loop callers, and inbox retryability includes `not_streaming`; added race regressions and synced docs.

## 2027-01-02 Eleventh audit fix: suppress timed-out queued remote requests

- RemoteSession's writer now skips frames whose pending request id was removed (timeout/cancel) before serialization/write; added backend regression and synced docs.

## 2027-01-02 Eleventh audit fix: bound view-model patch application and overflow

- Append/tool ops no longer allocate placeholder blocks up to an arbitrary `content_index`; version/id/sequence arithmetic uses saturating increments; added malformed-patch regression and synced docs.

## 2027-01-02 Eleventh audit fix: validate empty images and binary NULs before truncation

- Attachment loading rejects empty images and reads images bounded to 10 MiB; text attachment/workspace reads check NULs on the extra byte before truncating; added client regressions and synced docs.

## 2027-01-02 Eleventh audit fix: TUI session targeting safety

- `/delete` prefix resolution now rejects ambiguous matches and prefers exact IDs/paths; rename_target clears on new/switch/snapshot identity change; added TUI regression and synced docs.

## 2027-01-02 Eleventh audit fix: preserve TUI rendered-line metadata and filter styling

- Prepend now shifts OSC 8 link spans, search highlight wrapping preserves copy/source metadata, and sidebar filter uses LIGHT_ORANGE ANSI style; added TUI regressions and synced docs.

## 2027-01-02 Eleventh audit fix: distinguish plain CSI-u Enter from Ctrl+Enter

- `is_ctrl_enter_csi` now requires an explicit modifier containing Ctrl, and plain CSI-u/kitty Enter sequences map to `Key::Enter`; added parser regression and synced docs.

## 2027-01-02 Eleventh audit follow-up: flush shutdown response before cancelling connection

- The RPC `shutdown` handler now waits for its response frame to drain before cancelling the hub/connection shutdown bridge, so clients reliably receive the shutdown response before EOF; run pending integration tests after this fix.

## 2027-01-02 Eleventh audit correction: CSI-u plain Enter requires no modifier field

- Existing parser compatibility expects explicit modifier sequences like `13;1u` to remain unrecognized; only no-modifier `13u`/`57414u` map to Enter, while Ctrl+Enter still requires an explicit Ctrl modifier.

## 2027-01-02 Eleventh audit cleanup: Windows unused-variable warning

- Guarded `ensure_private_dir`'s existence check with `#[cfg(unix)]` so Windows GNU checks stay warning-free.

## 2027-01-02 Eleventh whole-repository audit verification

- All 20 planned findings + 9 addendum findings are fixed in focused commits with unit/functional/integration regressions and synced docs: non-streaming provider errors; refusal/safety/reasoning/redacted-thinking preservation; redaction field/line coverage; provider auth/Azure route/Anthropic affinity; path helper permissions and tilde safety; edit mixed line endings and resource bounds/cancellation; gitignore repo boundary; grep context memory; session projection timestamps/models; HTML export overwrite guard + full history; session branch/persistence integrity; watch cleanup semantics; blank idempotency keys; degraded subscriber resync; inbox ack race; serve shutdown (HTTP/SIGINT/connections) with response drain follow-up; WebSocket handshake leftover bytes; HTTP/WS/local request validation; serve agent-dir/cwd resolution; core persistence failure/LiveState/cwd rollback/queue-race fixes; client timed-out request suppression; view-model bounds; attachment empty/NUL validation; TUI delete/rename target safety, render metadata/style, and CSI-u Enter parsing (with no-modifier correction); plus Windows unused-variable cleanup.
- Verification passed: `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets --offline -- -D warnings`; `cargo test --workspace --offline` (all unit/integration/PTY/golden/performance/doc tests); `bash scripts/check_legacy_brand.sh`; `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu --offline`; `cargo build --release --target x86_64-pc-windows-gnu --offline`; `cargo build --release --target x86_64-unknown-linux-musl --offline`.
- Atomically deployed the static musl binary to `~/.me/bin/dipi` (`0.1.0`, static-pie ELF); commits pushed to origin master.

## 2027-01-02 Twelfth whole-repository audit planned

- Full-repository audit (load assumed: single developer machine, multiple concurrent
  sessions/TUI clients, remote serve over local IPC/HTTP WebSocket, mock providers in
  tests): 16 findings planned for one-problem-per-commit fixes with regression tests,
  docs sync, full verification, deployment, and push:
  1. Anthropic non-streaming fallback creates duplicate Thinking blocks for `redacted_thinking`.
  2. OpenAI Responses streaming refusal deltas split into multiple text blocks.
  3. Skill path resolution allows `~//...` to escape the home directory.
  4. MCP treats JSON-RPC `"error": null` as a failure in stdio, HTTP JSON, and SSE paths.
  5. MCP HTTP notifications do not retry transient transport/status failures like requests.
  6. MCP temp output pruning runs before writing the new file, leaving 65 files.
  7. Hub `session_wait`/`session_ask` RPCs ignore connection cancellation and dropped workers leave asks active.
  8. Serve HTTP malformed `Content-Length` is treated as zero instead of rejected.
  9. Serve HTTP 64 KiB header cap excludes the terminating CRLFCRLF.
  10. `dipi doctor` reports MCP load diagnostics but not `resolve_servers` diagnostics.
  11. `ModelRegistry::provider_api_key` accepts empty/whitespace runtime API keys as auth.
  12. TUI modal mouse events start transcript selections or divider drags underneath.
  13. Remote client WebSocket handshake skips the header size cap when headers and terminator arrive together.
  14. `WsStream` accepts invalid WebSocket fragmentation sequences without protocol error.
  15. Serve WebSocket accepts binary frames with lossy UTF-8 and silently drops invalid JSON/invalid fragments.
  16. Live `session_delete` aborts and clears queues before file removal, so a removal failure still mutates the session.

## 2027-01-02 Twelfth audit fix: single Anthropic redacted-thinking block

- Anthropic non-streaming fallback now lets the common `on_start` create each content block and no longer invokes it twice for `redacted_thinking`, so one opaque thinking block is preserved; added fallback regression and synced docs.

## 2027-01-02 Twelfth audit fix: single OpenAI Responses refusal block

- OpenAI Responses streaming refusal deltas now append into one dedicated text block instead of closing and opening a block per delta; added two-delta streaming regression and synced docs.

## 2027-01-02 Twelfth audit fix: skill path tilde safety

- `dipi-skills::format::resolve_path` now uses the shared `dipi_ai::util::expand_tilde`, keeping `~//...` and mixed-separator tilde paths under the home directory; added path regression and synced docs.

## 2027-01-02 Twelfth audit fix: ignore null JSON-RPC error fields in MCP

- MCP stdio parsing and HTTP JSON/SSE response handling now treat `"error": null` as absent, so successful responses with a null error field are not converted into failures or dropped; added stdio and HTTP/SSE mock regressions and synced docs.

## 2027-01-02 Twelfth audit fix: retry MCP HTTP notifications

- MCP HTTP notifications now use the same three-attempt/100ms retry policy as requests for transport errors and retryable statuses (408/429/5xx), while permanent statuses fail immediately; added mock-server regression and synced docs.

## 2027-01-02 Twelfth audit fix: prune MCP temp outputs after writing

- MCP truncated-output saving now prunes finalized `dipi-mcp-` temp files after writing the new file, keeping the newest 64 total instead of leaving 65; added temp-directory regression and synced docs.

## 2027-01-02 Twelfth audit fix: propagate RPC cancellation to wait and ask

- Hub `session_wait`/`session_ask` RPC dispatch now bridges the connection cancellation token into the control watch channel, and serve waits briefly for their cancellation cleanup before dropping workers; ephemeral asks are finalized cancelled and waits return promptly; added hub cancellation/cleanup regression and synced docs.

## 2027-01-02 Twelfth audit fix: reject malformed HTTP Content-Length

- Serve HTTP body reading now rejects present-but-non-numeric/negative `Content-Length` headers instead of defaulting to zero, so malformed login/WS request bodies return a 400 rather than being silently treated as empty; added serve regression and synced docs.

## 2027-01-02 Twelfth audit fix: include terminator in HTTP header cap

- Serve HTTP request header limit now counts the terminating `\r\n\r\n` bytes (`pos + 4 <= 64 KiB`), so a header block stopping just before the terminator can no longer exceed the documented 64 KiB cap; added exact-boundary regression and synced docs.

## 2027-01-02 Twelfth audit fix: report MCP resolution diagnostics in doctor

- `dipi doctor` now runs MCP config resolution (`resolve_servers`) in addition to loading, reporting unresolved env/command/url/header references as `[fail] MCP:` checks and exiting nonzero; added integration regression and synced docs.

## 2027-01-02 Twelfth audit fix: ignore blank runtime API keys

- `ModelRegistry::provider_api_key` now treats empty/whitespace-only runtime API keys as absent so auth lookup falls back to `auth.json`/models/environment instead of reporting authentication with an unusable empty key; added registry regression and synced docs.

## 2027-01-02 Twelfth audit fix: isolate TUI modal mouse input

- TUI modal key handling now consumes mouse down/drag/move/wheel events while a delete/question modal is open and routes mouse-up to modal click handling, preventing transcript selection, scrollbar drags, or divider resizes underneath the modal; added modal mouse regression and synced docs.

## 2027-01-02 Twelfth audit fix: enforce client WebSocket handshake header cap

- Remote client WebSocket handshake parsing now checks the 64 KiB header block cap including the terminating CRLFCRLF even when terminators arrive in the same chunk as the headers; added oversized single-chunk regression and synced docs.

## 2027-01-02 Twelfth audit fix: enforce client WebSocket fragmentation state

- `WsStream` now tracks an open fragmented message and sends a protocol close (1002) when a new data frame starts mid-fragment or a continuation arrives without an initial frame; added fragmentation regressions and synced docs.

## 2027-01-02 Twelfth audit fix: validate serve WebSocket frames consistently

- Serve WebSocket now accepts only text data frames, enforces fragmentation state (binary frames, continuation without start, or a new data frame mid-fragment close with 1002), validates fragmented UTF-8 (1007), and sends the normal parse error response for invalid fragmented JSON instead of silently dropping it; added serve WebSocket regression and synced docs.

## 2027-01-02 Twelfth audit fix: preserve live session on delete file failure

- Live `session_delete` now removes the session JSONL before clearing queues or aborting generation, so a storage error leaves the live session, queued prompts, and active run untouched; added Unix permission-failure regression with active queue and synced docs.

## 2027-01-02 Twelfth whole-repository audit verification

- All 16 twelfth-audit findings are fixed in one-problem commits with focused regressions and synced docs, plus a cleanup commit removing a legacy-brand token from WebSocket test data.
- Verification passed: `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets --offline -- -D warnings`; `cargo test --workspace --offline` (all unit/integration/PTY/golden/performance/doc tests); `bash scripts/check_legacy_brand.sh`; `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu --offline`; `cargo build --release --target x86_64-unknown-linux-musl --offline`.
- Atomically deployed the static-pie musl binary to `~/.me/bin/dipi` (`--version` reports `0.1.0`); commits pushed to origin master.
