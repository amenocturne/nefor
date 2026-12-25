# openai

Models of any service that speaks OpenAI's chat completions: Ollama, Groq,
OpenRouter, OpenAI, vLLM. The plugin is a Lua library, [`lua/openai/init.lua`](lua/openai/init.lua),
and the program it starts, `src/`, which does the HTTP. A config sees only the library:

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

The comments in the library say what each function takes and gives. Each `start` has a program
of its own, which begins with the first request, so a config can use several services.
The library knows nothing of a config: no bus, no conversations, no approvals. To test
what uses it, put a table with the same functions in its place.

| Service        | `base_url`                       |
| -------------- | -------------------------------- |
| Ollama (local) | `http://localhost:11434/v1`      |
| Groq           | `https://api.groq.com/openai/v1` |
| OpenRouter     | `https://openrouter.ai/api/v1`   |
| OpenAI         | `https://api.openai.com/v1`      |
| vLLM (local)   | `http://localhost:8000/v1`       |

The `/v1` can be left out. A key goes to the program over its input, not as an argument, where
everybody on the machine could read it. For a service that wants it under a header of its own,
use `arguments = { "--auth-header", "Its-Header" }`.

## What to know about it

- **The service has to stream.** An answer that isn't `text/event-stream` fails.
- **Pictures** are not sent. A tool's picture reaches the model as an error that says so.
- **An answer is complete** when it has a `finish_reason`, however the connection ends after
  that. A refusal, a tool call without a name or ID, and a `[DONE]` without a `finish_reason`
  fail.
- **Thinking** of a model that gives it back in a form of its own comes as `provider_context`.
  Return it with the assistant's message. Only a client with the same `name`, for the same model
  at the same `base_url`, sends it on.
- **Usage** has the usual token counts if the service reports them. What else it reports is in
  `usage.extensions`.
- **What the model can't do** makes the request fail at once. The `code` of `failed` is then
  `tools_unsupported`, `thinking_unsupported` or `effort_unsupported`, and the `message` is what
  the service said.
- **The `reasoning_effort`** is sent as it is, also `none`: a model that thinks by itself stops
  only when it is told. Without one, the request says nothing about thinking.
- **A slow reader** loses nothing: the program reads on from the service when its own output has
  been read.

## Retries

`retry` of `start` says when to try again; the example agent's
[`config/providers.lua`](../../examples/nefor-agent/config/providers.lua) has every field with
its meaning, also how long to wait for the service. Without it, a request is tried twice.

- A request is tried again when the connection fails, for HTTP 429 and 5xx, and when the answer
  breaks off: the stream ends or goes silent before there is a `finish_reason`, or has an error
  in it that can pass, such as OpenRouter's when the service behind it is gone.
- Unlike ChatGPT's, this protocol doesn't say which parts of half an answer are finished. So
  `retry` takes back all that has come, and the same request is sent again. Tool calls are passed on
  only when the answer is complete, so none runs of an answer that broke off.
- A 429 that says the quota or the credit is used up is final.
- The attempts of a round wait longer and longer. A new round begins only after a 429.
- `Retry-After` of the service is respected, also when it is longer than `max_delay_ms`.

Each time, a `retry` event says why, and how long it waits.

## Logs

The program writes warnings and errors to stderr. Where stderr goes is up to the config. The
example agent keeps it in `logs/programs.log`.

`RUST_LOG=openai_provider=debug` in nefor's environment logs the body of every request and
everything that the service answers.

> **This log has your whole conversation in it**, with tool results. Keys and other
> credentials are left out. Turn it off again and delete the log.

## Between the library and the program

Only `lua/openai/init.lua` talks to the program. It writes one JSON object per line,
`{"from": "openai", "body": {"kind": ..., ...}}`:

- `key.set` `{ key }`: for the requests that follow.
- `completion.request` `{ request_id, model, messages, tools?, reasoning_effort?, output_schema?, request_additions? }`.
  `request_additions` can't have a field the program sets itself.
- `completion.cancel` `{ request_id }`.
- `models.list` `{ request_id }`.

The program writes `{"ready":true}` first, then one body per line, each with the `request_id`:

- the events that `init.lua` describes, by their `kind`;
- `models.listed` `{ models, context_windows?, model_capabilities? }` or `models.failed` `{ message, code? }`.
  The code is `unauthorized` when the service refused the key.

A cancelled request closes its connection and ends with `cancelled`, after its `usage` if that is
known. The program ends when its input ends or nobody can read it any more. What was still
running gets no last event from it; `init.lua` reports that as `lost`.
