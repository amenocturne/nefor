local root = ... or "."
local function identity(value) return value end

local function provider(dev, profile)
  local children = {}
  local function spawn(options)
    local args = options.command
    assert(args[1] == "/repo/target/" .. profile .. "/openai-provider")
    assert(args[2] == "--base-url" and args[3] == "http://localhost:11434")
    assert(args[6] == "--api-key=")
    if children.missing then return nil, "missing program" end
    local child = { exit = options.on_exit, stdout = options.on_stdout, requests = {} }
    function child:write(line)
      if self.closed then return nil, { message = "closed" } end
      assert(line.from == "openai" and line.body.kind == "openai.completion.request")
      table.insert(self.requests, line.body)
      return true
    end
    function child:event(index, event, value)
      self.stdout {
        kind = "openai.completion.event",
        request_id = self.requests[index].request_id,
        event = event,
        text = event ~= "error" and value or nil,
        message = event == "error" and value or nil,
      }
    end
    table.insert(children, child)
    return child
  end

  local env = setmetatable({
    nefor = { spawn = spawn, json = { encode = identity, decode = identity, mark_array = identity } },
    os = { getenv = function(name)
      assert(name == "NEFOR_DEV_DIR")
      return dev
    end },
  }, { __index = _G })
  local file = "plugins/openai/lua/openai/init.lua"
  local openai = assert(loadfile(root .. "/" .. file, "t", env))("openai", "/repo/" .. file)
  local model = openai.start { base_url = "http://localhost:11434/v1", model = "gemma3" }
  local replies = {}
  local function ask(text)
    model:ask({ system = "decide", messages = { { role = "user", content = text } } }, function(answer, err)
      assert(not replies[text], "duplicate reply for " .. text)
      assert((answer == nil) ~= (err == nil))
      replies[text] = { answer = answer, err = err }
    end)
  end
  return ask, children, replies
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
  child:event(2, "error", "unknown model")
  assert(replies.second.err == "unknown model" and not replies.first)
  child:event(1, "completed", "yes")
  child:event(1, "completed", "duplicate")
  assert(replies.first.answer == "yes")
  ask("offline")
  child:event(3, "error", "connection refused")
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

overlapping_questions()
process_recovery()
