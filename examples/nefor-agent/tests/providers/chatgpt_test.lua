-- The agent's side of a service of kind `chatgpt`: one signs in to it, its plan has limits,
-- it can shorten a conversation, and it looks at the web. In place of plugins/chatgpt there
-- is an ordinary table with the same functions.
local account_usage = require("nefor.account_usage_protocol")
local chat = require("nefor.chat_protocol")
local conversation = require("nefor.conversation_protocol")
local protocol = require("nefor.provider_protocol")
local session = require("nefor.session_protocol")

local given, limits_reply, models_reply
local sign_ins, sign_outs = 0, 0
local running -- the last request: { request, on_event, cancelled }
local windows = { small = 100 }
local function run(_, request, on_event)
  local mine = { request = request, on_event = on_event, cancelled = 0 }
  running = mine
  return { cancel = function() mine.cancelled = mine.cancelled + 1 end }
end
local client = {
  stream = run, compact = run,
  models = function(_, reply) models_reply = reply end,
  context_window = function(_, model) return windows[model] end,
  limits = function(_, reply) limits_reply = reply end,
  sign_in = function() sign_ins = sign_ins + 1 end,
  sign_out = function() sign_outs = sign_outs + 1 end,
}
function client:connect() return self end
package.loaded.chatgpt = { start = function(options) given = options; return client end }

local later -- what `nefor.process.after` was last asked to do
local process = { after = function(ms, act) later = { ms = ms, act = act } end }
nefor.process = process
local warnings = {}
local function warn(message, fields) table.insert(warnings, { message = message, fields = fields }) end
nefor.log.warn = warn

local entry = { name = "plan", kind = "chatgpt", base_url = "http://localhost", response_headers_timeout_ms = 5,
  stream_idle_timeout_ms = 6, connect_timeout_ms = 7, short_request_timeout_ms = 8, max_delay_ms = 9, extra_args = { "--more" } }
local actor = assert(require("runtime.providers").actors({ entry }, {
  binaries = { ["chatgpt-provider"] = "/bin/chatgpt-provider" }, tool_gate = "gate",
  settings = { provider = "plan", compaction_policy = { kind = "Thresholds" } },
}))[1]

local published = assert(rawget(_test, "sent"))
local function said() -- on the bus since the last look
  local bodies = {}
  for i, sent in ipairs(published()) do
    assert(sent.from == "plan")
    bodies[i] = sent.body
  end
  return bodies
