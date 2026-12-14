-- The example's wrapper launch protocol and startup diagnostics.
local M = {}

M.value_flags = {
  ["--session"] = { requires = "a session id", field = "session_id" },
  ["--resume"] = { requires = "a session id", field = "session_id" },
  ["--prompt"] = { requires = "a prompt", field = "prompt", allow_flag_like = true },
  ["--frontend"] = { requires = "tui or cli", field = "frontend" },
  ["--format"] = { requires = "text or json", field = "format" },
  ["--mode"] = { requires = "one of: safe, auto, yolo", field = "mode" },
}

function M.wants_help(argv)
  -- Skip the wrapper prefix without validating it: help doesn't need a
  -- channel. Skip run option values too, so --prompt --help stays literal.
  local i = argv[1] == "--channel" and 3 or 1
  while i <= #argv do
    local arg = argv[i]
    if arg == "--help" then return true end
    i = i + (M.value_flags[arg] and 2 or 1)
  end
  return false
end

function M.unpack(argv)
  local channel
  if argv[1] == "--channel" then
    channel = argv[2]
    if not channel or channel == "" or channel:sub(1, 2) == "--" then
      return nil, { code = "private_frontend", message = "Missing wrapper channel path" }
    end
    argv = { table.unpack(argv, 3) }
  end
  return {
    argv = argv,
    channel = channel,
    prepare_packages = #argv == 1 and argv[1] == "--prepare-packages",
  }
end

-- A TUI session switch starts the config again with the request that asked for it.
function M.replacement_request_id(frontend, channel)
  if frontend ~= "tui" then return nil end
  if not channel then
    return nil, { code = "private_frontend", message = "The TUI frontend runs only through the nefor program's channel" }
  end
  local request_id = os.getenv("NEFOR_PRIVATE_SESSION_REQUEST_ID")
  if not require("libs.sessions.replay").optional_id(request_id) then
    return nil, { code = "private_frontend", message = "Invalid wrapper session request ID" }
  end
  return request_id
end

function M.format_error(err)
  local message = err.message
  if err.code ~= "invalid_startup_arguments" then
    message = err.code .. ": " .. message
  elseif err.location then
    message = ("%s:%d: %s"):format(err.location.short_src, err.location.currentline, message)
  end
  return "nefor: " .. message .. "\n"
end

-- Before the frontend exists, startup diagnostics go straight to stderr.
function M.stop_startup(err, status)
  io.stderr:write(M.format_error(err))
  io.stderr:flush()
  nefor.engine.exit(status or 2)
end

return M
