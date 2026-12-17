local codec = require("frontend.chat.input_history_codec")

local prompt = "first\nsecond\r\t\\n"
local encoded = [[first\nsecond\r]] .. "\t" .. [[\\n]]
assert(codec.encode_line(prompt) == encoded)
assert(codec.decode_line(encoded) == prompt)
