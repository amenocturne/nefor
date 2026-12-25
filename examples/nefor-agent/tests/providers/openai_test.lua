-- The agent's side of a service of kind `openai`. In place of plugins/openai there is an
-- ordinary table with the same functions, which is all a test needs.
local account_usage = require("nefor.account_usage_protocol")
local chat = require("nefor.chat_protocol")
local protocol = require("nefor.provider_protocol")
local session = require("nefor.session_protocol")

local given, asked, list, connected
local context = { messages = { { id = "m1", role = "user", content = "hello" } }, watermark = 3, history_id = "m1" }
local client = {}
function client:stream(request, on_event)
  asked = { request = request, on_event = on_event, cancelled = 0 }
  local mine = asked
  return { cancel = function() mine.cancelled = mine.cancelled + 1 end }
end
function client:models(reply) list = reply end
function client:connect() connected = true; return self end
package.loaded.openai = { start = function(options) given = options; return client end }
package.loaded["libs.provider-history"] = { new = function()
  return { context = function() return context end }
end }
local providers = require("runtime.providers")

local entry = { name = "lab", kind = "openai", base_url = "http://localhost/v1", model = "small", static_token = "sesame",
  reports_cost = true, transport_retry = { max_attempts = 1 }, extra_args = { "--more" } }
local actor = assert(providers.actors({ entry }, {
  binaries = { ["openai-provider"] = "/bin/openai-provider" }, project_skills = nil,
  settings = { provider = "other" },
}))[1]

local function said() -- on the bus since the last look
  local bodies = {}
  for i, sent in ipairs(_test.sent()) do
    assert(sent.from == "lab")
    bodies[i] = sent.body
  end
  return bodies
end
local function tell(body)
  actor.receive_msg { origin = "step", payload = nefor.json.encode { type = "event", from = "someone", body = body } }
end
local function event(body, kind, request_id)
  assert(body.kind == protocol.event.kind and body.provider == "lab")
  assert(body.event == kind and body.request_id == request_id, body.event)
  return body
end
said()

-- === The start ===

assert(given.name == "lab" and given.base_url == "http://localhost/v1" and given.model == "small")
assert(given.key == "sesame" and given.program == "/bin/openai-provider")
assert(given.retry == entry.transport_retry and given.arguments == entry.extra_args)
assert(actor.connect() == client and connected)
given.on_ready()
local hello, status, boot = table.unpack(said())
assert(hello.kind == "lab.hello")
assert(status.kind == chat.auth_status.kind and status.state == "connected" and status.provider == "lab")
assert(boot.kind == session.model_selection_ack.kind and boot.model == "small" and boot.selection_origin == "provider_boot")
local line, code
actor.on_stderr, actor.on_exit = function(value) line = value end, function(value) code = value end
given.on_stderr("oops")
given.on_exit(7)
assert(line == "oops" and code == 7)

tell(session.model_selected { provider = "lab", model = "large" })
tell(session.model_selected { provider = "other", model = "huge" })
local chosen, more = table.unpack(said())
assert(chosen.kind == session.model_selection_ack.kind and chosen.model == "large" and not more)

-- === A request ===

local function ask(id, extra)
  local body = { kind = protocol.generate.kind, provider = "lab", request_id = id, conversation_id = "talk", model = "small", approval_policy = "Default", tools = { "look" } }
  for key, value in pairs(extra or {}) do body[key] = value end
  tell(body)
  return asked
end
tell(require("nefor.tool_protocol").registered { tools = { { name = "look", description = "Looks.", parameters = { type = "object" } } } })

