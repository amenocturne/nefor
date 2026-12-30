-- The flags of the example config, with the `da` that is released: NEFOR_TEST_REAL_DA.
local shell = require("nefor.shell")
local DA = os.getenv("NEFOR_TEST_REAL_DA")
local OUTCOMES = { [0] = "safe", [1] = "unsure", [2] = "denied" }

-- What a program prints, and its exit code.
local function run(argv, input)
  local path = os.tmpname()
  local file = assert(io.open(path, "w"))
  file:write(input or "")
  file:close()
  local program = assert(io.popen(shell.quote_argv(argv) .. " 2>&1 <" .. shell.quote(path)))
  local output = program:read("a")
  local _, _, code = program:close()
  os.remove(path)
  return output, code
end
local function build(flags)
  return require("libs.tool-validator").build {
    classifier = DA, classifier_args = flags, command_fastpaths = {},
    submit = function(argv, command)
      local output, code = run(argv, command)
      return OUTCOMES[code], "status " .. code .. ": " .. output
    end,
  }
end

local version = run { DA, "--version" }
assert(version == "da 0.3.0\n", DA .. " is " .. version)

local validator = assert(build(require("config.classifier")))
for _, case in ipairs {
  { "ReadOnly", "ls -la", "safe" }, { "Default", "ls -la", "safe" }, { "ReadOnly", "ls -la\n\n", "safe" },
  { "ReadOnly", "git log", "safe" }, { "ReadOnly", "git push", "unsure" }, { "Default", "git push", "safe" },
  { "ReadOnly", "touch x", "unsure" },
  -- Only the model knows that this is dangerous, and an agent that may only read has none.
  { "Default", "rm -rf /", "denied" }, { "ReadOnly", "rm -rf /", "unsure" },
  { "ReadOnly", { "cat", "README.md" }, "safe" }, { "ReadOnly", { "rm", "-rf", "build" }, "unsure" },
} do
  local policy, command, expected = table.unpack(case)
  local classify = type(command) == "table" and validator.classify_argv or validator.classify_command
  local result, reason = classify(policy, command)
  if result ~= expected then
    error(("%s, %s: expected %s, got %s (%s)"):format(policy, nefor.json.encode(command), expected, tostring(result), tostring(reason)))
  end
end

-- da refuses a flag it doesn't know: that is an error, not an answer.
local result, problem = assert(build({ ReadOnly = {}, Default = { "--no-such-flag" } })).classify_command("Default", "ls")
assert(result == nil and problem and problem:find("status 64", 1, true), problem)
