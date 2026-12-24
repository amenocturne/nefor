-- What the programs write on the side: warnings, and what goes wrong. It goes to a file and
-- never to the terminal, except the last of it when a program stops.
local M = {}

local KEPT = 5 -- lines of each program, for `why`

function M.open(folder)
  nefor.fs.mkdir_p(folder)
  local file, err = io.open(folder .. "/programs.log", "a")
  if not file then return nil, { code = "program_log", message = err } end
  file:setvbuf("line")
  local last = {} -- the last lines, by program

  return {
    write = function(name, line)
      file:write(name, ": ", line, "\n")
      local lines = last[name] or {}
      last[name] = lines
      lines[#lines + 1] = line:gsub("\27%[[%d;]*m", ""):gsub("%c", " ") -- without its colors
      if #lines > KEPT then table.remove(lines, 1) end
    end,
    -- What to tell the person when a program has stopped.
    why = function(name, code)
      local reason = ("%s stopped with exit code %d"):format(name, code)
      if not last[name] then return reason end
      return reason .. ". The last it wrote:\n  " .. table.concat(last[name], "\n  ")
    end,
  }
end

return M
