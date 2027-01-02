# Providers and Models

## Supported provider APIs

Dispatch is by `Model.api`:

- `openai-completions` (any OpenAI-compatible endpoint, SSE streaming, tool-call
  delta assembly, reasoning fields, usage/cache, image parts)
- `anthropic-messages` (SSE text/thinking/tool_use, cache usage, base64 images)
- `google-generative-ai` (SSE text/thinking/functionCall, usage; `thoughtSignature`
  values on text, thought, and function-call parts are preserved and sent back on the
  next request)
- `openai-responses` / `azure-openai-responses` (basic SSE text/function calls)

Built-in catalog entries map common provider IDs (Anthropic, OpenAI, Google,
DeepSeek, OpenRouter, Groq, xAI, Mistral, Z.AI, Cerebras, OpenCode, etc.);
custom endpoints and model metadata are defined in `models.json`.

Provider requests use `retry.provider.timeoutMs` when set, otherwise
`httpIdleTimeoutMs` (default 300000ms; the string `"disabled"` disables timeouts;
the timeout covers initial sends, SSE idle waits, and non-SSE/error response body
reads; abort cancels body reads too). Provider requests reuse one process-wide HTTP
client/connection pool, and Google SSE events are emitted incrementally as chunks
arrive. Google honors `settings.thinkingBudgets` through the request budget map with
the same documented defaults (`minimal=1024`, `low=2048`, `medium=8192`, `high=16384`);
OpenAI-compatible and Responses cached prompt tokens (`cached_tokens`) are charged at
the cache-read rate rather than double-counted at the input rate. SSE parsing is
bounded while reading: a single line is capped at 1 MiB and an accumulated event at
4 MiB / 65536 data lines, returning a non-retryable provider error instead of
buffering an unbounded stream. Generated headers include the
dipi identity `User-Agent`; OpenRouter targets also receive `HTTP-Referer`,
`X-OpenRouter-Title`, and `X-OpenRouter-Categories`; NVIDIA targets receive
`X-BILLING-INVOKE-ORIGIN`; OpenCode targets (provider or `opencode.ai` host) receive
`x-opencode-client: dipi` and `x-opencode-session: <sessionId>`. Session-affinity
headers depend on the API and model `compat` settings (`sendSessionAffinityHeaders`,
`sessionAffinityFormat`), and configured/caller headers override generated values
case-insensitively. Anthropic defaults `anthropic-version: 2023-06-01`, and SSE
endpoints default `accept: text/event-stream`. A model without `reasoning` supports
only thinking `off`; a null `thinkingLevelMap` entry hides that level; `xhigh`/`max`
require explicit non-null map entries; unsupported levels clamp to the nearest higher
supported level, then lower, then `off`.

## Sampling parameters

Sampling parameters: `samplingParams` defaults are overridden by
`samplingParamsByThinkingLevel` for the active thinking level and then by
request-level sampling parameters; protocol fields (model, messages/input,
tools, streaming, token limits, thinking/reasoning/system controls) cannot be
overridden by sampling parameters on any provider.

Non-streaming JSON fallbacks reject HTTP-200 error payloads (`{"error":...}`) and OpenAI Responses `status:"failed"` as provider errors with structured retryability and redacted messages instead of returning empty successful responses.

Refusal/safety finish reasons (`refusal`, `safety`, `blocklist`, `prohibited_content`, `spii`, `recitation`, Google `IMAGE_SAFETY`/`IMAGE_PROHIBITED_CONTENT`/`IMAGE_RECITATION`/`MALFORMED_FUNCTION_CALL`/`UNEXPECTED_TOOL_CALL`) map to `StopReason::Error` with a non-empty error message. OpenAI refusal fields and Responses non-streaming reasoning summaries/refusals are preserved, and Anthropic `redacted_thinking` blocks round-trip in requests and non-streaming responses.

Provider error/log redaction covers camelCase and separator field variants plus JSON string line boundaries, tab-separated values, Bearer prefixes, and escaped quoted secrets.

Configured auth headers always suppress generated auth headers (OpenAI-compatible, Responses, Google). `azure-openai-responses` with an API key sends `api-key` instead of `Authorization` and inserts `/responses` before any query string (for example `?api-version=...`). Anthropic requests to OpenRouter targets default to the OpenRouter session-affinity header (`x-session-id`) just like OpenAI-compatible/Responses requests.
