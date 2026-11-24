-- Exercise the shipped init, but never install packages, load config.local,
-- or give the broker an executable path for any actor.
local root = assert(os.getenv("NEFOR_DEV_DIR"))
local fixture = assert(os.getenv("NEFOR_STARTUP_FIXTURE"))
NEFOR_CONFIG_DIR = root .. "/examples/nefor-agent"
package.preload.config = function()
  if fixture == "bad-config" then error("fixture: malformed config", 0) end
  local function bin(name) return NEFOR_CONFIG_DIR .. "/nonexistent-fixture-bin/" .. name end
  return {
    active = { providers = { { kind = "fixture-unknown" } }, bin = bin },
    bin = bin,
  }
end
local load_pm = assert(loadfile(root .. "/lua/nefor-pm/init.lua"))
package.preload["nefor-pm"] = function()
  local pm = load_pm()
  pm.install = function()
    assert(fixture == "unknown-provider" or fixture == "prepare", "unexpected package installation")
    assert(package.loaded.config, "package installation ran before config loading")
    if fixture == "prepare" then print("fixture: prepared packages") end
  end
  pm.bin = function() return NEFOR_CONFIG_DIR .. "/nonexistent-fixture-bin/da" end
  return pm
end
return dofile(NEFOR_CONFIG_DIR .. "/init.lua")
