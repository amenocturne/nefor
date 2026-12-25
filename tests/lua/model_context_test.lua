-- A prompt says how much of a result the model gets to see, before it says what tools there are.
local model_context = require("libs.model-context").new { result_bytes = 1234, round_bytes = 5678 }
local eq = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua").eq

for prompt, expected in pairs {
  ["# Role\n\nHelp.\n\n## Tools\n\nread_file"] = { "# Role", "## Bounded", "## Tools" },
  ["# Role\n\nHelp."] = { "# Role", "## Bounded" },
} do
  local headings = {}
  for heading in ("\n" .. model_context.explain_in(prompt)):gmatch("\n(#+ %w+)") do headings[#headings + 1] = heading end
  eq(headings, expected)
end
assert(model_context.explain_in(""):find("1234 bytes per result and 5678 bytes combined", 1, true))
