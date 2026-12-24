# openai

Models of any service that speaks OpenAI's chat completions: Ollama, Groq,
OpenRouter, OpenAI, vLLM. The plugin is a Lua library, `lua/openai/init.lua`, and
the program it starts, `src/`, which does the HTTP. A config sees only the library:

```lua
local openai = require("openai")
local model = openai.start { base_url = "http://localhost:11434/v1", model = "gemma3" }

model:ask({ system = "Be kind.", messages = messages }, function(answer, err) end)

local running = model:stream({ messages = messages, tools = tools }, function(event)
  if event.kind == "text_delta" then io.write(event.text) end
end)
running:cancel()

model:models(function(list, err) end)
```

The comments in `lua/openai/init.lua` say what each function takes and gives. In short:
a request ends with exactly one of `completed`, `failed`, `cancelled` and `lost` (the
program died). The program starts with the first request, and after it died again with the
next one. Each `start` has a program of its own, so a config can use several services.

The library knows nothing of a config: no bus, no conversations, no approvals. To test
what uses it, put a table with the same functions in its place, as
`examples/nefor-agent/tests/providers/openai_test.lua` does.

A key goes to the program over its input, not as an argument, where everybody on the
machine could read it. A service that wants the key under a header of its own gets it with
`arguments = { "--auth-header", "Its-Header" }`.

| Service        | `base_url`                       |
| -------------- | -------------------------------- |
| Ollama (local) | `http://localhost:11434/v1`      |
| Groq           | `https://api.groq.com/openai/v1` |
| OpenRouter     | `https://openrouter.ai/api/v1`   |
| OpenAI         | `https://api.openai.com/v1`      |
| vLLM (local)   | `http://localhost:8000/v1`       |

The `/v1` can be left out.

## What the service must do

Successful completion responses must be SSE (`Content-Type: text/event-stream`); non-stream JSON fails explicitly rather than being mistaken for an empty stream. Connection failures, transient HTTP 429 responses, and every HTTP 5xx response share a bounded retry budget. A 429 body that reports exhausted quota, credits, balance, or a billing hard limit is terminal and is never replayed. An SSE transport failure after HTTP success may use the same budget only before text, reasoning, or tool-call state exists; after that boundary it fails without replay. Usage preserves optional standard token fields, nests every unknown upstream usage member under `usage.extensions`, rejects malformed or duplicate usage payloads, and carries the upstream completion ID when one was supplied.

## Native reasoning continuation

Completed reasoning is carried in `provider_context` separately from display text. Give it
back with the message of the assistant. Only a client with the same `name`, for the same
model at the same `base_url`, sends it on.
Structured `reasoning_details` take precedence over the plaintext `reasoning` and
`reasoning_content` aliases. During streaming, adjacent text or summary fragments
with compatible metadata are concatenated without separators into one logical
block. Type changes, explicit identity/index changes, and conflicting metadata
preserve separate blocks; later fragments can supply missing metadata such as a
signature. Encrypted and unknown detail types stay opaque, ordered, and intact.
Completed arrays restored from history are not reinterpreted as streaming deltas.

## What it doesn't do

- **Vision / images** -- this provider does not construct multimodal OpenAI message content. Image media returned by tools is converted to an explicit "model does not support image input" error in the text-only flow.
- **Persistence and resume** -- the caller has the conversation, and sends the messages for each request.

## Transport retry policy

`retry` of `start` is a table with these fields. The example agent has its own in
`config/providers.lua`; without one, a request is tried twice.

```lua
retry = {
  max_attempts = 8, max_rounds = 6,
  backoff_multiplier = 2, initial_delay_ms = 500, max_delay_ms = 30000,
  round_cooldown_ms = 60000, jitter_bps = 1000,
  response_headers_timeout_ms = 120000,
  stream_idle_timeout_ms = 300000, stream_event_timeout_ms = 900000,
}
```

