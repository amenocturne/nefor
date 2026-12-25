# chatgpt

What a ChatGPT subscription offers: models, web search, images, and how much of the plan
is left. The plugin is a Lua library, `lua/chatgpt/init.lua`, and the program it starts,
`src/`, which signs in and does the HTTP. A config sees only the library:

```lua
local chatgpt = require("chatgpt").start { model = "gpt-5.5" }

chatgpt:ask({ system = "Be kind.", messages = messages }, function(answer, err) end)

local running = chatgpt:stream({ messages = messages, tools = tools }, function(event)
  if event.kind == "text_delta" then io.write(event.text) end
end)
running:cancel()

chatgpt:web_search({ query = "ferries to Colonia" }, function(found, err) end)
chatgpt:generate_image({ prompt = "a blue whale", file = "whale.png" }, function(made, err) end)
chatgpt:limits(function(limits, err) end)
```

The comments in `lua/chatgpt/init.lua` say what each function takes and gives. `stream`,
`ask` and `models` are those of [`plugins/openai`](../openai/README.md), with the same
events. The program starts with the first request, and after it died again with the next
one.

The library knows nothing of a config: no bus, no conversations, no approvals. To test
what uses it, put a table with the same functions in its place, as
`examples/nefor-agent/tests/providers/chatgpt_test.lua` does.

It talks to the backend of ChatGPT (`https://chatgpt.com/backend-api/codex`), the way Codex
does. For OpenAI's API with a key, use `plugins/openai`.

## Signing in

`sign_in` opens a browser, and `chatgpt-provider login` does the same from a terminal. The
login is saved in `$NEFOR_DATA_DIR/chatgpt-auth.json`, and every client with that folder uses
it. Without the variable the folder is `nefor` in the data folder of the system, such as
`~/.local/share`.

An access token is refreshed five minutes before it expires. Requests of one program wait
for the same refresh; two programs don't share a lock, but one takes over what the other
has saved for the same account. When the service refuses a token (HTTP 401), the saved
login is read again, then refreshed once, and only then the person has to sign in again.

If the file is a symlink to another one, saving replaces that one and leaves the link. It
fails when the link is broken.

## When something breaks off

A lost connection, a timeout, an HTTP 429 or 5xx, or a failure the service calls transient
can break off an answer, also when a part of it has already come. As in Codex, what the
service had finished by then counts, and what was only half there doesn't:

- **A tool call was finished.** Then that was the answer: its finished calls are passed on,
  and the model goes on from their results.
- **Only thinking or text was finished.** The request is sent again and brings it along, so the
  model doesn't have to think for minutes a second time. `retry` takes back everything that has
  come; what was finished follows it at once, as `reasoning_delta` and `text_delta`.
- **Nothing was finished,** or the answer has to follow a schema. The same request is sent
  again.

Tool calls are passed on only at the end of an answer, so no tool runs twice.

It tries until it succeeds or is cancelled. The wait between two attempts grows, by chance
between nothing and a limit, up to `max_delay_ms` (default 30000). A `Retry-After` makes it longer, up to the
same limit. `compact` gives up after five minutes.

- `response_headers_timeout_ms` (default 120000) is how long the headers may take, and with
  an HTTP error, the whole answer.
- `stream_idle_timeout_ms` (default 300000, as in Codex) is how long the service may be
  silent between two events. SSE comments are not events.
- `connect_timeout_ms` (default 10000) is how long a connection may take.
- `short_request_timeout_ms` (default 120000) is how long the models, the limits and a look at
  the web may take, each as a whole.

`retry` has a `message` that is safe to show and to log. `error` can quote the service.

## Models

The list comes from the service. A model whose context window nobody knows isn't in it; for
some the library knows the window, because the service doesn't say it.

Every request asks for a summary of the reasoning, as Codex does. A model that refuses the
summary is asked again without it, and never again while the program runs. The effort is sent
as it is, only `off` as `none` and `x-high` as `xhigh`: a model that doesn't have it would
otherwise think with another one. If the service refuses it, the request fails with what the
service says, and the `code` is `effort_unsupported`, or `thinking_unsupported` for a model
that takes no effort at all. Codex's catalog of December 2026 lists no model with `none` or
`minimal`.

What a model returns beside its text, such as encrypted reasoning, is in the
`provider_context` of `completed`. Give it back with the message of the assistant. Only a
client with the same `name`, for the same model, sends it on.

Images in the results of tools go to models that can see. With another model the request
fails and says so.

The service knows of Codex versions, and lists some models only for newer ones. When a new
model is missing, look up the version in `codex-rs/Cargo.toml` of the newest `rust-v*`
release of Codex, check in `codex-rs/models-manager/src` how it is sent, set
`CODEX_VERSION` in `src/models.rs` to it, and run `just test provider`.

## The web

Each function is one `POST /alpha/search`. The result has the text of the service as it is,
which can be empty, and with a `conversation` the references in it work in later requests of
the same conversation.

`web_image_search` finds images and returns text. `web_screenshot` needs a PDF that
`web_open` has opened, by the reference in that result: with the URL of the PDF it can fail.
It returns text and a reference, not an image.

## Images

`generate_image` is `POST /images/generations`, with the model `gpt-image-2` unless the
request names another. With a `file`, the program writes the image there. Without one it
comes as `base64`, which nefor's Lua can't decode.

## Logging

It writes only warnings and errors to stderr. Set `RUST_LOG=info` in the environment of
nefor to see more.

## Between the library and the program

Only `lua/chatgpt/init.lua` talks to the program. It writes one JSON object per line,
`{"from": "chatgpt", "body": {"kind": ..., ...}}`. These have a `request_id`:

- `completion.request` `{ model, conversation?, messages, checkpoint?, tools?, reasoning_effort?, output_schema?, options? }`
- `compaction.request` `{ model, conversation?, messages, checkpoint?, tools?, options? }`
- `web.request` `{ model, conversation?, commands }`, with one command as the service names it
- `image.request` `{ prompt, model?, size?, quality?, background?, file? }`
- `models.list`, `limits.read`
- `cancel`

and these don't: `sign_in`, `sign_out`, `token.set` `{ token }`.

The program writes `{"ready":true}` first, then one body per line:

- With the `request_id` of a request: the events that `init.lua` describes, by their `kind`.
  The last one is `completed`, `failed` or `cancelled`.
- `account` `{ state, message?, source? }`: at the start, and when the sign-in changes.
- `limits` `{ plan?, credits?, windows }`: when an answer says what is left of the plan.

A line of another shape is logged and skipped. A full output makes the requests wait;
nothing they say is dropped. When the input closes, or the input or output breaks, the
running requests are dropped and the program ends. A token refresh that has started is still
saved, because it can use up the refresh token.
