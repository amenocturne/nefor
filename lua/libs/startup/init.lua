-- Startup policy shared by agent distributions, not an engine argument API.
local M = {}
local MODES = { safe = true, auto = true, yolo = true }

-- Static help: printed without opening a session or starting actors.
M.usage = [[
Usage: nefor run [OPTIONS]

  --frontend tui|cli    the terminal UI (default) or one headless turn
  --prompt TEXT         the first prompt (required by the CLI)
  --format text|json    the CLI's output format
  --resume ID           continue a saved session (also --session ID)
  --mode safe|auto|yolo the permission mode (--yolo is short for yolo)
  --prepare-packages    install the configured packages and exit
  --help                print this help
]]

local function invalid(message)
  -- Preserve Lua's CLI source prefix without throwing or requiring debug in other hosts.
  local location = debug and debug.getinfo(2, "Sl")
  return { code = "invalid_startup_arguments", message = message, location = location }
end

function M.parse(argv)
  local opts = { frontend = "tui", format = "text" }
  local i = 1
  local format_selected = false
  local function value(flag, description)
    local v = argv[i + 1]
    if type(v) ~= "string" or not v:find("%S") or v:sub(1, 2) == "--" then
      return nil, invalid(flag .. " requires " .. description)
    end
    i = i + 2
    return v
  end
  while i <= #argv do
    local arg = argv[i]
    if arg == "--help" then return { help = true } end
    if arg == "--session" or arg == "--resume" then
      local v, err = value(arg, "a session id")
      if err then return nil, err end
      if opts.session_id and opts.session_id ~= v then return nil, invalid("contradictory session selectors") end
      if v:find("[/\\]") or v == "." or v == ".." then return nil, invalid("invalid session id") end
      opts.session_id = v
    elseif arg == "--prompt" then
      local v, err = value(arg, "a prompt")
      if err then return nil, err end
      opts.prompt = v
    elseif arg == "--frontend" then
      local v, err = value(arg, "tui or cli")
      if err then return nil, err end
      opts.frontend = v
      if opts.frontend ~= "tui" and opts.frontend ~= "cli" then return nil, invalid("invalid frontend: " .. opts.frontend) end
    elseif arg == "--format" then
      format_selected = true
      local v, err = value(arg, "text or json")
      if err then return nil, err end
      opts.format = v
      if opts.format ~= "text" and opts.format ~= "json" then return nil, invalid("invalid format: " .. opts.format) end
    elseif arg == "--mode" then
      local v, err = value(arg, "one of: safe, auto, yolo")
      if err then return nil, err end
      opts.mode = v
      if not MODES[opts.mode] then return nil, invalid("invalid startup mode: " .. opts.mode) end
    elseif arg == "--yolo" then
      opts.mode = "yolo"
      i = i + 1
    else
      return nil, invalid("unknown startup arg: " .. tostring(arg))
    end
  end
  if opts.frontend == "cli" and not opts.prompt then return nil, invalid("CLI requires a nonempty --prompt") end
  if opts.frontend ~= "cli" and format_selected then return nil, invalid("--format is only supported by the cli frontend") end
  return opts
end

function M.apply_mode(options, loop)
  if options.mode ~= nil then loop.set_mode(options.mode) end
end
return M
