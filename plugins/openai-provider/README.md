# openai-provider

Generic OpenAI-compatible LLM provider, a plain JSON-lines program. One
binary that talks to any `/v1/chat/completions` endpoint (Ollama, Groq,
OpenRouter, OpenAI, vLLM, ...). Spawn multiple instances under different
plugin names to run several providers in parallel.

## I/O

The process first writes `{"ready":true}`. After that it reads one line per
message, `{"from": <sender>, "body": {"kind": ..., ...}}` (other top-level
fields are ignored; a line of another shape is logged and skipped), and writes
one line per message it sends: the body alone. Its owning actor in the config
translates between these lines and the bus. `from` names who registered tools
in `tool.register`; nothing else reads it.

## One binary, N instances

Each process uses its `--name` as the prefix for its own messages. For example,
`--name ollama` consumes `ollama.completion.request` and `ollama.completion.cancel`
and emits `ollama.completion.event`. A second process with `--name groq` uses `groq.*`.

Configuration is via CLI flags (not env vars) because the engine's `nefor.spawn` API does not propagate per-instance env to children -- args ride the command line straight through. `--api-key` is the one exception: it falls back to the `OPENAI_PROVIDER_API_KEY` env var so secrets can stay out of `init.lua`.

## What it does

Each `<prefix>.completion.request` carries a nonempty `request_id` and the
messages for one streaming POST to `{base_url}/v1/chat/completions`. The
provider merges optional `request_additions` into the upstream request and
rejects collisions with canonical fields. Every completion event carries the
same `request_id`, so concurrent requests can stream independently.

Successful completion responses must be SSE (`Content-Type: text/event-stream`); non-stream JSON fails explicitly rather than being mistaken for an empty stream. Connection failures, transient HTTP 429 responses, and every HTTP 5xx response share a bounded retry budget. A 429 body that reports exhausted quota, credits, balance, or a billing hard limit is terminal and is never replayed. An SSE transport failure after HTTP success may use the same budget only before text, reasoning, or tool-call state exists; after that boundary it fails without replay. Usage preserves optional standard token fields, nests every unknown upstream usage member under `usage.extensions`, rejects malformed or duplicate usage payloads, and carries the upstream completion ID when one was supplied.

The provider consumes `tool.register` for model-facing schemas and returns the model’s tool calls to the caller. The caller executes the tools and supplies their results as messages in the next completion request.

## Native reasoning continuation

Completed reasoning is carried in `provider_context` separately from display text.
Structured `reasoning_details` take precedence over the plaintext `reasoning` and
`reasoning_content` aliases. During streaming, adjacent text or summary fragments
with compatible metadata are concatenated without separators into one logical
block. Type changes, explicit identity/index changes, and conflicting metadata
preserve separate blocks; later fragments can supply missing metadata such as a
signature. Encrypted and unknown detail types stay opaque, ordered, and intact.
Completed arrays restored from history are not reinterpreted as streaming deltas.

## What it doesn't do

- **Vision / images** -- this provider does not construct multimodal OpenAI message content. Image media returned by tools is converted to an explicit "model does not support image input" error in the text-only flow.
- **Persistence and resume** -- the caller reconstructs the conversation and sends the messages for each request.

## Configuration

Each native instance requires `--retry-policy <JSON>`; the other flags select its endpoint, model and identity.

| Flag                    | Default                  | Notes                                                                                                                                                                                                                                                                                                                                                                                                         |
| ----------------------- | ------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `--retry-policy <JSON>` | required                 | Explicit eight-field transport budget described below; no native defaults.                                                                                                                                                                                                                                                                                                                                    |
| `--auth-header <NAME>`  | `Authorization`          | Custom authentication header; nonstandard headers send the key without a Bearer prefix.                                                                                                                                                                                                                                                                                                                       |
| `--name <NAME>`         | `openai`                 | Per-instance event-kind prefix, e.g. `ollama.completion.event`.                                                                                                                                                                                                                                                                                                                                               |
| `--base-url <URL>`      | `http://localhost:11434` | OpenAI-compatible base. Trailing slash trimmed automatically; the plugin appends `/v1/chat/completions`.                                                                                                                                                                                                                                                                                                      |
| `--model <MODEL>`       | --                       | Default model when the completion request omits `model`.                                                                                                                                                                                                                                                                                                                                                      |
| `--api-key <KEY>`       | --                       | Initial bearer token. Falls back to the `OPENAI_PROVIDER_API_KEY` env var (so secrets can stay out of `init.lua`). When set, plugin starts in `auth_state = connected`; when unset, `login_required` (chat will prompt the user to `/login`). For local providers like Ollama that don't actually need credentials, leave it unset and ignore the `login_required` status -- request still goes through fine. |

