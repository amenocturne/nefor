-- What a ChatGPT subscription offers: its models, the web, images, and how much of the plan
-- is left.
--
--   local chatgpt = require("chatgpt").start { model = "gpt-5.5" }
--
--   chatgpt:ask({ system = "Be kind.", messages = messages }, function(answer, err) ... end)
--
--   local running = chatgpt:stream({ messages = messages, tools = tools }, function(event)
--     if event.kind == "text_delta" then io.write(event.text) end
--   end)
--   running:cancel()
--
--   chatgpt:web_search({ query = "ferries to Colonia" }, function(found, err) ... end)
--   chatgpt:generate_image({ prompt = "a blue whale", file = "whale.png" }, function(made, err) ... end)
--
-- The rest is done here: a program (src/) that signs in, does the HTTP, streams and retries;
-- its messages, and which of them belongs to which request; and starting it again when it
-- died.
--
-- To test what uses it, put a table with the same functions in its place.
--
-- === Signing in ===
--
-- `sign_in` opens a browser, and `sign_out` forgets the login. It is saved, for every client
-- on this machine; `chatgpt-provider login` in a terminal saves it too. How it stands comes
-- to `on_account` of `start`, first of all when the program has started:
--
--   { state, message, source }     "connected", "login_required", "login_in_progress" or
--                                  "error"
--
-- === Asking a model ===
--
-- `stream` takes
--
--   messages           { role, content }, where the role is "system", "user", "assistant" or
--                      "tool". One of the assistant can have `tool_calls`, each { id, name,
--                      arguments }, and the `provider_context` that came with its answer; the
--                      result of a call has its `tool_call_id`.
--   model              if not the one given to `start`
--   tools              { name, description, parameters }, the parameters as JSON schema
--   reasoning_effort, output_schema
--   conversation       a name for it: the service finds what it has cached under this
--   shortened          { checkpoint, messages }: a checkpoint of `compact`, and only the
--                      messages after it. It takes the place of `messages` if this model can
--                      read the checkpoint.
--   options            { service_tier = "fast" }; there is no other
--
-- and calls `on_event` with these events, by their `kind`:
--
--   text_delta, reasoning_delta    { text }
--   retry            { message, delay_ms, attempt, … }: it broke off, and is asked for again.
--                    What has come so far counts for nothing. What the service had finished of
--                    it follows as new deltas.
--   usage            { usage, latest_response_usage, model }
--   tool_call        { id, name, arguments }: what the model wants done
--
-- and then with exactly one of these, which is the last:
--
--   completed        { text, reasoning, finish_reason, model, provider_context, … }
--   failed           { message, code, … }. The code is "effort_unsupported" or
--                    "thinking_unsupported" when the model can't do what the request asks for.
--   cancelled        after `cancel`, unless the answer came first
--   lost             { message }: the program died, and nobody knows what the service did
--
-- `compact` makes a conversation short. It takes the same request, and the only events
-- before the last are `retry`. `completed` has the `checkpoint`: a table to keep, which only
-- the model that made it can read.
--
-- === Everything else ===
--
-- The other functions have one answer. They call `reply(result)`, or `reply(nil, { code,
-- message })`, where the code is "failed", "cancelled" or "lost". All return what can `:cancel()`.
--
--   models(reply)                  { models = names, context_windows = tokens by name, … }
--   limits(reply)                  what is left of the plan: { plan, credits, windows }, each
--                                  window { id, used_percent, window_seconds, reset_at }
--
-- For the web, a request also has a `model`, if not that of `start`, and can have a
-- `conversation`: what one finds, the others of the same can open. `url` can be a reference
-- from an earlier result. They find { text, results }.
--
--   web_search, web_image_search   { query, recency_days, domains }
--   web_open                       { url, line }, the line counted from 0
--   web_click                      { url, link }, by the number of the link
--   web_find                       { url, pattern }
--   web_screenshot                 { url, page } of a PDF, counted from 0. When it fails, there
--                                  can be both a result, with what the service said, and an
--                                  error.
--
--   generate_image                 { prompt, size, quality, background, model, file }. It
--                                  makes { file }, or { base64 } without a file to write to.

local _, filename = ...
local root = filename:match("^(.*)plugins/chatgpt/lua/chatgpt/init%.lua$")
local json = nefor.json

local ENDINGS = { completed = true, failed = true, cancelled = true, lost = true }

local CHECKPOINT_FORMAT = "chatgpt.responses.compaction.v1"

-- The service gives no window for some models. These are from the catalog that comes with
-- Codex. Only exact names: a new model does not get its family's window until someone says so.
local CONTEXT_WINDOWS = { ["gpt-oss-120b"] = 128000, ["gpt-oss-20b"] = 128000 }
for _, name in ipairs({ "gpt-6.1-sol", "gpt-6-sol", "gpt-6-luna", "gpt-5.6-sol", "gpt-5.5",
  "gpt-5.4", "gpt-5.4-mini", "gpt-5.3-codex", "gpt-5.2-codex", "gpt-5.2", "gpt-5.1-codex-max",
  "gpt-5.1-codex", "gpt-5.1", "gpt-5-codex", "gpt-5", "gpt-5.1-codex-mini", "gpt-5-codex-mini",
  "codex-auto-review" }) do CONTEXT_WINDOWS[name] = 272000 end

