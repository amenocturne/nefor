-- When a first request can go, and whom the person hears is missing.
local readiness = require("libs.startup-readiness")
local eq = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua").eq

local hear, give_notice
nefor.bus = { on_event = function(_, listener) hear = listener end }
nefor.process = { after = function(delay_ms, run)
  eq(delay_ms, 500)
  give_notice = run
end }

local function say(from, body, target)
  hear { origin = "step", target = target, payload = nefor.json.encode { type = "event", from = from, body = body } }
end
local function hello(name) say(name, { kind = name .. ".hello" }) end
local function offer(from, target, ...)
  local tools = {}
  for i, name in ipairs { ... } do tools[i] = { name = name } end
  say(from, { kind = "tool.register", tools = tools }, target)
end

local ready, heard
local function wait(options)
  ready, heard = 0, {}
  local all = { required_plugins = { "mag", "gate" }, required_provider = function() end, tool_gate = "gate",
    notice_after_ms = 500, on_ready = function() ready = ready + 1 end,
    on_waiting = function(names) heard[#heard + 1] = table.concat(names, ",") end }
  for name, value in pairs(options or {}) do all[name] = value end
  return readiness.wait(all)
end
local SOURCES = { files = { "read_file", "write_file" }, workflows = { "mag-apply" } }
local TOOLS = { "read_file", "write_file", "mag-apply" }

do -- every program, and every tool in what the gate offers now; said once
  wait { required_tools = TOOLS, tool_sources = SOURCES }
  hello("mag")
  eq(ready, 0)
  hello("gate")
  offer("gate", nil, "read_file", "write_file")
  offer("somebody", nil, table.unpack(TOOLS))
  offer("gate", "somebody", table.unpack(TOOLS))
  offer("gate", nil, "mag-apply")
  eq(ready, 0)
  offer("gate", nil, table.unpack(TOOLS))
  eq(ready, 1)
  hello("mag")
  eq({ ready, heard }, { 1, {} })
end

do -- the provider that is in use now, which a saved session can change, and what the config adds
  local provider, open = "default", false
  wait { required_plugins = {}, required_provider = function() return provider end, is_ready = function() return open end }
  hello("default")
  open, provider = true, "saved"
  say("chat", { kind = "chat.model.set_ack", provider = "saved" })
  eq(ready, 0)
  hello("saved")
  eq(ready, 1)
end

do -- after a while the person hears who is missing, and of every change
  local waiting = wait { required_tools = TOOLS, tool_sources = SOURCES }
  hello("other")
  eq(heard, {})
  give_notice()
  say("chat", { kind = "chat.toast" })
  hello("gate")
  offer("gate", nil, "mag-apply")
  waiting.forget("mag")
  offer("gate", nil, table.unpack(TOOLS))
  eq({ ready, heard }, { 1, { "gate,mag", "mag", "files", "" } })
end
