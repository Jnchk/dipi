# Pi → dipi Parity Matrix

Reference source: `/home/jinchk/jinchk/pi-work/pi` (read-only). Behavior extracted from
`packages/coding-agent/docs/*`, `packages/coding-agent/src/core/*`, `packages/ai/src/*`,
`packages/agent/src/*`, `packages/mcp/src/*`, `packages/tui/src/*`, and tests/fixtures.

## Status

| Area | Pi source / docs | dipi | Status / notes |
|---|---|---|---|
| CLI options, `-p/--print`, `--mode text/json/rpc`, `--help`, `--version`, `@file`, stdin | `docs/cli.md`, `src/cli/*` | `dipi-cli::cli`, `src/main.rs` | Implemented; integration tested |
| JSON event stream (session header + JSONL events) | `docs/json.md`, `message-types.md`, `modes/json-event.ts` | `dipi-core::events`, `dipi-cli::modes` | Implemented; delta shapes and usage tested |
| RPC JSONL protocol (commands/responses/events) | `docs/rpc.md`, `rpc-commands.md`, `rpc-types.ts` | `dipi-cli::modes` | Implemented all documented core commands; tested prompt/abort/queue/fork/clone/compact/session ops |
| Providers: OpenAI-compatible, Anthropic, Google, OpenAI Responses basic | `packages/ai/src/api/*`, `docs/providers.md`, `models.md` | `dipi-ai` | Streaming SSE, incremental tool calls, thinking/reasoning, images, usage/cache, cancellation, timeout, retry; mock servers tested |
| Provider auth/config: `settings.json`, `models.json`, `auth.json`, env keys, `--api-key`, env interpolation | `docs/configuration.md`, `settings.md`, `models-configuration.md`, `environment-variables.md` | `dipi-core::{config,model_registry}` | Implemented for API keys / static auth; OAuth browser login deferred |
| Agent loop: multi-turn tool calling, parallel execution, retries, abort, queues/steering/follow-up, compaction, events | `packages/agent/src/agent-loop.ts`, `core/agent-session.ts` | `dipi-core::{agent,compaction}` | Implemented; tested multi-turn, retry, timeout, abort, follow-up queue, manual compaction |
| Session JSONL v1/v2/v3, tree/parentId, migration, fork/clone, context edits, compaction, export HTML | `docs/session-format.md`, `sessions.md`, `core/session-manager.ts` | `dipi-core::session` | Implemented; reads Pi fixtures `before-compaction.jsonl` and `large-session.jsonl`; roundtrip/compaction tests; global cross-cwd discovery/resume + immediate empty-session header persistence (dipi TUI behavior) |
| Built-in tools: read, write, edit, bash, grep, find, ls, cd (+ powershell) | `core/tools/*.ts` | `dipi-tools` | Implemented schemas/output/truncation/edit diffs/bash process handling; `cd` changes the live session working directory; native grep/find approximations vs ripgrep/fd; Windows picks Git Bash/pwsh/powershell/cmd, PowerShell tool implemented on Windows (Unix keeps unavailable error) |
| Context files & system prompt sections (AGENTS/CLAUDE/SYSTEM/APPEND, cwd, model, tools, skills, mcp) | `core/system-prompt.ts`, `docs/configuration.md` | `dipi-core::context`, `messages` | Implemented; unit tested |
| Skills: discovery locations, symlinks, frontmatter validation, collisions, XML injection, `/skill:name`, disable-model-invocation | `docs/skills.md`, `core/skills.ts` | `dipi-skills`, `dipi-core::context` | Implemented; temp symlink + real machine `~/.dipi/skills` read-only test |
| Prompt templates & arg substitution | `docs/prompt-templates.md`, `core/prompt-templates.ts` | `dipi-skills` | Implemented and tested |
| MCP client: stdio + Streamable HTTP, initialize/list/call, resources, prompts, headers/env expansion, timeout, crash isolation, naming, 20KB truncation | `docs/mcp.md`, `packages/mcp/src/*` | `dipi-mcp` | Implemented; mock stdio + HTTP integration tests pass |
| TUI: scrolling/wheel/click, streaming + waiting status marks, header context-window usage (`ctx % used/window`) + `/context`, Markdown/tables/code, phase folds + summaries, sticky expanded summaries, timeline/tool-call pairing, indented wrapped tool output, multiline CJK/IME editor, cancel, slash commands, model/session switching, row-diff rendering, resize/cleanup | `docs/tui.md`, `keybindings.md`, `packages/tui/src/*` | `dipi-cli::tui` | Implemented with ANSI + POSIX termios (Linux/macOS) and Windows Console VT raw mode (Windows) + `unicode-width`; unit tests + PTY smoke tests cover interactive rendering/input/folds/mouse/sticky summaries |
| Shared daemon: `dipi serve` local IPC (Unix UDS / Windows named pipe) JSON protocol, multi-session hub, shared live sessions/broadcast, optional HTTP+WebSocket transport with token auth (`/health`, `/ws`), unattached client handshake + pre-attach list/new/switch, TUI thin client shell with `tui.json` auto-start policy and remote `--host` WebSocket client | New architecture beyond Pi CLI (transport-independent protocol; shares core `AgentSession`) | `dipi-cli::{server,backend,local_ipc,ws,tui_config}`, `dipi-core::events` | Implemented on Linux/macOS/Windows paths; remote host client + auto-start helper integration tested on Linux, Windows cross-compiled. Browser Web UI page removed; HTTP/WebSocket retained. |
| Extension API / package manager / extension host / custom TUI extensions | `docs/extensions.md`, `packages.md` | `dipi-core::extensions` traits only | **Deferred by scope** |

## Explicitly deferred (architecture boundaries kept)

- TypeScript extension API, npm/git package install/load/hot-reload, extension process host, custom TUI extension components, extension event hooks.
- Pi's QuickJS `codemode` sandbox and `tool_search`; MCP tools are exposed directly to the model unless `hidden`/disabled.
- Browser OAuth login flows; static API keys / env / auth.json tokens supported.
- Image generation / classifier APIs, Bedrock/Vertex SigV4, OpenAI Codex OAuth transport.
- Full ripgrep/fd parity (uses Rust native search with gitignore approximation); image auto-resize pixel processing (images are passed through base64).
- `pi-web` and unrelated monorepo apps.
- Native Linux/macOS/Windows TUI and serve are supported. Remaining platform work:
  packaging Windows service/Task Scheduler and macOS launchd examples, optional
  Windows named-pipe explicit ACL hardening, and per-platform runtime acceptance tests
  on Windows/macOS machines (Linux CI also cross-compiles the Windows GNU target).

## Verification commands

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets
cargo test --workspace
cargo build --release
```
