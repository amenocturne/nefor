local root = ... or "."
local function identity(value) return value end
local function decode(value) return type(value) == "table" and value or nil end

-- The library with a program that the test plays. `heard` collects what `on_event` gets.
local function start(options, dev)
  local children = {}
  local function spawn(given)
    if children.missing then return nil, "missing program" end
    local child = { command = given.command, exit = given.on_exit, stderr = given.on_stderr, stdout = given.on_stdout, sent = {} }
    function child:write(line)
      if self.closed then return nil, { message = "closed" } end
      assert(line.from == "chatgpt")
      table.insert(self.sent, line.body)
      return true
    end
    -- Answers the request that was sent as number `index`.
    function child:answer(index, event)
      event.request_id = self.sent[index].request_id
      self.stdout(event)
    end
    table.insert(children, child)
    return child
  end
  local env = setmetatable({
    nefor = { spawn = spawn, json = { encode = identity, decode = decode, mark_array = identity } },
    os = { getenv = function() return dev end },
  }, { __index = _G })
  local file = "plugins/chatgpt/lua/chatgpt/init.lua"
  local library = assert(loadfile(root .. "/" .. file, "t", env))("chatgpt", "/repo/" .. file)
  return library.start(options), children
end

local function listener()
  local heard = {}
  return heard, function(event) table.insert(heard, event) end
end
local function kinds(heard)
  local names = {}
  for i, event in ipairs(heard) do names[i] = event.kind end
  return table.concat(names, " ")
end
local function replies()
  local got = {}
  return got, function(result, err) table.insert(got, { result = result, err = err }) end
end
local QUESTION = { { role = "user", content = "look" } }

