local utf8_prefix = require("nefor.utf8_prefix")

local function check(text, max_bytes, want, want_clipped, what)
  local got, clipped = utf8_prefix.take(text, max_bytes)
  assert(got == want, string.format("%s: got %q, want %q", what, got, want))
  assert(clipped == want_clipped, what .. ": clipped flag")
end

check("", 0, "", false, "empty text, zero budget")
check("abc", 0, "", true, "zero budget clips everything")
check("abc", 3, "abc", false, "text exactly at the budget")
check("abc", 5, "abc", false, "text shorter than the budget")
check("ab🙂", 6, "ab🙂", false, "four-byte character ending at the budget")

-- Every cut inside a character falls back to that character's start.
for _, character in ipairs({ "я", "界", "🙂" }) do
  local text = "ab" .. character .. "c"
  for budget = 2, 2 + #character - 1 do
    check(text, budget, "ab", true, #character .. "-byte character straddling budget " .. budget)
  end
  check(text, 2 + #character, "ab" .. character, true, #character .. "-byte character at an exact boundary")
end

-- Invalid input is not repaired, and never raises.
check("\x80\x80\x80\x80", 2, "\x80\x80", true, "only continuation bytes")
check(string.rep("\x80", 100), 50, string.rep("\x80", 50), true,
  "a run of continuation bytes longer than a character is cut at the budget")
check("ab" .. string.rep("\x80", 10), 6, "ab\x80\x80\x80\x80", true,
  "stray continuation bytes after text are kept up to the budget")
check("ab\x80\x80\x80", 4, "ab\x80\x80", true, "continuation bytes after ASCII are not a character")
check("a\xff\xfeb", 2, "a\xff", true, "invalid lead bytes are kept as bytes")

assert(not pcall(utf8_prefix.take, "abc", -1), "a negative budget is an error")
