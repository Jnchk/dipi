# MCP

```json
{
  "mcpServers": {
    "filesystem": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "."] },
    "docs": {
      "url": "https://example.com/mcp",
      "headers": { "Authorization": "Bearer ${DOCS_TOKEN}" },
      "timeout": 60,
      "exposure": "direct"
    }
  }
}
```

Supported: stdio and Streamable HTTP transports, `initialize` /
`notifications/initialized`, `tools/list` pagination, `tools/call`, and prompts
(`prompts/list` pagination + cache, `prompts/get`), per-request timeout,
header/env/command expansion, process cleanup (clients and process groups close on
reload/shutdown), abort-aware in-flight tool/prompt cancellation, and isolation of
failed servers.
MCP resources are not exposed. Tools are named `mcp__<server>__<tool>` (sanitized to
ASCII alphanumerics/underscore, max 64 chars; longer or colliding names get an
8-hex SHA-256 suffix). Large text results (>20 KB) keep half head/half tail, append
a truncation marker, and save the full output to a temp file. Default server timeout
is 60s; stdio lines are capped at 16 MiB; stdio stderr is discarded (no MCP log
files). HTTP response bodies are read with an 8 MiB hard cap (oversized responses
return an MCP `response too large` transport error), and SSE responses stop once the
matching JSON-RPC id arrives while ignoring unrelated notifications instead of
accumulating them. HTTP requests receiving `404` (lost session) clear the session id and
reinitialize at most once before retrying the request once (concurrent 404 reinitializations
are serialized and shared); single-object responses must carry the matching JSON-RPC id,
and JSON-RPC `"error": null` is treated as absent in stdio/HTTP/SSE responses. HTTP
requests and notifications retry transport failures and statuses 408/429/5xx up to three
times with 100ms backoff.
Server `instructions`, prompt catalog labels/argument names, and prompt message roles are
injected bounded/redacted/sanitized into the MCP system prompt; `resource_link` descriptions
are preserved. Truncated
finalized tool/MCP full outputs in the temp directory are pruned after each write to the
newest 64 files (active bash live files use a distinct prefix and are never pruned);
MCP stdio line caps and serve WebSocket fragment caps are enforced while reading,
and remote WebSocket transport uses bounded duplex buffers for backpressure.

MCP prompts:
- `/mcp` lists servers and available prompts with argument names/required markers.
- `/mcp:<server>:<prompt> key=value ...` or `/mcp:<server>:<prompt> {"key":"value"}` fetches and renders a prompt; missing/wrong required arguments error, text is placed in the editor for confirmation, and image blocks become pending attachments.
- Connected prompts are listed in the MCP system prompt and callable by the model through the default built-in `mcp_get_prompt` tool (arguments validated, output redacted/control-sanitized, 20 KB truncation with temp file).
- `session_inspect.mcpPrompts` exposes the cached catalog; `/reload` reconnects/refreshes MCP servers.
- `--no-approve` disables project `.dipi/` settings, MCP config, skills, prompt templates, `SYSTEM.md`, `APPEND_SYSTEM.md`, and project context files (user-level resources still load).
