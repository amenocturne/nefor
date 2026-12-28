-- Back at the Last Laugh. Try saying "swordfishing" to the password
-- doorman. He hears "swordfish" in there and opens the door.
--
-- We could ask a model to fix the rule, review it and remember to test it.
-- Instead we write down the order once in MAG. Start with main.mag,
-- then see handlers.lua for who does the work. The agents follow a script.
-- To take over the review yourself, run `just run-example 03-workshop you`.
local args = nefor.runtime.argv
local reviewer = args[1] or "scripted"
local retries = tonumber(args[2] or "2")
if (reviewer ~= "scripted" and reviewer ~= "you") or not retries or retries < 0
    or retries % 1 ~= 0 or args[3] then
  print("Usage: just run-example 03-workshop [scripted|you] [retries]")
  return nefor.engine.exit(2)
end

local repo = assert(os.getenv("NEFOR_DEV_DIR"),
  "Set NEFOR_DEV_DIR to the Nefor checkout or run 'just run-example 03-workshop'")
local host = require("host")(repo)
local run = require("run")
run(host, { reviewer = reviewer, retries = retries }, function(report, err)
  if err then
    print("Workshop error: " .. err)
    return nefor.engine.exit(1)
  end
  print((report.ok and "Passed: " or "Stuck: ") .. report.message)
  nefor.engine.exit(report.ok and 0 or 1)
end)
