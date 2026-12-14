-- Startup policy shared by agent distributions, not an engine argument API.
local M = {}
local MODES = { safe = true, auto = true, yolo = true }

local function invalid(message)
  -- Preserve Lua's CLI source prefix without throwing or requiring debug in other hosts.
  local location = debug and debug.getinfo(2, "Sl")
  return { code = "invalid_startup_arguments", message = message, location = location }
end

M.value_flags = {
  ["--session"] = { requires = "a session id", field = "session_id" },
  ["--resume"] = { requires = "a session id", field = "session_id" },
  ["--prompt"] = { requires = "a prompt", field = "prompt", allow_flag_like = true },
  ["--frontend"] = { requires = "tui or cli", field = "frontend" },
  ["--format"] = { requires = "text or json", field = "format" },
  ["--mode"] = { requires = "one of: safe, auto, yolo", field = "mode" },
}

function M.parse(argv, value_flags)
  value_flags = value_flags or M.value_flags
  local opts = { frontend = "tui", format = "text" }
  local i = 1
  local format_selected = false
  while i <= #argv do
    local arg = argv[i]
    local spec = value_flags[arg]
    if arg == "--help" then return { help = true } end
    if spec then
      local v = argv[i + 1]
      if type(v) ~= "string" or not v:find("%S") or (not spec.allow_flag_like and v:sub(1, 2) == "--") then
        return nil, invalid(arg .. " requires " .. spec.requires)
      end
      if spec.field == "session_id" then
        if opts.session_id and opts.session_id ~= v then return nil, invalid("contradictory session selectors") end
        if v:find("[/\\]") or v == "." or v == ".." then return nil, invalid("invalid session id") end
      elseif spec.field == "frontend" then
        if v ~= "tui" and v ~= "cli" then return nil, invalid("invalid frontend: " .. v) end
      elseif spec.field == "format" then
        format_selected = true
        if v ~= "text" and v ~= "json" then return nil, invalid("invalid format: " .. v) end
      elseif spec.field == "mode" and not MODES[v] then
        return nil, invalid("invalid startup mode: " .. v)
      end
      opts[spec.field] = v
      i = i + 2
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
