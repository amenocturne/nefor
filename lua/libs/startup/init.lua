-- Startup policy shared by agent distributions, not an engine argument API.
local M = {}
local MODES = { safe = true, auto = true, yolo = true }

function M.parse(argv)
  local opts = { frontend = "tui", format = "text" }
  local i = 1
  local format_selected = false
  local function value(flag, description)
    local v = argv[i + 1]
    if type(v) ~= "string" or not v:find("%S") or v:sub(1, 2) == "--" then
      return nil, flag .. " requires " .. description
    end
    i = i + 2
    return v
  end
  while i <= #argv do
    local arg = argv[i]
    if arg == "--session" or arg == "--resume" then
      local v, err = value(arg, "a session id")
      if err then return nil, err end
      if opts.session_id and opts.session_id ~= v then return nil, "contradictory session selectors" end
      if v:find("[/\\]") or v == "." or v == ".." then return nil, "invalid session id" end
      opts.session_id = v
    elseif arg == "--prompt" then
      local v, err = value(arg, "a prompt")
      if err then return nil, err end
      opts.prompt = v
    elseif arg == "--frontend" then
      local v, err = value(arg, "tui or cli")
      if err then return nil, err end
      opts.frontend = v
      if opts.frontend ~= "tui" and opts.frontend ~= "cli" then return nil, "invalid frontend: " .. opts.frontend end
    elseif arg == "--format" then
      format_selected = true
      local v, err = value(arg, "text or json")
      if err then return nil, err end
      opts.format = v
      if opts.format ~= "text" and opts.format ~= "json" then return nil, "invalid format: " .. opts.format end
    elseif arg == "--mode" then
      local v, err = value(arg, "one of: safe, auto, yolo")
      if err then return nil, err end
      opts.mode = v
      if not MODES[opts.mode] then return nil, "invalid startup mode: " .. opts.mode end
    elseif arg == "--yolo" then
      opts.mode = "yolo"
      i = i + 1
    else
      return nil, "unknown startup arg: " .. tostring(arg)
    end
  end
  if opts.frontend == "cli" and not opts.prompt then return nil, "CLI requires a nonempty --prompt" end
  if opts.frontend ~= "cli" and format_selected then return nil, "--format is only supported by the cli frontend" end
  return opts
end

function M.apply_mode(options, loop)
  if options.mode ~= nil then loop.set_mode(options.mode) end
end
return M
