local startup = require("libs.startup")
local launch = dofile(root .. "/examples/nefor-agent/runtime/launch-arguments.lua")
local function parse(argv, flags)
  return startup.parse(argv, flags or launch.value_flags)
end

local function assert_eq(actual, expected, msg)
  if actual ~= expected then
    error("assertion failed: " .. (msg or "values differ")
      .. " expected=" .. tostring(expected) .. " actual=" .. tostring(actual), 2)
  end
end

local function assert_error(argv, expected)
  local options, err = parse(argv)
  assert_eq(options, nil, "invalid arguments return no options")
  assert_eq(err.code, "invalid_startup_arguments")
  assert_eq(err.message, expected, "invalid arguments return a diagnostic")
end

do
  local opts, err = parse({ "--prompt", "hello", "--mode", "auto", "--session", "s1" })
  assert_eq(err, nil, "valid arguments return no error")
  assert_eq(opts.prompt, "hello", "prompt parses in arbitrary order")
  assert_eq(opts.session_id, "s1", "session parses in arbitrary order")
  assert_eq(opts.mode, "auto", "mode parses")
end

do
  local opts, err = parse({ "--frontend", "cli", "--help" })
  assert_eq(err, nil, "help is not an error")
  assert_eq(opts.help, true, "help selects static help")
end

do
  local opts, err = parse({ "--frontend", "cli", "--prompt", "--help", "--format", "json" })
  assert_eq(err, nil, "flag-like text is a valid prompt")
  assert_eq(opts.help, nil, "consumed values cannot select help")
  assert_eq(opts.prompt, "--help", "prompt is preserved verbatim")
  assert_eq(opts.format, "json", "options after the prompt still parse")
end

do
  local opts = parse({ "--mode", "safe", "--yolo", "--mode", "auto" })
  assert_eq(opts.mode, "auto", "last mode control wins")
  opts = parse({ "--mode", "auto", "--yolo" })
  assert_eq(opts.mode, "yolo", "alias wins when it appears last")
end

do
  local modes = {}
  startup.apply_mode(parse({ "--yolo", "--session", "s1" }), {
    set_mode = function(mode) modes[#modes + 1] = mode end,
  })
  assert_eq(#modes, 1, "explicit mode is applied once")
  assert_eq(modes[1], "yolo", "alias applies yolo through set_mode")
end

do
  local calls = 0
  startup.apply_mode(parse({ "--session", "s1" }), {
    set_mode = function(_) calls = calls + 1 end,
  })
  assert_eq(calls, 0, "session resume does not restore a mode")
end

assert_error({ "--mode" }, "--mode requires one of: safe, auto, yolo")
assert_error({ "--mode", "--prompt", "hello" }, "--mode requires one of: safe, auto, yolo")
assert_error({ "--mode", "reckless" }, "invalid startup mode: reckless")
assert_error({ "--wat" }, "unknown startup arg: --wat")
assert_error({ "--session" }, "--session requires a session id")
assert_error({ "--prompt" }, "--prompt requires a prompt")

do
  local flags = {
    ["--text"] = { field = "text", requires = "text", allow_flag_like = true },
    ["--prompt"] = { field = "prompt", requires = "a prompt" },
  }
  local opts = parse({ "--text", "--help" }, flags)
  assert_eq(opts.text, "--help")
  local _, err = parse({ "--prompt", "--help" }, flags)
  assert_eq(err.message, "--prompt requires a prompt")
end

local empty, empty_err = parse({})
assert_eq(empty_err, nil, "empty arguments return no error")
assert_eq(empty.frontend, "tui", "default frontend remains TUI")
assert_eq(empty.format, "text", "default format remains text")
assert_eq(empty.mode, nil, "empty arguments do not select a mode")
assert_eq(empty.prompt, nil, "empty arguments do not select a prompt")
assert_eq(empty.session_id, nil, "empty arguments do not select a session")
local cli = parse({ "--frontend", "cli", "--resume", "s1", "--prompt", "hello", "--format", "json" })
assert_eq(cli.frontend, "cli")
assert_eq(cli.session_id, "s1")
assert_eq(cli.format, "json")
assert_error({ "--frontend", "cli" }, "CLI requires a nonempty --prompt")
assert_error({ "--frontend", "cli", "--resume", "s1" }, "CLI requires a nonempty --prompt")
assert_error({ "--frontend", "cli", "--prompt", " " }, "--prompt requires a prompt")
assert_error({ "--frontend", "other" }, "invalid frontend: other")
assert_error({ "--resume", "a", "--session", "b" }, "contradictory session selectors")
assert_error({ "--resume", "../a" }, "invalid session id")
assert_error({ "--format", "stream-json" }, "invalid format: stream-json")
dofile("../tests/lua/nefor-agent/startup_help_test.lua")
print("example_startup_test: all assertions passed")
