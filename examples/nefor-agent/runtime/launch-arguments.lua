-- The part of startup that must work before the package loader is available.
local M = {}

local takes_value = {
  ["--frontend"] = true, ["--prompt"] = true, ["--format"] = true,
  ["--session"] = true, ["--resume"] = true, ["--mode"] = true,
}

function M.wants_help(argv)
  -- Skip the wrapper prefix without validating it: help doesn't need a
  -- channel. Skip run option values too, so --prompt --help stays literal.
  local i = argv[1] == "--channel" and 3 or 1
  while i <= #argv do
    local arg = argv[i]
    if arg == "--help" then return true end
    i = i + (takes_value[arg] and 2 or 1)
  end
  return false
end

function M.split_wrapper_channel(argv)
  if argv[1] ~= "--channel" then return argv end
  local channel = argv[2]
  if not channel or channel == "" or channel:sub(1, 2) == "--" then
    return nil, nil, { code = "private_frontend", message = "Missing wrapper channel path" }
  end
  return { table.unpack(argv, 3) }, channel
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
