-- Run the real init with an uninstalled config. If it touches even package
-- setup (let alone the loader or a subprocess), the fixture fails offline.
local function check(argv)
  local config = "../examples/nefor-agent"
  local stdout, flushed, status = "", false, nil
  local exited = {}
  local function unexpected(name)
    error("help touched startup: " .. tostring(name), 2)
  end
  local env = setmetatable({
    NEFOR_CONFIG_DIR = config,
    nefor = setmetatable({ runtime = { argv = argv },
      engine = setmetatable({ exit = function(code) status = code; error(exited) end },
        { __index = function(_, k) unexpected("engine." .. k) end }),
    }, { __index = function(_, k) unexpected(k) end }),
    ipairs = ipairs,
    dofile = function(path)
      if path ~= config .. "/config/usage.lua" then unexpected(path) end
      return dofile(path)
    end,
    io = { stdout = {
      write = function(_, text) stdout = stdout .. text end,
      flush = function() flushed = true end,
    } },
  }, { __index = function(_, k) unexpected(k) end })
  local ok, err = pcall(assert(loadfile(config .. "/init.lua", "t", env)))
  assert(not ok and err == exited, err)
  assert(status == 0 and flushed, "help must flush stdout and exit successfully")
  assert(stdout:match("^Usage: nefor run") and stdout:find("--prepare-packages", 1, true), stdout)
end

check({ "--help" })
check({ "--frontend", "cli", "--help" })
