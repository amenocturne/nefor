-- Leave the config uninstalled so this fixture fails if `--help` tries to load packages.
local function check(argv, expect_startup)
  local config = "../examples/nefor-agent"
  local stdout, flushed, status = "", false, nil
  local exited, started = {}, {}
  local function unexpected(name)
    error("help touched startup: " .. tostring(name), 2)
  end
  local env
  env = setmetatable({
    table = table, os = { getenv = function() return nil end },
    NEFOR_CONFIG_DIR = config,
    nefor = setmetatable({ runtime = { argv = argv },
      engine = setmetatable({ release_version = "0.4.0", exit = function(code) status = code; error(exited) end },
        { __index = function(_, k) unexpected("engine." .. k) end }),
    }, { __index = function(_, k) unexpected(k) end }),
    dofile = function(path)
      if expect_startup and path == config .. "/runtime/bootstrap.lua" then error(started) end
      if path ~= config .. "/runtime/usage.lua" and path ~= config .. "/runtime/launch-arguments.lua" then
        unexpected(path)
      end
      return assert(loadfile(path, "t", env))()
    end,
    io = { stdout = {
      write = function(_, text) stdout = stdout .. text end,
      flush = function() flushed = true end,
    } },
  }, { __index = function(_, k) unexpected(k) end })
  local ok, err = pcall(assert(loadfile(config .. "/init.lua", "t", env)))
  if expect_startup then
    assert(not ok and err == started and stdout == "", "a flag value must not print help: " .. tostring(err))
    return
  end
  assert(not ok and err == exited, err)
  assert(status == 0 and flushed, "help must flush stdout and exit successfully")
  assert(stdout:match("^Usage: nefor run") and stdout:find("--prepare-packages", 1, true), stdout)
end

check({ "--help" })
check({ "--frontend", "cli", "--help" })
check({ "--channel", "/tmp/private.sock", "--help" })
check({ "--channel", "/tmp/private.sock", "--prompt", "--help", "--help" })
check({ "--channel", "/tmp/private.sock", "--prompt", "--help" }, true)
check({ "--frontend", "--help" }, true)