Why CLI flags and not env vars: the engine's `nefor.spawn` API does not propagate per-instance env to children. CLI args ride the command line straight through. `--api-key` keeps an env-var fallback because real users want to set secrets through the shell, not by editing `init.lua`.

## Transport retry policy

Lua configuration owns every value. The example agent chooses the following policy
once and attaches it to its OpenAI-compatible provider entries; these are example
settings, not defaults compiled into the plugin:

```lua
local transport_retry = {
  max_attempts = 8, max_rounds = 6,
  backoff_multiplier = 2, initial_delay_ms = 500, max_delay_ms = 30000,
  round_cooldown_ms = 60000, jitter_bps = 1000,
  response_headers_timeout_ms = 120000,
  stream_idle_timeout_ms = 300000, stream_event_timeout_ms = 900000,
}
local args = require("openai-provider").retry_args(transport_retry)
-- Append both args to this instance's native command exactly once.
```

`retry_args` returns `{ "--retry-policy", nefor.json.encode(policy) }` without
mutating or filling the table. Native parsing rejects missing/unknown fields,
noninteger or negative values, zero counts/timeouts, reversed delay bounds,
jitter outside 0–10000 basis points, and unrepresentable budgets/timers. Zero
local delays and zero jitter are explicit supported settings. All public Rust
`run_chat_stream*` functions require a checked `&RetryPolicy` immediately after
the client; `RetryPolicy::from_json` is the public construction boundary.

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
`<prefix>.completion.event` with `event="retry"` carries
`phase`, `round`, `max_rounds`, `attempt`, `max_attempts`, `next_round`,
`next_attempt`, `total_attempts`, `delay_ms`, `category`, optional `status`, and a
safe `message` for the toast plus a separate `failure_message` for diagnostics.
`status` records the observed HTTP response, including a successful status if
the failure happened while reading the stream. Categories are `rate_limit`, `server`, `transport`, and
`stream_transport`; notices never contain raw server bodies. Retry notices
produce visible toasts only for pending requests in the current session.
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

## Example configurations

Select the endpoint/model and an explicit transport policy per native instance.

| Provider       | `--base-url`                  | Example `--model`                   | Auth                                    |
| -------------- | ----------------------------- | ----------------------------------- | --------------------------------------- |
| Ollama (local) | `http://localhost:11434`      | `qwen2.5-coder:7b`                  | none                                    |
| Groq           | `https://api.groq.com/openai` | `llama-3.3-70b-versatile`           | `GROQ_API_KEY` env -> `--api-key`       |
| OpenRouter     | `https://openrouter.ai/api`   | `meta-llama/llama-3.3-70b-instruct` | `OPENROUTER_API_KEY` env -> `--api-key` |
| OpenAI         | `https://api.openai.com`      | `gpt-4o-mini`                       | `OPENAI_API_KEY` env -> `--api-key`     |
| vLLM (local)   | `http://localhost:8000`       | (whatever you served)               | none                                    |

Example spawn (Lua):

```lua
local command = {
  bin("openai-provider"), "--name", "ollama",
  "--base-url", "http://localhost:11434", "--model", "phi4-mini:latest",
}
for _, arg in ipairs(require("openai-provider").retry_args(transport_retry)) do
  command[#command + 1] = arg
end
local provider = require("libs.compositors.provider")
actor.spawn(provider.json_lines(provider.spawn_spec("ollama", command, {
  translator = require("openai-provider").translator,
  selected_provider = selected_provider, conversations = conversations,
})))
```

## Wire shape -- request

