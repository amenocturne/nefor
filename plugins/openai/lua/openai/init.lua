local _, filename = ...
local root = filename:match("^(.*)plugins/openai/lua/openai/init%.lua$")
local profile = os.getenv("NEFOR_DEV_DIR") and "debug" or "release"
local program = root .. "target/" .. profile .. "/openai-provider"
local json = nefor.json

local retry_policy = json.encode {
  max_attempts = 2,
  max_rounds = 1,
  backoff_multiplier = 2,
  initial_delay_ms = 500,
  max_delay_ms = 500,
  round_cooldown_ms = 0,
  jitter_bps = 0,
  response_headers_timeout_ms = 120000,
}

local function command(base_url)
  -- The program appends /v1/chat/completions itself.
  local host = base_url:gsub("/+$", ""):gsub("/v1$", "")
  return {
    program, "--name", "openai",
    "--base-url", host,
    "--api-key=", -- otherwise the program inherits a key from the environment
    "--retry-policy", retry_policy,
  }
end

local function request(id, model, question)
  local messages = { { role = "system", content = question.system } }
  table.move(question.messages, 1, #question.messages, 2, messages)
  return json.encode {
    from = "openai",
    body = {
      kind = "openai.completion.request",
      request_id = id,
      model = model,
      messages = messages,
    },
  }
end

local function receive(waiting, line)
  local body = json.decode(line)
  if type(body) ~= "table" or body.kind ~= "openai.completion.event" then return end
  local reply = waiting[body.request_id]
  if not reply then return end

  if body.event == "completed" then
    waiting[body.request_id] = nil
    reply(body.text:match("^%s*(.-)%s*$"), nil)
  elseif body.event == "error" then
    waiting[body.request_id] = nil
    reply(nil, body.message)
  end
end

local function start(options)
  local current
  local number = 0

  local function lost(process, message)
    if current ~= process then return end
    -- An error callback can ask again before the others have run.
    current = nil
    for id, reply in pairs(process.waiting) do
      process.waiting[id] = nil
      reply(nil, message)
    end
  end

  local function connect()
    if current then return current end
    local process = { waiting = {}, complaint = "" } -- its last words, in case it dies
    local child, err = nefor.spawn {
      command = command(options.base_url),
      on_stdout = function(line) receive(process.waiting, line) end,
      on_stderr = function(line) process.complaint = line end,
      on_exit = function(code)
        lost(process, ("openai-provider exited with %d. %s"):format(code, process.complaint))
      end,
    }
    if not child then return nil, err end
    process.child = child
    current = process
    return process
  end

  local function ask(_, question, reply)
    number = number + 1
    local id = tostring(number)
    local line, invalid = request(id, options.model, question)
    if not line then return reply(nil, invalid) end
    local process, err = connect()
    if not process then return reply(nil, err) end
    process.waiting[id] = reply
    local sent, refused = process.child:write(line)
    if not sent then lost(process, refused.message) end
  end

  return { ask = ask }
end

return { start = start }
