-- tests/lua/mag-kernel/plain_data_test.lua — work data is owned and checked
-- as serializable plain data (plugins/mag/lua/mag-kernel/plain-data.lua).

local plain_data = require("plain-data")
local source = { text = "complete", null = nefor.json.decode("null"),
  list = nefor.json.decode("[]") }
local owned, err = plain_data.owned(source, "fact")
assert(err == nil, "serializable data is accepted")
assert(owned ~= source and owned.text == source.text, "data is copied on ownership")
local invalid, invalid_error = plain_data.owned({ callback = function() end }, "fact")
assert(invalid == nil, "non-serializable data is rejected")
assert(invalid_error:find("function values", 1, true) ~= nil,
  "the rejection names the invalid value")
