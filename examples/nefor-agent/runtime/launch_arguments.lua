-- What the nefor program was asked for, and the only place where the start gives up.
--
-- A person writes `nefor resume --model chatgpt/gpt-5.6-sol`. The program starts an
-- engine with this config and passes on what it needs, in a form of its own:
--
--   --channel <socket>      where the terminal is, or the program that shows `exec`
--   --exec                  no terminal
--   --resume <id>, --last, --picker    which saved session
--   --prompt, --mode, --model, --effort
--
-- For another session it stops this engine and starts a new one.
local M = {}

-- The arguments with a value: what is said when it is missing, and where it goes.
M.value_flags = {
  ["--model"] = { requires = "[provider/]model", field = "model" },
  ["--effort"] = { requires = "none, low, medium, high or xhigh", field = "effort" },
  ["--resume"] = { requires = "a session id", field = "session_id" },
  ["--prompt"] = { requires = "a prompt", field = "prompt", allow_flag_like = true },
  ["--mode"] = { requires = "one of: safe, auto, yolo", field = "mode" },
}

local function problem(message) return nil, { code = "private_frontend", message = message } end

-- The arguments without the channel, the channel, and an error. This works before any
-- library is there.
function M.split(argv)
  if argv[1] ~= "--channel" then return argv end
  local channel = argv[2]
  if not channel or channel == "" or channel:sub(1, 2) == "--" then
    return nil, nil, { code = "private_frontend", message = "Missing wrapper channel path" }
  end
  return { table.unpack(argv, 3) }, channel
end

-- Read the rest: { frontend = "tui" or "exec", channel, prompt, mode, provider, model,
-- effort, session_id, last, picker, request_id }.
function M.read(argv, channel)
  local launch, err = require("libs.startup").parse(argv, M.value_flags)
  if not launch then return nil, err end
  launch.channel = channel
  if launch.frontend == "tui" then
    if not channel then return problem("The TUI frontend runs only through the nefor program's channel") end
    -- Set when the person chose this session in the chat.
    launch.request_id = os.getenv("NEFOR_PRIVATE_SESSION_REQUEST_ID")
    if launch.request_id == "" then return problem("Invalid wrapper session request ID") end
  end
  return launch
end

-- Which session `--last` means, or the popup to choose one (`launch.popup`). `saved_sessions`
-- are those a person can choose from (frontend/chat/session_picker.lua).
function M.choose_session(launch, saved_sessions)
  if launch.last then
    local latest = saved_sessions.list_recent(1)[1]
    if not latest then return nil, { code = "no_session", message = "No saved conversation to resume" } end
    launch.session_id = latest.id
  elseif launch.picker then
    launch.popup = saved_sessions.picker()
  end
  return launch
end

-- Say why nefor doesn't start, and stop. There is no chat yet to say it in.
function M.stop(err, status)
  local message = err.message
  if err.code ~= "invalid_startup_arguments" then
    message = err.code .. ": " .. message
  elseif err.location then
    message = ("%s:%d: %s"):format(err.location.short_src, err.location.currentline, message)
  end
  io.stderr:write("nefor: " .. message .. "\n")
  io.stderr:flush()
  nefor.engine.exit(status or 2)
end

return M
