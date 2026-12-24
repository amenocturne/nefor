-- This doorman is you.

print [[
You are the doorman, and you answer from one more terminal. Open it before anybody knocks:

  nc -U /tmp/doorman.sock

You will see there what they say. Answer yes or no, and anything you like after it.
]]

local function take_your_post()
  local waiting = {} -- those who have no answer yet, the first one first

  local function on_your_answer(line)
    local decide = table.remove(waiting, 1)
    if decide then
      decide(line:lower():match("^yes") ~= nil, line)
    end
  end

  -- Your post is a door too.
  local post = assert(nefor.spawn {
    command = { "uv", "run", "--no-project", "python", NEFOR_CONFIG_DIR .. "/door.py", "/tmp/doorman.sock" },
    on_stdout = on_your_answer,
    on_stderr = function(line) print("your post complains: " .. line) end,
  })

  return function(said, decide)
    table.insert(waiting, decide)
    post:write("Someone says: " .. said)
  end
end

return take_your_post()
