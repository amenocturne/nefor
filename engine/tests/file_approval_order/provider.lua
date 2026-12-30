-- Injected by oracle.rs.
---@type string
local CASE = rawget(_G, "CASE")
---@type string
local DIR = rawget(_G, "DIR")

local mock = require("mock")
local round = 0

local function calls()
  if CASE == "mixed" then
    return { { id = "write-occurrence", name = "write_file",
        arguments = { path = DIR .. "/original.txt", new_string = MODE == "safe" and "unapproved" or 42 } },
      { id = "sibling-occurrence", name = "write_file",
        arguments = { path = DIR .. "/sibling.txt", new_string = "sibling content" } } }
  elseif CASE == "read-only" then
    return { { id = "write-occurrence", name = "write_file",
        arguments = { path = DIR .. "/original.txt", new_string = "unapproved" } },
      { id = "sibling-occurrence", name = "read_file", arguments = { path = DIR .. "/sibling.txt" } } }
  elseif CASE == "alternate-owner" then
    return { { id = "write-occurrence", name = "write_file",
      arguments = { path = DIR .. "/original.txt", new_string = "unapproved" } } }
  end
  return { { id = "write-occurrence", name = "write_file",
    arguments = { path = DIR .. "/edited.txt", old_string = "seed", new_string = "unapproved" } } }
end

return { model = "gpt-test", context_windows = { ["gpt-test"] = 10000 }, respond = function(request)
  round = round + 1
  local f = assert(io.open(DIR .. "/model.jsonl", "a"))
  assert(f:write(nefor.json.encode { messages = request.messages }, "\n"))
  assert(f:close())
  return round == 1 and mock.tool_calls(calls()) or mock.text("done")
end }
