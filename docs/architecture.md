# Architecture

```text
crates/
  dipi-ai/      shared message/model/usage/streaming types, provider dispatch and
                    streaming clients (OpenAI completions/responses, Anthropic, Google),
                    cancel token, built-in model catalog
  dipi-session/ session domain crate: JSONL v3 types/store/catalog/catalog path
                    safety, context projection/token estimation, HTML export, and
                    owner-private persistence helpers
  dipi-core/    config/settings, model registry/auth, messages conversion,
                    context/resource loading, compaction, agent runtime
                    (`agent/{mod,types,state,queue,run,tools,compaction,view}`),
                    event shapes, extension host boundary traits
  dipi-session-api/ lightweight transport-neutral session-control DTOs/errors/
                    policy/SessionControl trait (no core/tools/hub/cli deps)
  dipi-hub/     reusable hub engine: SessionHub registry/leases, durable
                    ControlStore, split `control/`, `engine/`, and `rpc/` domains
                    for request/reply/watch/inbox managers, recovery, event
                    broadcaster, transport-neutral v2 RPC dispatch, and the
                    AgentSession runtime adapter
  dipi-serve/   serve daemon library crate: options, prioritized OutQueue,
                    connection/backpressure, local IPC listener, HTTP auth/login
                    routes, WebSocket transport, lifecycle prune/shutdown, and
                    web_auth; depends on dipi-hub/dipi-client/dipi-ai only
  dipi-tools/   built-in tools: read, write, edit, bash, grep, find, ls
                    (+ powershell unavailable-on-Unix error), session_* control
                    tools (default-off), truncation utilities
  dipi-mcp/     MCP config/naming, split client (`client/{mod,types,jsonrpc,stdio,http,session}`),
                    manager with concurrent initialization, model-facing content conversion
  dipi-skills/  skill discovery/frontmatter/formatting/commands and prompt templates
                    (split `frontmatter`/`discovery`/`templates`/`format`)
  dipi-client/  shared client layer used by TUI (and future GUI frontends):
                    CLI args, local IPC, WebSocket client, `RemoteSession` protocol
                    handling, `tui.json` config, shared redacted debug logging,
                    pure `presentation` helpers, split `modes/` (`print`/`json`/`rpc`/
                    `workspace`/`rpc_dispatch/`), and `view_model/` (`types`/`snapshot`/
                    `patch`/`reducer`/`events`)
  dipi-tui/     terminal TUI crate: theme, terminal/input layer, state/model,
                    editor, selection/clipboard, markdown rendering, transcript
                    phases/folds/activity and split `render/` pipeline, `app/{events,
                    input,rpc}/` domain modules, and `run_tui`/`TuiReconnect` runtime.
                    Depends only on dipi-client/dipi-core/dipi-ai; never on
                    `dipi-cli`/`dipi-hub`/`dipi-mcp`/tools/skills
  dipi-cli/     thin binary entry: `main` argument/export/model dispatch and
                    `doctor`; depends on dipi-serve/dipi-tui/dipi-client/dipi-hub.
                    No TUI/server implementation and no legacy compatibility re-exports.
```

The agent loop is provider-agnostic: providers emit normalized
`AssistantStreamEvent`s, tools return structured content blocks, and session
persistence/events sit behind `EventBus`. Extension integration is reserved via
`dipi_core::extensions::ExtensionHost` traits; no extension execution is included.

Planned workspace checkpoint/change-review feature (phase 2: workspace baselines,
diff, Keep/Revert; not yet implemented) is specified in
[`docs/design_workspace_checkpoints.md`](design_workspace_checkpoints.md).
Session-to-session discovery, inspection, messaging, durable request/reply,
watch/inbox delivery, and control through first-class dipi APIs and built-in
tools is implemented per
[`docs/design_session_communication.md`](design_session_communication.md)
(status: implemented).
