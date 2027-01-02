# JSON and RPC Interfaces

## JSON mode

First line: session header `{type:"session",version:3,id,timestamp,cwd}`. Then
session events (`agent_start`, `turn_start`, `message_start`, `message_update`,
`message_end`, `tool_execution_start/update/end`, `turn_end`, `agent_end`,
`agent_settled`, compaction/retry/queue events). Streaming `message_update`
records omit cumulative partial messages and carry
`assistantMessageEvent` deltas (`text_delta`, `thinking_delta`,
`toolcall_delta`, ...). One JSON object per LF-terminated line.

## RPC mode (embedded single-session)

JSONL commands on stdin, responses and events on stdout. This embedded `-p`/`--mode
json`/`--mode rpc` path keeps its local single-session command set and is separate
from the `dipi serve` targeted v2 protocol below. `--mode json` exits nonzero when
the last prompt fails or is aborted (matching print mode). Commands include
`prompt`, `steer`, `follow_up`, `abort`, `clear_queue`, `cancel_queue_item`,
`answer_question`, `new_session`, `switch_session`, `fork`, `clone`, `delete_session`,
`rename_session`, `resolve_session`, `list_sessions`, `list_live_sessions`,
`get_state`, `get_messages` (optional `limit`/`offset` pagination with `total`,
`offset`, `hasMore`), `get_session_stats`, `get_entries`, `get_tree`,
`get_fork_messages`, `get_last_assistant_text`, `set_session_name`, `set_cwd`,
`set_model`, `cycle_model`, `get_available_models`, `set_thinking_level`,
`cycle_thinking_level`, `get_available_thinking_levels`, `set_steering_mode`,
`set_follow_up_mode`, `set_auto_compaction`, `set_auto_retry`, `abort_retry`,
`compact`, `bash`, `abort_bash`, `export_html`, `get_commands`, `get_skills`,
`get_mcp`, `reload_resources`, `list_files`, `read_file`, `read_attachment`, `search_files`
(the TUI labels follow-up queue behavior as `queue`; wire names remain
`followUp` / `follow_up`). Malformed JSON returns a `parse` error response; client
stdin EOF triggers orderly shutdown.

`get_commands` includes the built-in slash commands (`source: "builtin"`, with
`aliases` and `completable` fields) alongside prompt templates, skills (with their
bare name, `source: "skill"`), and MCP prompts, and returns a `helpText` field with
the exact `/help` text. The built-in
command catalog and `/help` text have a single definition in `dipi-core::commands`;
TUI dispatch-only commands (`/copy`, `/find`, `/find-next`, `/find-prev`) and aliases
(`/rename`, `/file`, `/exit`) are listed there as hidden/non-completable entries.

Remote client requests that time out or are cancelled while still queued are skipped by the writer rather than transmitted later.
