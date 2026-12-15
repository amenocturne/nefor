-- Startup policy shared by agent distributions, not an engine argument API.
local M = {}
local MODES = { safe = true, auto = true, yolo = true }

local function invalid(message)
  -- Preserve Lua's CLI source prefix without throwing or requiring debug in other hosts.
  local location = debug and debug.getinfo(2, "Sl")
  return { code = "invalid_startup_arguments", message = message, location = location }
end

function M.parse(argv, value_flags)
  local opts = { frontend = "tui" }
  local i = 1
  local efforts = { low = true, medium = true, high = true, xhigh = true }
  while i <= #argv do
    local arg = argv[i]
    local spec = value_flags[arg]
    if spec then
      local v = argv[i + 1]
      if type(v) ~= "string" or not v:find("%S") or (not spec.allow_flag_like and v:sub(1, 2) == "--") then
        return nil, invalid(arg .. " requires " .. spec.requires)
      end
      if spec.field == "session_id" then
        if opts.session_id or opts.last or opts.picker then return nil, invalid("contradictory session selectors") end
        if v:find("[/\\]") or v == "." or v == ".." then return nil, invalid("invalid session id") end
      elseif spec.field == "effort" and not efforts[v] then
        return nil, invalid("invalid reasoning effort: " .. v)
      elseif spec.field == "model" and v:find("/") then
        opts.provider, v = v:match("^([^/%s]+)/(%S+)$")
        if not v then return nil, invalid("--model requires [provider/]model") end
      elseif spec.field == "mode" and not MODES[v] then
        return nil, invalid("invalid startup mode: " .. v)
      end
      opts[spec.field] = v
      i = i + 2
    elseif arg == "--exec" then
      opts.frontend = "exec"
      i = i + 1
    elseif arg == "--last" or arg == "--picker" then
      if opts.session_id or opts.last or opts.picker then return nil, invalid("contradictory session selectors") end
      opts[arg:sub(3)] = true
      i = i + 1
    else
      return nil, invalid("unknown startup arg: " .. tostring(arg))
    end
  end
  if opts.frontend == "exec" then
    if opts.prompt or opts.picker then return nil, invalid("exec takes input over the private channel") end
    if opts.mode == "safe" then return nil, invalid("safe needs manual approvals; use auto or yolo") end
    opts.mode = opts.mode or "auto"
  else
    opts.mode = opts.mode or "safe"
  end
  return opts
end

function M.apply_mode(options, loop)
  if options.mode ~= nil then loop.set_mode(options.mode) end
end
return M
