-- Models of any service that speaks OpenAI's chat completions: Ollama, OpenRouter, Groq,
-- OpenAI itself.
--
--   local model = require("openai").start { base_url = "http://localhost:11434/v1", model = "gemma3" }
--
--   model:ask({ system = "Be kind.", messages = messages }, function(answer, err) ... end)
--
--   local running = model:stream({ messages = messages, tools = tools }, function(event)
--     if event.kind == "text_delta" then io.write(event.text) end
--   end)
--   running:cancel()
--
-- The rest is done here: a program (src/) that does the HTTP, streams and retries; its
-- messages, and which of them belongs to which request; and starting it again when it died.
--
-- To test what uses it, put a table with the same functions in its place.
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
--   additions          fields for the service that nothing here knows
--
-- and calls `on_event` with these events, by their `kind`:
--
--   text_delta, reasoning_delta    { text }
--   reasoning_end    { text, duration_ms }
--   retry            { message, delay_ms, attempt, … }: it broke off, and is tried again
--   usage            { usage, completion_id, model }, also after a cancel, if it is known
--   tool_call        { id, name, arguments }: what the model wants done
--
-- and then with exactly one of these, which is the last:
--
--   completed        { text, reasoning, finish_reason, model, provider_context, … }
--   failed           { message, code }
--   cancelled        after `cancel`, unless the answer came first
--   lost             { message }: the program died, and nobody knows what the service did

local _, filename = ...
local root = filename:match("^(.*)plugins/openai/lua/openai/init%.lua$")
local json = nefor.json

local ENDINGS = { completed = true, failed = true, cancelled = true, lost = true }

local default_retry = {
  max_attempts = 2,
  max_rounds = 1,
  backoff_multiplier = 2,
  initial_delay_ms = 500,
  max_delay_ms = 500,
  round_cooldown_ms = 0,
  jitter_bps = 0,
  response_headers_timeout_ms = 120000,
}

