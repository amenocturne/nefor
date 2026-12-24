local root = ... or "."
local function identity(value) return value end
local function decode(value) return type(value) == "table" and value or nil end

local function provider(dev, profile)
  local children = {}
  local function spawn(options)
    local args = options.command
    assert(args[1] == "/repo/target/" .. profile .. "/openai-provider")
    assert(args[2] == "--base-url" and args[3] == "http://localhost:11434")
    if children.missing then return nil, "missing program" end
    local child = { exit = options.on_exit, stdout = options.on_stdout, requests = {}, others = {} }
    function child:write(line)
      if self.closed then return nil, { message = "closed" } end
      assert(line.from == "openai")
      local requests = line.body.kind == "completion.request" and self.requests or self.others
      table.insert(requests, line.body)
      return true
    end
    function child:event(index, kind, value)
      self.stdout {
        kind = kind,
        request_id = self.requests[index].request_id,
        text = kind ~= "failed" and value or nil,
        message = kind == "failed" and value or nil,
      }
    end
    table.insert(children, child)
    return child
  end

  local env = setmetatable({
    nefor = { spawn = spawn, json = { encode = identity, decode = decode, mark_array = identity, is_array = function() return false end } },
    os = { getenv = function(name)
      assert(name == "NEFOR_DEV_DIR")
      return dev
    end },
  }, { __index = _G })
  local file = "plugins/openai/lua/openai/init.lua"
  local openai = assert(loadfile(root .. "/" .. file, "t", env))("openai", "/repo/" .. file)
  local model = openai.start { base_url = "http://localhost:11434/v1", model = "gemma3", key = "sesame" }
  local replies = {}
  local function ask(text)
    model:ask({ system = "decide", messages = { { role = "user", content = text } } }, function(answer, err)
      assert(not replies[text], "duplicate reply for " .. text)
      assert((answer == nil) ~= (err == nil))
      replies[text] = { answer = answer, err = err }
    end)
  end
  return ask, children, replies, model
end

local function overlapping_questions()
  local ask, children, replies = provider("/checkout", "debug")
  ask("first")
  ask("second")
  local child = children[1]
  local first = child.requests[1]
  assert(first.request_id ~= child.requests[2].request_id)
  assert(first.model == "gemma3")
  assert(first.messages[1].role == "system" and first.messages[1].content == "decide")
  assert(first.messages[2].role == "user" and first.messages[2].content == "first")
  child.stdout { ready = true }
  child:event(1, "text_delta", "partial")
  child:event(2, "failed", "unknown model")
  assert(replies.second.err == "unknown model" and not replies.first)
  child:event(1, "completed", "yes")
  child:event(1, "completed", "duplicate")
  assert(replies.first.answer == "yes")
  ask("offline")
  child:event(3, "failed", "connection refused")
  assert(replies.offline.err == "connection refused")
  ask("online")
  child:event(4, "completed", "no")
  assert(replies.online.answer == "no")
end

local function process_recovery()
  local ask, children, replies = provider(nil, "release")
  children.missing = true
  ask("missing")
  assert(replies.missing.err == "missing program")
  children.missing = false
  ask("one")
  ask("two")
  children[1].exit(1)
  assert(replies.one.err and replies.two.err)
  ask("three")
  children[2].closed = true
  ask("four")
  assert(replies.three.err == "closed" and replies.four.err == "closed")
  ask("five")
  children[2].exit(1)
  children[3]:event(1, "completed", "yes")
  assert(replies.five.answer == "yes")
end

local function a_stream_has_one_ending()
  local _, children, _, model = provider(nil, "release")
  local heard = {}
  local function stream(name, request)
    heard[name] = {}
    return model:stream(request, function(event) table.insert(heard[name], event.kind) end)
  end
  local question = { { role = "user", content = "look" } }
  local tool = { name = "look", description = "Looks.", parameters = { type = "object" }, owner = "me" }
  local first = stream("first", { model = "other", messages = question, tools = { tool }, additions = { extra = 1 } })
  local child = children[1]
  assert(child.others[1].kind == "key.set" and child.others[1].key == "sesame")
  local sent = child.requests[1]
  assert(sent.model == "other" and sent.request_additions.extra == 1)
  assert(sent.tools[1].name == "look" and sent.tools[1].parameters.type == "object" and not sent.tools[1].owner)

  child:event(1, "text_delta", "a")
  first:cancel()
  assert(child.others[2].kind == "completion.cancel" and child.others[2].request_id == sent.request_id)
  child:event(1, "usage")
  child:event(1, "cancelled")
  child:event(1, "completed", "late")
  first:cancel()
  assert(table.concat(heard.first, " ") == "text_delta usage cancelled" and #child.others == 2)

  local call = { id = "c", name = "look", arguments = "nothing" }
  stream("invalid", { messages = { { role = "assistant", tool_calls = { call } } } })
  assert(table.concat(heard.invalid) == "failed" and #child.requests == 1)

  stream("dies", { messages = question })
  local models
  model:models(function(list, err) models = { list = list, err = err } end)
  child.exit(9)
  assert(table.concat(heard.dies) == "lost" and models.err and not models.list)

  model:models(function(list, err) models = { list = list, err = err } end)
  assert(children[2].others[1].kind == "key.set" and children[2].others[2].kind == "models.list")
  children[2].stdout { kind = "models.failed", request_id = children[2].others[2].request_id,
    code = "unauthorized", message = "HTTP 401" }
  assert(models.err.code == "unauthorized")
end

local function the_program_is_closed_or_killed()
  local _, children, _, model = provider(nil, "release")
  assert(not model:close() and not model:kill(), "there is no program yet")
  model:connect()
  local ended = {}
  for _, how in ipairs { "close", "kill" } do
    children[1][how] = function() table.insert(ended, how); return true end
    assert(model[how](model))
  end
  assert(table.concat(ended, " ") == "close kill")
end

overlapping_questions()
the_program_is_closed_or_killed()
process_recovery()
a_stream_has_one_ending()
