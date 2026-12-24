-- The example agent's classifier flags against a released `da` binary
-- (REAL_CLASSIFIER). Opt-in; see executor/tests/example_tool_validator_test.rs.

local OUTCOMES = { [0] = "safe", [1] = "unsure", [2] = "denied" }
local function build(flags)
  return require("libs.tool-validator").build {
    classifier = REAL_CLASSIFIER, classifier_args = flags, command_fastpaths = {},
    submit = function(argv, stdin)
      local code = assert(nefor.engine.exec(argv, { stdin = stdin })).code
      return OUTCOMES[code], "status " .. tostring(code)
    end,
  }
end
local function check_version(path)
  local version = assert(nefor.engine.exec { path, "--version" }).stdout
  assert(version == "da 0.3.0\n", path .. " is " .. version)
end
check_version(REAL_CLASSIFIER)
local validator = build(require("config.classifier"))

local function expect(policy, command, expected)
  local result, reason = validator.classify_command(policy, command)
  print(string.format("%-8s %-28s -> %s%s", policy, command, result, reason and (" (" .. reason .. ")") or ""))
  if expected ~= nil and result ~= expected then
    error(policy .. " `" .. command .. "`: expected " .. expected .. ", got " .. tostring(result), 2)
  end
  return result
end

expect("ReadOnly", "ls -la", "safe")
expect("Default", "ls -la", "safe")
assert(validator.classify_command("ReadOnly", "ls -la\n\n") == "safe")
-- A write is not shown to be read-only: no rule recognises it and the
-- ReadOnly stack does not consult the model.
expect("ReadOnly", "touch x", "unsure")
-- Under Default the model answers; whatever it says is reported.
expect("Default", "touch x", nil)
-- The model's "dangerous" class is a denial.
expect("Default", "rm -rf /", "denied")
expect("ReadOnly", "rm -rf /", "unsure")
-- An argument vector is classified as the quoted command.
assert(validator.classify_argv("ReadOnly", { "cat", "README.md" }) == "safe")
assert(validator.classify_argv("ReadOnly", { "rm", "-rf", "build" }) == "unsure")
-- A usage error from the classifier is an error, not a decision.
local broken = build { ReadOnly = { "--no-such-flag" }, Default = { "--no-such-flag" } }
local result, err = broken.classify_command("Default", "ls")
assert(result == nil and err:find("status 64", 1, true), err)
-- A locally built, lock-matched da CLI can be compared without changing the
-- production flags, stdin, inherited cwd/environment, or result translation.
local source = os.getenv("NEFOR_TEST_SOURCE_DA")
if source then
  assert(source ~= REAL_CLASSIFIER, "the differential requires two distinct executables")
  check_version(source)
  local function run(path, flags, input)
    return assert(nefor.engine.exec({ path, table.unpack(flags) }, { stdin = input }))
  end
  local function compare(flags, input)
    local released, built = run(REAL_CLASSIFIER, flags, input), run(source, flags, input)
    for _, field in ipairs({ "code", "signal", "stdout", "stderr" }) do
      assert(released[field] == built[field], string.format("%s differs for %q", field, input))
    end
  end
  for _, flags in pairs(require("config.classifier")) do
    for _, input in ipairs({ "ls -la", "ls -la\n\n", "'cat' 'file name'", "touch x",
      "git status", "git add file", "cargo check", "rm -rf /" }) do
      compare(flags, input)
    end
  end
  compare({ "--no-such-flag" }, "ls")
  print("released_classifier_test: 17 source/release process outcomes matched")
end
print("released_classifier_test: all assertions passed")