```json
POST /v1/chat/completions
Content-Type: application/json
Authorization: Bearer <key>   // only when --api-key (or OPENAI_PROVIDER_API_KEY) is set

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

## Events emitted (with `<prefix> = --name .`)

- `<prefix>.hello` `{ version, provider, model, base_url }` -- once after the `{"ready":true}` line.
- `<prefix>.ready` -- once after hello.
- `<prefix>.auth.status` `{ state, message? }` -- once immediately after `ready` (initial auth posture), then on every state transition (`auth.set` accepted, `login_requested` rejected, `logout_requested` handled, HTTP 401 mid-request). `state` is one of `"connected" | "login_required" | "error"`; `message` is present when `state == "error"`.
- `<prefix>.completion.event` `{ request_id, event, ... }` -- `text_delta`, `reasoning_delta`, `reasoning_end`, `retry`, `usage`, `tool_call`, `completed` or `error`. `completed` includes the accumulated text, reasoning, finish reason, model and duration. `error` carries a message.
- `<prefix>.models.listed` / `<prefix>.models.list_failed` `{ message }` / `<prefix>.model.set_ack` -- the answers to a model list request and to a selection.
- `<prefix>.goodbye` `{ reason }` -- on shutdown.

## Events consumed

- `<prefix>.completion.request` `{ request_id, messages, model?, tool_specs?, request_additions?, ... }` -- start one streaming completion.
- `<prefix>.completion.cancel` `{ request_id }` -- stop that request without a terminal event. Usage already available may still be reported.
- `<prefix>.model.set`, `<prefix>.models.list_requested` -- model selection/listing.
- `tool.register` -- maintain the model-facing tool catalog.
- `<prefix>.auth.set` `{ token }` -- adopt `token` as the bearer for subsequent requests; transition to `connected`; emit `<prefix>.auth.status`. The token's source is recorded as "auth.set" so `<prefix>.logout_requested` knows it can be cleared. Empty tokens are ignored (no state change, no status emitted).
- `<prefix>.login_requested` -- openai-provider has **no built-in OAuth/device-code flow**. The plugin transitions to `error` and emits `<prefix>.auth.status { state: "error", message: "openai-provider has no built-in login flow -- wire up an auth plugin (e.g. anthropic-auth) and have it push <prefix>.auth.set events" }`. The error stays until something pushes a token via `<prefix>.auth.set`. This is intentional: the plugin tells the user exactly what's needed instead of pretending it can log in.
- `<prefix>.logout_requested` -- behaviour depends on where the current token came from:
  - **Token came from `auth.set`** (some auth plugin pushed it): clear the token, transition to `login_required`, emit `<prefix>auth.status { state: "login_required" }`.
  - **Token came from `--api-key` / `OPENAI_PROVIDER_API_KEY` (or no token at all)**: refuse -- emit `<prefix>auth.status { state: "error", message: "no login to revoke -- credentials come from --api-key (or OPENAI_PROVIDER_API_KEY env var); restart the plugin without it to clear" }`. The stored token is **not** cleared; clearing would just make subsequent requests fail without being able to recover.

## Auth state transitions

```
            startup
               |
               v
   +---------------------------+    --api-key (or OPENAI_PROVIDER_API_KEY) set?
   | Connected (env)           | <-- yes
   +---------------------------+
               |
               |  no
               v
   +---------------------------+
   | LoginRequired             |
   +---------------------------+
               |
               | <prefix>.auth.set { token }
               v
   +---------------------------+
   | Connected (auth-set)      |
   +---------------------------+
               |
               | <prefix>.logout_requested  ->  back to LoginRequired
               | HTTP 401 mid-request        ->  Error
               | <prefix>.login_requested    ->  Error (no flow available)

   Error state recovery: only <prefix>.auth.set returns to Connected.
```

env-vs-auth-set bookkeeping is what makes logout safe. The plugin tracks `TokenSource::Env` vs `TokenSource::AuthSet` per token; logout only clears `AuthSet` tokens.

## Adapter

`require("openai-provider").translator("ollama")` creates the translator for `ollama.*`.
The compositor delivers the results of `complete(request, context)` and
`cancel_completion(request_id)` privately to the process, and reads its
completion events itself. `complete` returns `nil, err` for a conversation the
process can't be given.

The adapter tags auth status and model responses with the provider name and
forwards auth and selection commands only to the matching instance. A hello
with a model supplies the initial model acknowledgement. The compositor hands
over a static token when the process says it is ready, without publishing it on
the bus.

## Output and invocation lifetime

Output lines have no size limit. Queuing a line does not guarantee stdout
write, peer receipt, or request acceptance.

Each completion owns a bounded progress publisher. Synchronous stream
callbacks hand off to a 256-item invocation-local queue; queue-full is a terminal
invocation failure, not a silent dropped delta. The publisher preserves order
and stops the invocation on rejected progress, tool calls, or completed output.
It drops the active HTTP stream and releases only that request's registry entry. Earlier bus output and provider requests are not rolled back or replayed.

With a live writer, a rejected invocation emits at most one small existing error:
`<prefix>.completion.event` with `event="error"` and the caller's exact
`request_id`. Callback queue overflow adds `error_category="output_backpressure"`
and the diagnostic `provider output admission failed; earlier or external effects may have occurred`.
The error never includes the rejected payload or truncates the request ID.
Cancellation suppresses terminal output. After local cleanup the request ID
may be used again; a late task cannot release a newer invocation's slot.

If the writer is closed, the plugin stops instead of recursively falling back.
Terminal stdin UTF-8/I/O faults and writer closure supervise, cancel, and join
outstanding invocation work before local exit; a malformed line is logged and
skipped. Capability loss leaves accepted effects unknown to the
application owner. Trusted task panics remain local process failures, not successful
completions. No restart or continuation policy is introduced.
