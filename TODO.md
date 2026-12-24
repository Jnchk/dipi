# TODO / Future Work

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
   (see Pi's RPC extension UI protocol) rendered by `dipi-cli::tui`.

## Serve / remote / Windows

- Native Windows TUI and `dipi serve`: add Windows terminal input layer (VT/console)
  and local IPC via named pipes (preferred) or loopback TCP + token; Windows service/
  task-scheduler lifecycle and single-instance naming.
- Desktop GUI was removed per user request; TUI and browser Web UI are the supported
  interfaces.
- Built-in TLS termination for `dipi serve --http` (currently reverse proxy/SSH
  tunnel), multi-token/per-client permissions or read-only tokens, browser Origin
  allowlist and CSRF hardening.
- Live attach snapshot completeness while a turn is mid-stream; per-client event replay
  cursor/resume buffer beyond current snapshot+live broadcast.
- `dipi serve --stop` / status CLI convenience wrapper.

## Parity improvements

- Implement Pi's `codemode` (QuickJS sandbox) and `tool_search` deferred tool
  loading; expose MCP `codemode`/`deferred` exposure natively.
- Full provider parity: OAuth login flows (`/login`, `pi auth login`), model
  catalog refresh, OpenRouter `/models/user`, Bedrock/Vertex ambient credentials,
  image resizing via model `inputLimits.images.resize`, more OpenAI-compat
  thinking formats.
- Tool parity: use real `rg`/`fd` when present or improve gitignore/glob
  matching; exact fuzzy matching/line-overlay behavior in `edit`; PowerShell
  implementation on Windows; image content in tool results across all providers.
- Session parity: branch summarization (`/tree` navigation with LLM summary),
  full `/export` themes, `context_edit` recovery edge cases, labels/usage in
  HTML export.
- RPC/TUI: extension UI subprotocol, richer markdown rendering in TUI/Web UI
  (images, LaTeX, syntax highlighting in code blocks), command autocomplete, keyboard
  navigation for sidebar lists. Native Windows TUI/serve deferred as noted above; browser Web UI works remotely.
- Web UI sidebar file browser: add a full expandable tree/search/filter view; currently
  navigates one directory at a time (with `../`) and hides build/VCS/dependency dirs.
  (TUI intentionally uses a sessions-only sidebar.)
- Attachments follow-ups: image resizing/compression for large screenshots, richer
  previews/thumbnails, and TUI clipboard image capture where the terminal supports it
  (currently Web UI handles paste/drop and TUI uses `/attach <path>`).
- Abort semantics: continue queued messages after abort like Pi; provider-level
  streaming timeout configuration parity.
- Add `pi mcp add/remove/list/login/logout` and `pi auth` CLI subcommands.