end
local function only(kind)
  local bodies = said()
  assert(#bodies == 1 and bodies[1].kind == kind.kind, nefor.json.encode(bodies))
  return bodies[1]
end
local function silent() assert(#said() == 0) end
local function tell(body)
  actor.receive_msg { origin = "step", payload = nefor.json.encode { type = "event", from = "someone", body = body } }
end

-- === The start, and the account ===

tell(conversation.opened { conversation_id = "talk", run_id = "lead", principal = "lead", system = "" })
assert(given)
assert(given.name == "plan" and given.base_url == "http://localhost" and given.program == "/bin/chatgpt-provider")
assert(given.response_headers_timeout_ms == 5 and given.stream_idle_timeout_ms == 6 and given.arguments == entry.extra_args)
assert(given.connect_timeout_ms == 7 and given.short_request_timeout_ms == 8 and given.max_delay_ms == 9)
given.on_ready()
assert(said()[1].kind == "plan.hello")
given.on_account { state = "login_required" }
local status = only(chat.auth_status)
assert(status.provider == "plan" and status.state == "login_required" and status.supports_login)
assert(not models_reply and not limits_reply)

-- Picking a model of a service one isn't signed in to is as good as signing in.
tell(session.model_selected { provider = "plan", model = "small" })
assert(only(session.model_selection_ack).model == "small" and sign_ins == 1)
tell(session.model_selected { provider = "plan", model = "new" })
local refused = only(session.model_selection_failed)
assert(refused.model == "new" and refused.error:find("no known context window", 1, true) and sign_ins == 1)

given.on_account { state = "connected", source = "file" }
assert(only(chat.auth_status).source == "file")
local listed = { models = { "small" }, context_windows = { small = 100 } }
models_reply(listed)
assert(only(chat.models_listed).models[1] == "small")
limits_reply { plan = "plus", windows = { { id = "week", used_percent = 10 } } }
local usage = only(account_usage.values).values[1]
assert(usage.usage_id == "plan/subscription" and usage.usage.plan == "plus" and usage.usage.windows[1].id == "week")
tell(session.model_selected { provider = "plan", model = "small" })
assert(only(session.model_selection_ack) and sign_ins == 1)

-- What an answer says of the plan, and what someone used elsewhere.
given.on_limits { plan = "pro" }
assert(only(account_usage.values).values[1].usage.plan == "pro")
limits_reply = nil
assert(later.ms == 300000)
later.act()
assert(limits_reply)(nil, { code = "network", message = "offline" })
silent()
tell(account_usage.query { usage_ids = { "plan/subscription", "other/subscription" } })
assert(only(account_usage.values).values[1].usage.plan == "pro", "the last known limits stay")

tell(chat.login_requested { provider = "other" })
tell(chat.login_requested { provider = "plan" })
tell(chat.logout_requested { provider = "plan" })
assert(sign_ins == 2 and sign_outs == 1)
given.on_account { state = "login_required" }
limits_reply = nil
later.act()
assert(only(chat.auth_status) and not limits_reply, "nobody is signed in, so there is nothing to ask for")

-- === A request ===

local function ask(id, prompt)
  tell { kind = protocol.generate.kind, provider = "plan", request_id = id, conversation_id = "talk", model = "small",
    approval_policy = "Default", provider_options = { service_tier = "fast" }, messages = { { role = "user", content = prompt } } }
  return running
end

local first = ask("first", "one")
assert(first.request.conversation == "talk" and first.request.options.service_tier == "fast")
assert(first.request.messages[1].content == "one" and not first.request.shortened)
local failed_attempt = { kind = "retry", attempt = 1, delay_ms = 250, status = 503, category = "endpoint",
  message = "HTTP 503", failure_message = "HTTP 503: untrusted text" }
first.on_event(failed_attempt)
local retry = only(protocol.event)
assert(retry.event == "retry" and retry.request_id == "first" and retry.delay_ms == 250)
local logged = warnings[#warnings]
assert(logged.message == "provider: failed attempt" and logged.fields.request_id == "first" and logged.fields.attempt == 1)
assert(logged.fields.failure_kind == "endpoint" and logged.fields.status == 503)
assert(logged.fields.error == "HTTP 503: untrusted text")
failed_attempt.kind = "retry"
first.on_event(failed_attempt)
assert(only(protocol.event).event == "retry")

-- What it publishes, it reads on the bus too, like everybody else.
local function answers(on_event, text)
  on_event { kind = "completed", text = text }
  local answer = only(protocol.event)
  assert(answer.event == "completed")
  tell(answer)
end
answers(first.on_event, "yes")

-- === Shortening a conversation ===

local function prepare(id, model, policy)
  tell(conversation.compaction_prepare_request { provider = "plan", request_id = id, model = model, policy = policy })
end
local THRESHOLDS = { kind = "Thresholds" }
prepare("needs none", "new", { kind = "Disabled" })
assert(only(conversation.compaction_prepared).outcome.kind == "Ready")
prepare("known", "small", THRESHOLDS)
local ready = only(conversation.compaction_prepared)
assert(ready.request_id == "known" and ready.outcome.regular_window == 100 and ready.outcome.capability.kind == "supported")
prepare("unknown", "new", THRESHOLDS)
assert(only(conversation.compaction_prepared).outcome.error.code == "compaction_capacity_missing")

local function compact(id)
  running = nil
  tell(protocol.compact { provider = "plan", conversation_id = "talk", request_id = id, model = "small" })
  return running
end
local function cancel(id) tell(protocol.cancel { conversation_id = "talk", request_id = id }) end
-- It tells how a compaction has ended, and reads that itself.
local function ended(id, how)
  local body = only(protocol.event)
  assert(body.request_id == id and body.conversation_id == "talk" and body.event == how)
  tell(body)
  return body
end

local checkpoint = { provider = "plan", model = "small", format = "f", artifact = "sealed" }
local done = assert(compact("done"))
assert(#done.request.messages == 2 and done.request.messages[1].content == "one" and done.request.model == "small")
assert(done.request.conversation == "talk" and not done.request.shortened)
silent()
done.on_event { kind = "retry", delay_ms = 3200, message = "HTTP 503 Service Unavailable" }
local notice = only(chat.toast)
assert(notice.id == "done" and notice.text == "Compaction retries in 4 s: HTTP 503 Service Unavailable")
assert(notice.ttl_ms > 3200, "the notice lasts until the next attempt")
done.on_event { kind = "completed", checkpoint = checkpoint }
assert(ended("done", "compacted").checkpoint.artifact == "sealed")

assert(not compact("again"), "nothing was said since, so the service is not asked")
assert(ended("again", "failed").error.code == "nothing_to_compact")

local second = ask("second", "two")
assert(second.request.shortened.checkpoint.artifact == "sealed")
assert(#second.request.shortened.messages == 1 and second.request.shortened.messages[1].content == "two")
assert(second.request.messages[1].content == "one", "the client chooses; a checkpoint can be of no use to it")
answers(second.on_event, "yes")

assert(compact("fails")).on_event { kind = "failed", code = "request_shape_invalid", message = "bad request", detail = { field = "model" } }
local failure = ended("fails", "failed").error
assert(failure.code == "request_shape_invalid" and failure.message == "bad request" and failure.detail.field == "model")
assert(compact("dies")).on_event { kind = "lost", message = "it died" }
assert(ended("dies", "failed").error.outcome == "unknown")

local cancelled = assert(compact("cancelled"))
cancel("another")
assert(cancelled.cancelled == 0)
cancel("cancelled")
cancel("cancelled")
assert(cancelled.cancelled == 1)

-- === Another provider, that lists its models late and can't shorten anything ===

local function other(table_client)
  local side = require("runtime.provider_actor").agent_side("plan", table_client, {})
  return function(id, policy)
    side.handle { kind = conversation.compaction_prepare_request.kind, provider = "plan", request_id = id,
      model = "small", policy = policy }
  end, side
end
local asked = 0
local prepare_late, late = other { compact = run, models = function(_, reply) asked, models_reply = asked + 1, reply end }
prepare_late("a", THRESHOLDS)
prepare_late("b", THRESHOLDS)
silent()
assert(asked == 1, "nothing is guessed before the list arrives, and it is asked for once")
models_reply(listed)
local bodies = said()
assert(#bodies == 3 and bodies[1].outcome.regular_window == 100 and bodies[2].request_id == "b")
assert(late.compaction_capability.kind == "supported")
prepare_late, late = other { compact = run, models = function(_, reply) models_reply = reply end }
prepare_late("offline", THRESHOLDS)
models_reply(nil, { message = "offline" })
local unlisted = said()[1]
assert(unlisted.request_id == "offline" and unlisted.outcome.error.code == "model_list_failed")
assert(unlisted.outcome.error.message == "offline")

local prepare_never, never = other {}
prepare_never("a", THRESHOLDS)
assert(only(conversation.compaction_prepared).outcome.error.code == "compaction_unsupported")
prepare_never("b")
assert(only(conversation.compaction_prepared).outcome.capability.kind == "unsupported")
never.handle(protocol.compact { provider = "plan", conversation_id = "talk", request_id = "c" })
assert(only(protocol.event).error.message == "context compaction is not supported by plan")

-- === Looking at the web ===

actor.tools.receive_msg { origin = "step", payload = nefor.json.encode { type = "event", from = "gate",
  body = { kind = "gate.hello" } } }
local advertised = published()[1]
assert(advertised.from == "plan-web" and advertised.kind == "gate.tools.advertise" and #advertised.body.tools == 6)