local function command(options, name)
  local profile = os.getenv("NEFOR_DEV_DIR") and "debug" or "release"
  local argv = { options.program or root .. "target/" .. profile .. "/chatgpt-provider", "--name", name }
  for flag, value in pairs {
    ["--base-url"] = options.base_url,
    ["--response-headers-timeout-ms"] = options.response_headers_timeout_ms,
    ["--stream-idle-timeout-ms"] = options.stream_idle_timeout_ms,
    ["--connect-timeout-ms"] = options.connect_timeout_ms,
    ["--short-request-timeout-ms"] = options.short_request_timeout_ms,
    ["--max-delay-ms"] = options.max_delay_ms,
  } do
    argv[#argv + 1], argv[#argv + 2] = flag, tostring(value)
  end
  local more = options.arguments or {}
  return table.move(more, 1, #more, #argv + 1, argv)
end

-- What the program reads of a message; a caller's own can have more.
local function plain_message(message)
  local calls
  for index, call in ipairs(message.tool_calls or {}) do
    calls = calls or {}
    calls[index] = { id = call.id, name = call.name, arguments = call.arguments }
  end
  return { role = message.role, content = message.content, tool_calls = calls,
    tool_call_id = message.tool_call_id, provider_context = message.provider_context }
end

local function plain_tool(tool)
  return { name = tool.name, description = tool.description, parameters = tool.parameters }
end

local function each(list, change)
  local changed = json.mark_array({})
  for index, value in ipairs(list or {}) do changed[index] = change(value) end
  return changed
end

-- `reply` is for who doesn't want the events.
local function only_the_end(reply)
  return function(event)
    if event.kind == "completed" then
      reply(event)
    elseif ENDINGS[event.kind] then
      local err = { code = event.kind, message = event.message or event.kind }
      -- A failed look at the web can have a text all the same.
      reply(event.text and event or nil, err)
    end
  end
end

-- What the program wrote. `program` is its state, as `connect` makes it.
local function receive(program, line, options)
  local body = json.decode(line)
  if type(body) ~= "table" then return end
  if body.ready then
    if options.on_ready then options.on_ready() end
  elseif body.kind == "account" then
    if options.on_account then options.on_account(body) end
  elseif body.kind == "limits" then
    if options.on_limits then options.on_limits(body) end
  else
    local on_event = program.requests[body.request_id]
    if not on_event then return end
    if ENDINGS[body.kind] then program.requests[body.request_id] = nil end
    body.request_id = nil
    on_event(body)
  end
end

-- `options`, of which none is needed:
--
--   model                for requests that name none
--   token                an access token, instead of signing in. It isn't refreshed.
--   on_account(account)  how the sign-in stands, whenever that changes
--   on_limits(limits)    what an answer has left of the plan, as from `limits`
--   base_url             where the service is, if not at chatgpt.com
--   response_headers_timeout_ms, stream_idle_timeout_ms
--                        how long the service may be silent before a request is tried again
--   connect_timeout_ms, short_request_timeout_ms, max_delay_ms
--                        how long to wait for a connection, for the answer to `models`,
--                        `limits` or a look at the web, and at most between two attempts
--   name                 kept with what a model returns: only a client with the same name gives
--                        it back to the model
--   program              where the program is, if not in this checkout's target folder
--   arguments            more arguments for the program
--   on_ready()           the program has started
--   on_stderr(line), on_exit(code)
--
-- The program starts with the first request, and again with the next one after it died.
local function start(options)
  options = options or {}
  local name = options.name or "chatgpt"
  local current -- the program that takes requests, if one runs
  local number = 0
  local listed = {} -- context windows by model, as the service last gave them
  local client = {}

  local function lost(program, message)
    -- Whoever hears of it can ask again at once, and gets a new program.
    if current == program then current = nil end
    local requests = program.requests
    program.requests = {}
    for _, on_event in pairs(requests) do on_event { kind = "lost", message = message } end
  end

  local function write(program, body)
    local ok, err = program.child:write(assert(json.encode { from = "chatgpt", body = body }))
    if not ok then lost(program, err.message) end
  end

  local function connect()
    if current then return current end
    local program = {
      requests = {}, -- the `on_event` of each request, by its ID
      last_words = "",
    }
    local child, err = nefor.spawn {
      command = command(options, name),
      on_stdout = function(line) receive(program, line, options) end,
      on_stderr = function(line)
        program.last_words = line
        if options.on_stderr then options.on_stderr(line) end
      end,
      on_exit = function(code)
        lost(program, ("chatgpt-provider exited with %d. %s"):format(code, program.last_words))
        if options.on_exit then options.on_exit(code) end
      end,
    }
    if not child then return nil, err end
    program.child, current = child, program
    if options.token then write(program, { kind = "token.set", token = options.token }) end
    return program
  end

  local function request(kind, body, on_event)
    local program, err = connect()
    if not program then
      on_event { kind = "lost", message = err }
      return { cancel = function() end }
    end
    number = number + 1
    local id = tostring(number)
    body.kind, body.request_id = kind, id
    program.requests[id] = on_event
    write(program, body)
    return { cancel = function()
      if program.requests[id] then write(program, { kind = "cancel", request_id = id }) end
    end }
  end

  -- What `stream` and `compact` have in common.
  local function conversation_request(asked)
    local model, messages, checkpoint = asked.model or options.model, asked.messages, nil
    local shortened = asked.shortened
    if shortened then
      local made = shortened.checkpoint
      -- Only the model that made a checkpoint can read it.
      if made.provider == name and made.model == model and made.format == CHECKPOINT_FORMAT
          and #(made.artifact.items or {}) > 0 then
        messages, checkpoint = shortened.messages, made.artifact.items
      end
    end
    return { model = model, messages = each(messages, plain_message), checkpoint = checkpoint,
      tools = each(asked.tools, plain_tool), conversation = asked.conversation, options = asked.options }
  end

  function client:stream(asked, on_event)
    local body = conversation_request(asked)
    body.reasoning_effort, body.output_schema = asked.reasoning_effort, asked.output_schema
    return request("completion.request", body, on_event)
  end

  -- Only the whole answer: reply(text), or reply(nil, what went wrong).
  function client:ask(question, reply)
    local messages = { { role = "system", content = question.system } }
    table.move(question.messages, 1, #question.messages, 2, messages)
    return self:stream({ messages = messages }, function(event)
      if event.kind == "completed" then
        reply(event.text:match("^%s*(.-)%s*$"))
      elseif ENDINGS[event.kind] then
        reply(nil, event.message or event.kind)
      end
    end)
  end

  function client:compact(asked, on_event)
    local body = conversation_request(asked)
    return request("compaction.request", body, function(event)
      if event.kind == "completed" then
        event.checkpoint = { provider = name, model = body.model, format = CHECKPOINT_FORMAT,
          artifact = { items = event.checkpoint } }
      end
      on_event(event)
    end)
  end

  function client:models(reply)
    return request("models.list", {}, only_the_end(function(list, err)
      if err then return reply(nil, err) end
      -- One whose window nobody knows is left out rather than given an invented one.
      local names = {}
      listed = list.context_windows
      for _, model in ipairs(list.models) do
        listed[model] = client:context_window(model)
        if listed[model] then names[#names + 1] = model end
      end
      list.models = names
      reply(list)
    end))
  end

  -- How many tokens the model can read, if that is known, also of one that isn't in the list.
  function client:context_window(model)
    return listed[model] or CONTEXT_WINDOWS[model]
  end

  function client:limits(reply)
    return request("limits.read", {}, only_the_end(reply))
  end

  local function web(family, operation)
    return function(_, asked, reply)
      return request("web.request", { model = asked.model or options.model, conversation = asked.conversation,
        commands = { [family] = { operation(asked) } } }, only_the_end(reply))
    end
  end

  local function query(asked) return { q = asked.query, recency = asked.recency_days, domains = asked.domains } end
  client.web_search = web("search_query", query)
  client.web_image_search = web("image_query", query)
  client.web_open = web("open", function(asked) return { ref_id = asked.url, lineno = asked.line } end)
  client.web_click = web("click", function(asked) return { ref_id = asked.url, id = asked.link } end)
  client.web_find = web("find", function(asked) return { ref_id = asked.url, pattern = asked.pattern } end)
  client.web_screenshot = web("screenshot", function(asked) return { ref_id = asked.url, pageno = asked.page } end)

  function client:generate_image(asked, reply)
    return request("image.request", { prompt = asked.prompt, size = asked.size, quality = asked.quality,
      background = asked.background, model = asked.model, file = asked.file }, only_the_end(reply))
  end

  local function change_account(kind)
    return function()
      local program, err = connect()
      if program then
        write(program, { kind = kind })
      elseif options.on_account then
        options.on_account { state = "error", message = err }
      end
    end
  end
  client.sign_in, client.sign_out = change_account("sign_in"), change_account("sign_out")

  -- For who doesn't want to wait for the first request to see how the sign-in stands.
  function client:connect()
    local program, err = connect()
    return program and client, err
  end

  -- The program ends when it has read everything, and says so in `on_exit`.
  function client:close()
    return current and current.child:close()
  end

  -- Ends it at once, also when it doesn't read yet.
  function client:kill()
    return current and current.child:kill()
  end

  return client
end

return { start = start }
