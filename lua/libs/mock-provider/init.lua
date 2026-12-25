-- A provider for tests and demos: a client like that of plugins/openai, whose answers come
-- from a function instead of a model. It starts no program.
--
--   local mock = require("libs.mock-provider")
--   local model = mock.start {
--     respond = function(request)
--       return mock.text("You said " .. request.messages[#request.messages].content)
--     end,
--   }
--
-- What uses a model can take this one instead. Where even that is too much, a table with a
-- `stream` or an `ask` of its own does as well.
--
-- `respond` gets what `stream` was given, and:
--
--   system      the text of all system messages, or nil
--   messages    the same messages, where the result of a tool also has its `name`
--
-- It returns one of the answers below. It may take its time with `mock.sleep`. When it
-- raises, the request fails with that error, so a mistake in it is seen where the answer
-- would have been.

local M = {}

-- === Answers ===
--
-- `opts` of each: `delay_ms`, how long to wait before the answer begins, and `tokens`, how
-- many of them the context has with it.

-- A text, which comes in pieces. `opts.reasoning`, a text or a list of pieces, comes before
-- it. `opts.hold()` is called after the first piece, and the rest waits until it returns.
-- `opts.broken_off` is what an attempt before had said when it broke off; the next one comes
-- `opts.retry_ms` later.
function M.text(text, opts)
  assert(type(text) == "string", "mock.text: text must be a string")
  opts = opts or {}
  local reasoning = opts.reasoning
  return { text = text, reasoning = type(reasoning) == "string" and { reasoning } or reasoning,
    hold = opts.hold, broken_off = opts.broken_off, retry_ms = opts.retry_ms,
    delay_ms = opts.delay_ms, tokens = opts.tokens }
end

-- One tool call: `mock.tool_call("read_file", { path = "README.md" })`.
function M.tool_call(name, arguments, opts)
  return M.tool_calls({ { name = name, arguments = arguments } }, opts)
end

-- Several: `{ { name, arguments, id }, … }`. One without an `id` gets one. `opts.text` is
-- said with them.
function M.tool_calls(calls, opts)
  assert(type(calls) == "table" and #calls > 0, "mock.tool_calls: at least one call is required")
  for i, call in ipairs(calls) do
    assert(type(call.name) == "string" and call.name ~= "", "mock.tool_calls: call " .. i .. " needs a name")
  end
  opts = opts or {}
  return { text = opts.text or "", tool_calls = calls, delay_ms = opts.delay_ms, tokens = opts.tokens }
end

-- The request fails. With `tokens`, it does so after the model has answered. With `passing`, the
-- same request can go well later.
function M.error(message, opts)
  assert(type(message) == "string", "mock.error: message must be a string")
  opts = opts or {}
  return { failure = message, passing = opts.passing, delay_ms = opts.delay_ms, tokens = opts.tokens }
end

-- The program that a real client has would end with this code, in the middle of everything.
function M.exit(code)
  return { exit = code }
end

-- What `compact` returns: a checkpoint with this in it.
function M.checkpoint(artifact)
  return { artifact = artifact }
end

-- For `respond`, `compact` and `hold`: goes on after that time. The others go on meanwhile.
function M.sleep(ms)
  local waiting = coroutine.running()
  nefor.process.after(ms, function() assert(coroutine.resume(waiting)) end)
  coroutine.yield()
end

-- === The client ===

-- Text is cut between characters, never inside of one.
local function pieces(text, size)
  local cut, first = {}, 1
  while first <= #text do
    local after = utf8.offset(text, size + 1, first) or #text + 1
    cut[#cut + 1], first = text:sub(first, after - 1), after
  end
  return cut
end

local function as_seen(asked, model)
  local request = {}
  for key, value in pairs(asked) do request[key] = value end
  local system, messages = {}, {}
  for i, message in ipairs(asked.messages) do
    messages[i] = { role = message.role, content = message.content, name = message.name or message.tool_name,
      tool_calls = message.tool_calls, tool_call_id = message.tool_call_id, provider_context = message.provider_context }
    if message.role == "system" then system[#system + 1] = message.content end
  end
  request.model = asked.model or model
  request.messages, request.system = messages, system[1] and table.concat(system, "\n\n")
  request.tools = asked.tools or {}
  return request
end

-- `options`:
--
--   respond(request)     as above
--   model                "mock-model" if not given
--   models               the names it lists; only `model` if not given
--   context_windows      tokens, by the name of the model
--   compact(request)     returns `mock.checkpoint` or `mock.error`. Without it the client has
--                        no `compact`
--   chunk_codepoints     how long a piece of a text is
--   pace_ms              how long to wait between two pieces
--   duration_ms          how long it says an answer took
--   starts_in_ms         when it is ready. `false` for never
--   name                 kept with its checkpoints
--   on_ready(), on_exit(code)
--                        as for a client with a program
function M.start(options)
  local model = options.model or "mock-model"
  local duration_ms = options.duration_ms or 250
  local running = {} -- by request: its `on_event`
  local calls = 0
  local client = {}

  local function later(act) nefor.process.after(0, act) end

  local function ended(code)
    local requests = running
    running = {}
    for _, on_event in pairs(requests) do on_event { kind = "lost", message = "the mock exited with " .. code } end
    if options.on_exit then options.on_exit(code) end
  end

  -- Runs `answer(say, request)`, which can take its time, and returns what ends the request.
  local function run(asked, on_event, answer)
    local request = as_seen(asked, model)
    local function open() return running[request] ~= nil end
    local function say(event)
      if open() then on_event(event) end
      return open()
    end
    local function finish(event)
      if not open() then return end
      running[request] = nil
      on_event(event)
    end
    running[request] = on_event
    later(coroutine.wrap(function()
      local ok, last = pcall(answer, say, request)
      if not ok then last = { kind = "failed", message = "mock-provider: " .. tostring(last) } end
      if last then finish(last) end
    end))
    return { cancel = function() finish { kind = "cancelled" } end }
  end

  -- What `respond` or `compact` says, once its `delay_ms` is over.
  local function asked_for(behaviour, request)
    local answer = behaviour(request)
    assert(type(answer) == "table", "the answer is no table; use mock.text and the others")
    if answer.exit then return ended(answer.exit) end
    if answer.delay_ms then M.sleep(answer.delay_ms) end
    return answer
  end

  local function stream(say, kind, texts, hold)
    for i, text in ipairs(texts) do
      if not say { kind = kind, text = text } then return end
      if i == 1 and hold then hold() end
      if i < #texts and (options.pace_ms or 0) > 0 then M.sleep(options.pace_ms) end
    end
  end

  local function break_off(say, answer)
    local delay_ms = answer.retry_ms or 0
    say { kind = "text_delta", text = answer.broken_off }
    say { kind = "retry", attempt = 1, delay_ms = delay_ms, message = "the mock broke off", failure_message = "the mock broke off" }
    M.sleep(delay_ms)
  end

  local function measured(answer, request, event)
    event.model, event.duration_ms = request.model, duration_ms
    event.latest_response_usage = answer.tokens
      and { kind = "completed_response", total_tokens = answer.tokens } or nil
    return event
  end

  local function used(answer, request)
    return measured(answer, request, { kind = "usage",
      usage = { prompt_tokens = 0, completion_tokens = #(answer.text or "") } })
  end

  function client:stream(asked, on_event)
    return run(asked, on_event, function(say, request)
      local answer = asked_for(options.respond, request)
      if not answer then return end
      if answer.failure then
        if answer.tokens then say(used(answer, request)) end
        return { kind = "failed", message = answer.failure, passing = answer.passing }
      end
      if answer.broken_off then break_off(say, answer) end
      if answer.reasoning then stream(say, "reasoning_delta", answer.reasoning) end
      if not answer.tool_calls then
        stream(say, "text_delta", pieces(answer.text, options.chunk_codepoints or 16), answer.hold)
      end
      say(used(answer, request))
      for _, call in ipairs(answer.tool_calls or {}) do
        calls = calls + 1
        say { kind = "tool_call", id = call.id or ("call_mock_%s_%d"):format(call.name:gsub("[^%w_]", "_"), calls),
          name = call.name, arguments = call.arguments or {} }
      end
      return measured(answer, request, { kind = "completed", text = answer.text,
        reasoning = answer.reasoning and table.concat(answer.reasoning),
        finish_reason = answer.tool_calls and "tool_calls" or "stop" })
    end)
  end

  -- Only the whole answer: reply(text), or reply(nil, what went wrong).
  function client:ask(question, reply)
    local messages = { { role = "system", content = question.system } }
    table.move(question.messages, 1, #question.messages, 2, messages)
    return self:stream({ messages = messages }, function(event)
      if event.kind == "completed" then
        reply(event.text)
      elseif event.kind == "failed" or event.kind == "cancelled" or event.kind == "lost" then
        reply(nil, event.message or event.kind)
      end
    end)
  end

  if options.compact then
    function client:compact(asked, on_event)
      return run(asked, on_event, function(_, request)
        local answer = asked_for(options.compact, request)
        if not answer then return end
        if answer.failure then return { kind = "failed", message = answer.failure } end
        return { kind = "completed", checkpoint = { provider = options.name or "mock", model = request.model,
          format = "mock.v1", artifact = answer.artifact } }
      end)
    end
  end

  function client:models(reply)
    later(function() reply { models = options.models or { model }, context_windows = options.context_windows } end)
  end

  function client:connect()
    if options.on_ready and options.starts_in_ms ~= false then
      nefor.process.after(options.starts_in_ms or 0, options.on_ready)
    end
    return self
  end

  function client:close()
    later(function() ended(0) end)
    return true
  end
  client.kill = client.close

  return client
end

return M