The program takes it as `--retry-policy <JSON>` and has no defaults of its own but for the
last two. It rejects missing or unknown fields, noninteger or negative values, zero
counts/timeouts, reversed delay bounds, jitter outside 0–10000 basis points, and
unrepresentable budgets/timers. Zero local delays and zero jitter are explicit supported
settings.

Three limits bound a silent server. `response_headers_timeout_ms` covers the wait
for headers and, for an error response, its whole body. In a stream,
`stream_idle_timeout_ms` (default 300000) bounds the wait for any data, and
`stream_event_timeout_ms` (default 900000) the wait for an event: keep-alive
comments count for the first and not for the second. Each ends the attempt, which
is then retried like any other transport loss.

Each send consumes one attempt from one shared per-round counter: connection or
header failure, transient HTTP 429/all 5xx, and SSE transport loss **before** any
text, reasoning continuation or tool-call state. Permanent quota/billing denials,
other HTTP errors and semantic/malformed in-band failures do not replay. Only an
exhausted round that saw a transient 429 may open another round; that evidence is
retained across mixed retryable failures but reset at each new round. No agent
turn, completed tool or conversation context is restarted.

Inner delays are `initial_delay_ms * backoff_multiplier^(failed_attempt - 1)`,
capped locally at `max_delay_ms` before additive jitter. `backoff_multiplier` is
a required finite number >= 1 (including fractional values); 1 keeps delays
constant. Fractional millisecond results truncate to whole milliseconds. The
example agent selects 2; the plugin has no multiplier default.
`jitter_bps` adds uniformly sampled jitter (1000 means up to 10%); the local inner
cap still applies. Exhausted eligible rounds use one `round_cooldown_ms` plus
additive jitter instead of an additional inner wait. Valid Retry-After seconds
or HTTP dates are a minimum server not-before deadline, never shortened by the
local cap or a zero/past header; body-read time counts toward that deadline.
The selected 8×6 policy therefore permits exactly 48 sends, 42 inner waits and 5
round waits under persistent transient 429, with no final wait. Pure 5xx or
connection failure gets one round only. This is a per-transport-invocation bound,
not an elapsed deadline or an overall bound across independent auth or
unsupported-tools fallback invocations. ChatGPT transport and tool timeouts are
separate.

Cancellation interrupts both waits, header acquisition, error/non-SSE body
reads and SSE consumption. Header timeout applies anew to every send.
The event `retry` carries
`phase`, `round`, `max_rounds`, `attempt`, `max_attempts`, `next_round`,
`next_attempt`, `total_attempts`, `delay_ms`, `category`, optional `status`, and a
safe `message` for the toast plus a separate `failure_message` for diagnostics.
`status` records the observed HTTP response, including a successful status if
the failure happened while reading the stream. Categories are `rate_limit`, `server`, `transport`, and
`stream_transport`; notices never contain raw server bodies.
Budget errors add `retry` metadata with the same counters/category and
`reason="attempts_exhausted"|"rounds_exhausted"`; cancellation has no exhaustion
metadata. Nonbudget errors keep their existing classification.

## Logging

It writes only warnings and errors to stderr. Set `RUST_LOG=info` in the
environment of nefor to see when it starts and what it requests.

## Opt-in raw wire logging

Set `NEFOR_OPENAI_WIRE_LOG=1` in the environment inherited by Nefor to emit raw
OpenAI-provider HTTP/SSE records to stderr. Where they end up is up to the
config that started it; the example agent keeps them in `logs/programs.log`. It is disabled by default; `true`, `yes`, `on`, and `enabled`
(case-insensitive) also enable it.

> **Sensitive data warning:** raw wire records contain complete request JSON
> (prompts, conversation messages, tool definitions/results, continuation
> shapes) and raw model response bytes. Enable this only for local diagnosis,
> protect that log accordingly, and disable it afterward. API keys,
> Authorization values, cookies, and other credential-bearing headers are never
> recorded even in this mode.

