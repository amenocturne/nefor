-- The example's wrapper launch protocol and startup diagnostics.
local M = {}

M.value_flags = {
  ["--model"] = { requires = "[provider/]model", field = "model" },
  ["--effort"] = { requires = "low, medium, high or xhigh", field = "effort" },
  ["--resume"] = { requires = "a session id", field = "session_id" },
  ["--prompt"] = { requires = "a prompt", field = "prompt", allow_flag_like = true },
  ["--mode"] = { requires = "one of: safe, auto, yolo", field = "mode" },
}

function M.resolve_session(startup, list_recent)
  if startup.last then
    local latest = list_recent(1)[1]
    if not latest then return nil, { code = "no_session", message = "No saved conversation to resume" } end
    startup.session_id = latest.id
  elseif startup.picker then
    startup.popup = { variant = "session_picker", sessions = list_recent(), cursor = 1 }
  end
  return true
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