local first = ask("first", { reasoning_effort = "high" })
assert(first, nefor.json.encode(said()))
assert(first.request.model == "small" and first.request.reasoning_effort == "high")
assert(first.request.messages[1].content == "hello" and #first.request.messages == 1)
assert(#first.request.tools == 1 and first.request.tools[1].description == "Looks.")
assert(first.request.additions.usage.include == true)
assert(#said() == 0)

first.on_event { kind = "text_delta", text = "yes" }
first.on_event { kind = "usage", completion_id = "a", usage = { extensions = { cost = 0.25, is_byok = false } } }
first.on_event { kind = "completed", text = "yes", model = "small" }
local bodies = said()
assert(event(bodies[1], "text_delta", "first").text == "yes")
assert(bodies[2].kind == account_usage.values.kind and bodies[2].values[1].usage.amount == 0.25)
assert(bodies[3].kind == "openrouter.usage.cost_contribution.recorded" and bodies[3].request_id == "first")
event(bodies[4], "usage", "first")
assert(event(bodies[5], "completed", "first").text == "yes" and #bodies == 5)

-- Whoever cancelled hears nothing more, but what it has cost still counts.
local second = ask("second")
tell(protocol.cancel { request_id = "second" })
assert(second.cancelled == 1)
second.on_event { kind = "text_delta", text = "too late" }
second.on_event { kind = "usage", completion_id = "b", usage = { extensions = { cost = 0.5, is_byok = false } } }
second.on_event { kind = "cancelled" }
bodies = said()
assert(#bodies == 2 and bodies[1].values[1].usage.amount == 0.75 and bodies[2].cancelled == true)
tell(protocol.cancel { request_id = "second" })
assert(second.cancelled == 1, "a request that has ended is not cancelled again")

-- With a key of the person's own, the upstream provider sends a bill too. What the service
-- doesn't say adds nothing.
local before = 0.75
for i, case in ipairs {
  { { cost = 0.25, is_byok = true, cost_details = { upstream_inference_cost = 1 } }, 1.25 },
  { { cost = 0.25, is_byok = true, cost_details = { upstream_inference_cost = nefor.json.decode("null"),
    upstream_inference_prompt_cost = 0.5, upstream_inference_completions_cost = 1 } }, 1.75 },
  { { cost = 0.25, is_byok = true, cost_details = nefor.json.decode("null") }, 0.25 },
  { { is_byok = true, cost_details = { upstream_inference_cost = 1 } }, 1 },
  { { cost = 0.25, is_byok = false, cost_details = { upstream_inference_cost = 1 } }, 0.25 },
  { { cost = 0.25 }, 0.25 },
  { { cost = "free" } }, { { cost = -1 } }, { nil },
} do
  ask("priced" .. i).on_event { kind = "usage", usage = { extensions = case[1] } }
  local total = said()[1].values
  assert((total and total[1].usage.amount - before or nil) == case[2], i)
  before = total and total[1].usage.amount or before
end

ask("third").on_event { kind = "lost", message = "the program died" }
local lost = event(said()[1], "failed", "third")
assert(lost.error.code == "provider_delivery_failed" and lost.error.outcome == "unknown")

-- When the model can't do what was asked, the message says what to choose instead.
local function refusal(reason, effort)
  local request = ask("refused", { reasoning_effort = effort })
  request.on_event { kind = "failed", code = reason, message = "HTTP 400: no" }
  return event(said()[1], "failed", "refused").message
end
assert(refusal("thinking_unsupported", "high") == "small can't think. Choose the effort `none`.\nHTTP 400: no")
assert(refusal("tools_unsupported", "none")
  == "small can't use tools, and this agent needs them. Choose another model.\nHTTP 400: no")
assert(refusal("effort_unsupported", "none") == "small doesn't have the effort `none`. Choose another one.\nHTTP 400: no")
assert(refusal("thinking_unsupported", "none")
  == "small can't think, and its service takes no effort for it, not even `none`. Choose another model, or take "
  .. "`reasoning_effort` out of config/settings.lua and start a new session.\nHTTP 400: no")
assert(refusal(nil, "high") == "HTTP 400: no")

-- The notice of a full context counts as read only when the model gets it.
context.policy_state = { notices = { full = { message_id = "m1", epoch_id = "e" } } }
ask("told", { notice_id = "full", epoch_id = "e" })
bodies = said()
assert(#bodies == 1 and bodies[1].kind == protocol.context_included.kind and bodies[1].request_id == "told")
assert(bodies[1].notice_id == "full" and bodies[1].context_watermark == 3 and bodies[1].history_id == "m1")
for _, untold in ipairs { { notice_id = "other", epoch_id = "e" }, { notice_id = "full", epoch_id = "old" } } do
  asked = nil
  assert(not ask("untold", untold))
  assert(event(said()[1], "failed", "untold").error.code == "notice_not_in_submitted_context")
end

-- === The models ===

tell(chat.model_list_requested { provider = "lab" })
list({ models = { "small" }, context_windows = { small = 100 } })
bodies = said()
assert(#bodies == 1 and bodies[1].kind == chat.models_listed.kind and bodies[1].models[1] == "small")
tell(chat.model_list_requested { provider = "lab" })
list(nil, { code = "unauthorized", message = "HTTP 401" })
bodies = said()
assert(#bodies == 2 and bodies[1].kind == chat.auth_status.kind and bodies[1].state == "error")
assert(bodies[2].kind == chat.models_list_failed.kind and bodies[2].message == "HTTP 401")