Each JSON record is logged under tracing target `openai_provider::wire` and has
`session_id`, `request_id`, monotonic `sequence`, optional `attempt`, and an
`event`. A call starts with `begin`; each HTTP attempt records `request`, then
`response` (status plus an allowlist of correlation/rate-limit/retry headers).
Non-2xx bodies use `response_body`; successful streams use `stream_data` for
each byte chunk in arrival order, with both lossy text and exact `body_hex`.
`retry`, `end`, `error`, and `cancel` make lifecycle outcomes explicit. Request
headers are described only by fixed non-secret content-negotiation headers;
the request builder and credential headers are never debug-formatted.

## Wire shape -- request

```json
POST /v1/chat/completions
Content-Type: application/json
Authorization: Bearer <key>   // only when there is a key

{
  "model": "qwen2.5-coder:7b",
  "messages": [
    { "role": "user",      "content": "hi" },
    { "role": "assistant", "content": "hello back" },
    { "role": "user",      "content": "what's 2+2?" }
  ],
  "stream": true,
  "stream_options": { "include_usage": true }
}
```

## Wire shape -- response

Server-Sent Events. Each frame is `data: {...}\n\n`:

```
data: {"choices":[{"delta":{"content":"4"},"index":0}]}

data: {"choices":[{"delta":{"content":" -- "},"index":0}]}

data: {"choices":[{"delta":{"content":"easy."},"index":0}]}

data: {"choices":[{"delta":{},"finish_reason":"stop","index":0}]}

data: {"usage":{"prompt_tokens":42,"completion_tokens":3,"total_tokens":45}}

data: [DONE]

```

Some servers ride multiple semantic fields on the same chunk. The parser preserves content, refusal, reasoning extensions, every tool-call fragment, finish reason, and usage in deterministic order. Standard streamed refusal, malformed JSON, in-band error envelopes, unknown finish reasons, and incomplete tool calls terminate the turn explicitly instead of becoming empty success.

## Between the library and the program

Only `lua/openai/init.lua` talks to the program. It writes one JSON object per line,
`{"from": "openai", "body": {"kind": ..., ...}}`:

- `key.set` `{ key }`: for the requests that follow.
- `completion.request` `{ request_id, model, messages, tools?, reasoning_effort?, output_schema?, request_additions? }`.
  `request_additions` can't have a field the program sets itself.
- `completion.cancel` `{ request_id }`.
- `models.list`: answered in the order they were asked.

The program writes `{"ready":true}` first, then one body per line:

- With the `request_id` of a request: the events that `init.lua` describes, by their `kind`.
- `models.listed` `{ models, context_windows?, model_capabilities? }` or `models.failed` `{ message, code? }`.
  The code is `unauthorized` when the service refused the key.

## Output and invocation lifetime

Output lines have no size limit. Queuing a line does not guarantee stdout
write, peer receipt, or request acceptance.

Each completion owns a bounded progress publisher. Synchronous stream
callbacks hand off to a 256-item invocation-local queue; queue-full is a terminal
invocation failure, not a silent dropped delta. The publisher preserves order
and stops the invocation on rejected progress, tool calls, or completed output.
It drops the active HTTP stream and releases only that request's registry entry. Earlier bus output and provider requests are not rolled back or replayed.

With a live writer, a rejected invocation emits at most one small `failed` with the
caller's exact `request_id`. Callback queue overflow adds `error_category="output_backpressure"`
and the diagnostic `provider output admission failed; earlier or external effects may have occurred`.
The error never includes the rejected payload or truncates the request ID.
A cancelled request emits nothing but its usage, if that is known, and then `cancelled`,
once its cleanup is done. After that the request ID may be used again; a late task cannot release a newer invocation's slot.

If the writer is closed, the plugin stops instead of recursively falling back.
Terminal stdin UTF-8/I/O faults and writer closure supervise, cancel, and join
outstanding invocation work before local exit; a malformed line is logged and
skipped. Capability loss leaves accepted effects unknown to the
application owner. Trusted task panics remain local process failures, not successful
completions.