local function command(options)
  local profile = os.getenv("NEFOR_DEV_DIR") and "debug" or "release"
  local argv = {
    options.program or root .. "target/" .. profile .. "/openai-provider",
    -- The program appends /v1/chat/completions itself.
    "--base-url", (options.base_url:gsub("/+$", ""):gsub("/v1$", "")),
    "--retry-policy", json.encode(options.retry or default_retry),
    "--api-key=", -- otherwise the program inherits a key from the environment
  }
  if options.name then table.move({ "--name", options.name }, 1, 2, #argv + 1, argv) end
  return table.move(options.arguments or {}, 1, #(options.arguments or {}), #argv + 1, argv)
end

-- The service takes the arguments of a call as JSON text. Nil when they are no object.
local function native_call(call)
  local arguments = call.arguments
  if type(arguments) == "string" then arguments = json.decode(arguments) end
  if type(arguments) ~= "table" or json.is_array(arguments) then return nil end
  return { id = call.id, type = "function",
    ["function"] = { name = call.name, arguments = json.encode(arguments) } }
end

local function native_message(message)
  local calls
  for index, call in ipairs(message.tool_calls or {}) do
    calls = calls or {}
    calls[index] = native_call(call)
    if not calls[index] then
      return nil, ("The arguments recorded for tool call `%s` are not a JSON object"):format(call.id)
    end
  end
  return { role = message.role, content = message.content, tool_calls = calls,
    tool_call_id = message.tool_call_id, provider_context = message.provider_context }
end

local function native_request(request, default_model)
  local messages, tools = json.mark_array({}), json.mark_array({})
  for index, message in ipairs(request.messages) do
    local problem
    messages[index], problem = native_message(message)
    if problem then return nil, problem end
  end
  for index, tool in ipairs(request.tools or {}) do
    tools[index] = { name = tool.name, description = tool.description, parameters = tool.parameters }
  end
  return { kind = "completion.request", model = request.model or default_model, messages = messages,
    tools = tools, reasoning_effort = request.reasoning_effort, output_schema = request.output_schema,
    request_additions = request.additions }
end

-- What the program wrote. `program` is its state, as `connect` makes it.
local function receive(program, line, on_ready)
  local body = json.decode(line)
  if type(body) ~= "table" then return end
  if body.ready then
    if on_ready then on_ready() end
    return
  end
  local kind = body.kind:match("%.(%w+%.[%w_]+)$")
  if kind == "completion.event" then
    local on_event = program.streams[body.request_id]
    if not on_event then return end
    body.kind = body.event == "error" and "failed" or body.event
    if ENDINGS[body.kind] then program.streams[body.request_id] = nil end
    body.event, body.request_id = nil, nil
    on_event(body)
  elseif kind == "models.listed" then
    table.remove(program.lists, 1)(body)
  elseif kind == "models.list_failed" then
    table.remove(program.lists, 1)(nil, { code = body.code, message = body.message })
  end
end

-- `options`:
--
--   base_url     where the service is
--   model        for requests that name none
--   key          what the service knows you by, if it wants one
--   retry        when to try again (the example agent explains them in config/providers.lua)
--   name         kept with what a model returns of its thinking: only a client with the same
--                name gives it back to the model
--   program      where the program is, if not in this checkout's target folder
--   arguments    more arguments for the program
--   on_ready()   the program has started
--   on_stderr(line), on_exit(code)
--
-- The program starts with the first request, and again with the next one after it died.
local function start(options)
  local current -- the program that takes requests, if one runs
  local number = 0
  local client = {}

  local function lost(program, message)
    -- Whoever hears of it can ask again at once, and gets a new program.
    if current == program then current = nil end
    local streams, lists = program.streams, program.lists
    program.streams, program.lists = {}, {}
    for _, on_event in pairs(streams) do on_event { kind = "lost", message = message } end
    for _, reply in ipairs(lists) do reply(nil, { message = message }) end
  end

  local function write(program, body)
    body.kind = (options.name or "openai") .. "." .. body.kind
    local ok, err = program.child:write(assert(json.encode { from = "openai", body = body }))
    if not ok then lost(program, err.message) end
  end

  local function connect()
    if current then return current end
    local program = {
      streams = {}, -- the `on_event` of each request, by its ID
      lists = {},   -- who waits for the list of models; the program answers one after the other
      last_words = "",
    }
    local child, err = nefor.spawn {
      command = command(options),
      on_stdout = function(line) receive(program, line, options.on_ready) end,
      on_stderr = function(line)
        program.last_words = line
        if options.on_stderr then options.on_stderr(line) end
      end,
      on_exit = function(code)
        lost(program, ("openai-provider exited with %d. %s"):format(code, program.last_words))
        if options.on_exit then options.on_exit(code) end
      end,
    }
    if not child then return nil, err end
    program.child, current = child, program
    if options.key then write(program, { kind = "auth.set", token = options.key }) end
    return program
  end

  function client:stream(request, on_event)
    local body, problem = native_request(request, options.model)
    if not body then
      on_event { kind = "failed", code = "invalid_request", message = problem }
      return { cancel = function() end }
    end
    local program, err = connect()
    if not program then
      on_event { kind = "lost", message = err }
      return { cancel = function() end }
    end
    number = number + 1
    body.request_id = tostring(number)
    program.streams[body.request_id] = on_event
    write(program, body)
    return { cancel = function()
      if program.streams[body.request_id] then
        write(program, { kind = "completion.cancel", request_id = body.request_id })
      end
    end }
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

  -- reply { models = names, context_windows = tokens by name, model_capabilities = by name },
  -- or reply(nil, { code, message }). The code is "unauthorized" when the key is wrong.
  function client:models(reply)
    local program, err = connect()
    if not program then return reply(nil, { message = err }) end
    table.insert(program.lists, reply)
    write(program, { kind = "models.list_requested" })
  end

  -- For who doesn't want to wait for the first request to see whether the program starts.
  function client:connect()
    local program, err = connect()
    return program and client, err
  end

  -- The program ends when it has read everything, and says so in `on_exit`.
  function client:close()
    return current and current.child:close()
  end

  return client
end

return { start = start }