local function the_program_starts_with_the_first_request()
  local client, children = start({ model = "small" }, "/checkout")
  assert(#children == 0)
  local got, reply = replies()
  client:ask({ system = "decide", messages = QUESTION }, function(...) reply(...) end)
  local child = children[1]
  assert(table.concat(child.command, " ") == "/repo/target/debug/chatgpt-provider --name chatgpt")
  local sent = child.sent[1]
  assert(#child.sent == 1 and sent.kind == "completion.request" and sent.model == "small")
  assert(sent.messages[1].role == "system" and sent.messages[1].content == "decide")
  assert(sent.messages[2].content == "look")
  child:answer(1, { kind = "completed", text = " yes\n" })
  child:answer(1, { kind = "completed", text = "again" })
  assert(#got == 1 and got[1].result == "yes")
end

local function what_start_was_given_reaches_the_program()
  local heard, ready = {}, 0
  local client, children = start {
    name = "mine", program = "/bin/chatgpt", token = "sesame", arguments = { "--more" },
    base_url = "http://localhost", response_headers_timeout_ms = 5, stream_idle_timeout_ms = 6,
    connect_timeout_ms = 7, short_request_timeout_ms = 8, max_delay_ms = 9,
    on_ready = function() ready = ready + 1 end,
    on_account = function(account) heard.account = account end,
    on_limits = function(limits) heard.limits = limits end,
    on_stderr = function(line) heard.line = line end,
    on_exit = function(code) heard.code = code end,
  }
  assert(client:connect() == client and client:connect() == client and #children == 1)
  local child = children[1]
  local command = " " .. table.concat(child.command, " ") .. " "
  assert(child.command[1] == "/bin/chatgpt" and child.command[#child.command] == "--more")
  for _, part in ipairs { "--name mine", "--base-url http://localhost", "--response-headers-timeout-ms 5",
    "--stream-idle-timeout-ms 6", "--connect-timeout-ms 7", "--short-request-timeout-ms 8", "--max-delay-ms 9" } do assert(command:find(" " .. part .. " ", 1, true), command) end
  assert(child.sent[1].kind == "token.set" and child.sent[1].token == "sesame")

  child.stdout { ready = true }
  child.stdout { kind = "account", state = "connected" }
  child.stdout { kind = "limits", plan = "plus" }
  client:sign_in()
  client:sign_out()
  local ended = {}
  for _, how in ipairs { "close", "kill" } do
    child[how] = function() table.insert(ended, how); return true end
    assert(client[how](client))
  end
  assert(table.concat(ended, " ") == "close kill")
  child.stderr("oops")
  child.exit(7)
  assert(ready == 1 and heard.account.state == "connected" and heard.limits.plan == "plus")
  assert(child.sent[2].kind == "sign_in" and child.sent[3].kind == "sign_out")
  assert(heard.line == "oops" and heard.code == 7)
  children.missing = true
  client:sign_in()
  assert(heard.account.state == "error" and heard.account.message == "missing program")
end

local function each_request_has_one_ending()
  local client, children = start {}
  local first, on_first = listener()
  local running = client:stream({
    model = "large", messages = QUESTION, reasoning_effort = "high", output_schema = { type = "object" },
    conversation = "talk", options = { service_tier = "fast" },
    tools = { { name = "look", description = "Looks.", parameters = { type = "object" }, owner = "me" } },
  }, on_first)
  local child = children[1]
  local sent = child.sent[1]
  assert(sent.model == "large" and sent.reasoning_effort == "high" and sent.output_schema.type == "object")
  assert(sent.conversation == "talk" and sent.options.service_tier == "fast")
  assert(sent.tools[1].name == "look" and sent.tools[1].parameters.type == "object" and not sent.tools[1].owner)

  local second, on_second = listener()
  client:stream({ messages = QUESTION }, on_second)
  child:answer(2, { kind = "failed", message = "unknown model" })
  child:answer(1, { kind = "text_delta", text = "a" })
  running:cancel()
  assert(child.sent[3].kind == "cancel" and child.sent[3].request_id == sent.request_id)
  child:answer(1, { kind = "usage" })
  child:answer(1, { kind = "cancelled" })
  child:answer(1, { kind = "completed" })
  running:cancel()
  assert(kinds(first) == "text_delta usage cancelled" and kinds(second) == "failed" and #child.sent == 3)
  assert(first[1].request_id == nil)
end

local function a_program_that_dies_is_started_again()
  local client, children = start {}
  children.missing = true
  local heard, on_event = listener()
  client:stream({ messages = QUESTION }, on_event):cancel()
  assert(kinds(heard) == "lost" and heard[1].message == "missing program")
  children.missing = false

  local got, reply = replies()
  -- Whoever hears of the death can ask again at once.
  client:stream({ messages = QUESTION }, function(event)
    if event.kind == "lost" then client:models(reply) end
  end)
  client:limits(reply)
  client:web_search({ query = "whales" }, reply)
  children[1].stderr("out of memory")
  children[1].exit(9)
  assert(#got == 2 and got[1].err.code == "lost" and got[1].err.message:find("9. out of memory", 1, true))
  assert(#children == 2 and children[2].sent[1].kind == "models.list")
  children[2].closed = true
  client:limits(reply)
  assert(#got == 4 and got[4].err.message == "closed")
end

local function a_checkpoint_goes_back_only_to_the_model_that_made_it()
  local client, children = start { name = "mine", model = "small" }
  local heard, on_event = listener()
  client:compact({ messages = QUESTION, tools = {} }, on_event)
  local child = children[1]
  assert(child.sent[1].kind == "compaction.request" and child.sent[1].messages[1].content == "look")
  child:answer(1, { kind = "retry", delay_ms = 1 })
  child:answer(1, { kind = "completed", checkpoint = { { type = "compaction" } } })
  assert(kinds(heard) == "retry completed")
  local checkpoint = heard[2].checkpoint
  assert(checkpoint.provider == "mine" and checkpoint.model == "small")

  local after = { { role = "user", content = "after" } }
  local function sent(ask, model, changes)
    local mine = {}
    for key, value in pairs(checkpoint) do mine[key] = value end
    for key, value in pairs(changes or {}) do mine[key] = value end
    client[ask](client, { model = model, messages = QUESTION, shortened = { checkpoint = mine, messages = after } },
      function() end)
    return child.sent[#child.sent]
  end
  for _, ask in ipairs { "stream", "compact" } do
    local short = sent(ask)
    assert(short.checkpoint[1].type == "compaction" and #short.messages == 1 and short.messages[1].content == "after")
    for _, whole in ipairs { sent(ask, "large"), sent(ask, nil, { provider = "other" }),
      sent(ask, nil, { format = "other" }), sent(ask, nil, { artifact = { items = {} } }) } do
      assert(not whole.checkpoint and whole.messages[1].content == "look")
    end
  end
end

local function the_web_in_the_words_of_the_service()
  local client, children = start { model = "small" }
  local got, reply = replies()
  local function command(name, request)
    client[name](client, request, reply)
    local sent = children[1].sent[#children[1].sent]
    assert(sent.kind == "web.request" and sent.model == (request.model or "small"))
    return sent.commands, sent
  end
  local search = command("web_search", { query = "whales", recency_days = 3, domains = { "a.org" } }).search_query[1]
  assert(search.q == "whales" and search.recency == 3 and search.domains[1] == "a.org")
  assert(command("web_image_search", { query = "whales" }).image_query[1].q == "whales")
  local open, sent = command("web_open", { url = "ref", line = 0, model = "large", conversation = "talk" })
  assert(open.open[1].ref_id == "ref" and open.open[1].lineno == 0 and sent.conversation == "talk")
  assert(command("web_click", { url = "ref", link = 4 }).click[1].id == 4)
  assert(command("web_find", { url = "ref", pattern = "x" }).find[1].pattern == "x")
  assert(command("web_screenshot", { url = "ref", page = 0 }).screenshot[1].pageno == 0)

  children[1]:answer(1, { kind = "completed", text = "found" })
  assert(got[1].result.text == "found" and not got[1].err)
  -- Of a page that can't be shown the service still says something.
  children[1]:answer(6, { kind = "failed", message = "no page", text = "said" })
  assert(got[2].result.text == "said" and got[2].err.message == "no page")
  children[1]:answer(2, { kind = "cancelled" })
  assert(not got[3].result and got[3].err.code == "cancelled")
end

local function what_else_the_plan_has()
  local client, children = start {}
  local got, reply = replies()
  client:models(reply)
  client:limits(reply)
  client:generate_image({ prompt = "a whale", file = "whale.png", other = 1 }, reply)
  local child = children[1]
  assert(not client:context_window("new") and client:context_window("gpt-5.5") == 272000)
  child:answer(1, { kind = "completed", models = { "new", "gpt-5.5", "unheard-of" }, context_windows = { new = 5 } })
  local list = got[1].result
  assert(table.concat(list.models, " ") == "new gpt-5.5", "a model without a known window is left out")
  assert(list.context_windows["gpt-5.5"] == 272000 and client:context_window("new") == 5)
  child:answer(2, { kind = "completed", plan = "plus" })
  assert(child.sent[2].kind == "limits.read" and got[2].result.plan == "plus")
  assert(child.sent[3].kind == "image.request" and child.sent[3].file == "whale.png" and not child.sent[3].other)
  child:answer(3, { kind = "failed", message = "sign in" })
  assert(got[3].err.code == "failed" and got[3].err.message == "sign in")
end

the_program_starts_with_the_first_request()
what_start_was_given_reaches_the_program()
each_request_has_one_ending()
a_program_that_dies_is_started_again()
a_checkpoint_goes_back_only_to_the_model_that_made_it()
the_web_in_the_words_of_the_service()
what_else_the_plan_has()
