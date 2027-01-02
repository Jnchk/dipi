# Testing

## TUI PTY smoke test

`scripts/pty_smoke.py` drives a real `dipi serve` + `dipi` TUI pair in a pseudo-terminal
(mock LLM via the agent directory) and verifies startup/unattached hints, Ctrl+N
session creation, streaming prompt + tool call/response, fold expand/collapse via
Ctrl+O, PgUp/PgDn/Ctrl+G scrolling, `/find` search/clear, `/copy message` OSC 52
sequence, terminal resize redraw, serve disconnect (`Connection lost` / automatic
reconnect after restart), and clean Ctrl+Q exit. It runs as part of
`cargo test --workspace` on Unix
(`pty_smoke_tui_startup_stream_scroll_fold_search_copy_resize_reconnect`) and can be
invoked manually with `--bin`, `--agent-dir`, `--home`, `--cwd`, and `--socket`.
Performance benchmark test `performance_benchmarks_long_sessions_first_frame_scroll_stream_folds_and_memory`
covers 1k/5k-entry first-frame render, warm-cache scrolling, streaming-style append,
fold expand/collapse, and RSS growth; run `cargo test -p dipi-tui --lib performance_benchmarks -- --nocapture`
to print the `PERF ...` metrics.
Rendered golden fixtures live in `crates/dipi-tui/tests/golden/` (markdown tables with
CJK, collapsed/expanded folds, and wide/narrow input-footer status lines);
`UPDATE_GOLDEN=1 cargo test -p dipi-tui --lib render_golden_snapshots` regenerates them
after an intentional rendering change.

## Test suites and coverage

- Cross-platform coverage: local serve/TUI tests use the platform local-IPC helper
  (Unix socket on Linux/macOS, named pipe on Windows), and a remote-host integration
  test exercises the WebSocket client + detached auto-start helper against the real
  binary. On this Linux environment verification includes Windows cross-compilation
  (`cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` / release
  cross-build); macOS shares the POSIX code path.
- `dipi-tools`: truncation, read/write/edit roundtrip, bash, grep/find/ls, and
  session `cd` working-directory tool schema.
- `dipi-session`: self-contained compatibility session fixture
  (`tests/fixtures/compat-session.jsonl`), store/catalog/context/export unit tests,
  workspace-name/cwd persistence, compaction pruning, fast context token estimate.
- `dipi-core`: compaction/provider/tool/agent unit tests including the projected
  context token-estimate equivalence test; legacy-brand residue check
  (`tests/legacy_brand.rs`).
- `dipi-skills`: frontmatter validation, symlink discovery/collisions, prompt
  templates, read-only load of the machine's `~/.dipi/skills` setup.
- `dipi-mcp`: mock stdio server + mock Streamable HTTP server covering
  initialize, tools/list, tools/call, prompts list pagination/get/arguments/rich
  content/truncation/errors, 404 session reinitialize-once retry/failure, non-ASCII/big
  results, headers/env, timeouts, SSE responses, JSON-RPC errors, crashes, server
  isolation, bounded/redacted instructions prompt lines, and default prompt arg parsing.
- `dipi-session-api` / `dipi-hub`: policy camelCase parsing and DTO serialization,
  ControlStore atomic write/corruption quarantine/single-writer lock/failed mutation
  rollback, group aggregation all/any/quorum/fail-fast, watch/wait/ask/inbox and
  request/reply recovery integration tests (including crash recovery, `server_restarted`
  failure replies, inbox dedup and watch recovery), plus v2 target-addressed protocol
  and tool/policy integration coverage.
- `dipi-client`: protocol response matching/error propagation, connection-close
  pending-request failure, event callback forwarding, host URL parsing/masking,
  `tui.json` defaults/auto-start/token precedence, shared `debug_log` sink
  behavior/redaction, pure presentation helpers, split modes/view-model tests.
- `dipi-serve`: outbox byte budgets/drain/close, HTTP auth/login/session/logout and
  cookie hooks, WebSocket cookie/Bearer/query token auth, SHA1/RFC6455 accept key,
  stalled HTTP timeout, private token permissions, shutdown cancellation, and
  serve option parsing.
- `dipi-tui`: 136 TUI unit tests split into `tests/{editor,selection,markdown,
  transcript,notifications,render,state,sessions,perf,golden}.rs` covering editor/CJK
  cursor, CSI/mouse parsing, row-diff rendering, markdown/tables, fold phases/timeline/
  indentation/wrapping/sticky summaries, historical tool-call pairing, waiting/status
  markers, layout drags/state migration, scroll follow, notifications, footer stability,
  golden snapshots, and the long-session performance benchmark.
- `dipi-cli`: 68 mock-provider/serve/PTY integration tests split into
  `tests/integration/{main,common,cli_modes,providers,sessions,tools,serve,
  serve_control,tui_pty}.rs`: mock OpenAI-compatible, Anthropic, Google and Responses
  APIs; streaming/tool-call assembly, multi-turn built-in tools, session persistence/
  continue, skills + MCP agent flow, retry/timeout/error handling, JSONL framing, RPC
  commands/abort/queue/fork/clone/compact/export, image/stdin input, PTY smoke,
  `dipi serve` UDS/HTTP/WS/shared-session, v2 control store/recovery/watch/inbox/policy
  coverage.
  Run `cargo test --workspace` and `scripts/check_legacy_brand.sh` (also covered by
  the `legacy_brand` test).
