local startup = require("libs.startup")
local launch = dofile(assert(rawget(_G, "root")) .. "/examples/nefor-agent/runtime/launch_arguments.lua")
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
  assert(err)
  assert_eq(err.code, "invalid_startup_arguments")
  assert_eq(err.message, expected, "invalid arguments return a diagnostic")
end

do
  local opts, err = parse({ "--prompt", "hello", "--mode", "auto", "--resume", "s1" })
  assert_eq(err, nil, "valid arguments return no error")
  assert(opts)
  assert_eq(opts.prompt, "hello", "prompt parses in arbitrary order")
  assert_eq(opts.session_id, "s1", "session parses in arbitrary order")
  assert_eq(opts.mode, "auto", "mode parses")
end

do
  local opts = assert(parse({ "--prompt", "--help", "--model", "mock/org/model", "--effort", "high" }))
  assert_eq(opts.prompt, "--help", "flag-like prompt is literal")
  assert_eq(opts.provider, "mock")
  assert_eq(opts.model, "org/model")
  assert_eq(opts.effort, "high")
  assert_eq(parse({ "--effort", "none" }).effort, "none")
  assert_eq(parse({ "--model", "local" }).provider, nil)
end

do
  assert_eq(parse({ "--mode", "yolo", "--resume", "s1" }).mode, "yolo")
  assert_eq(launch.read({ "--resume", "s1" }, "channel").mode, nil)
  assert_eq(launch.read({ "--exec" }).mode, nil)
  assert_eq(launch.read({ "--mode", "safe" }, "channel").mode, "safe")
  assert_eq(launch.read({ "--exec", "--mode", "auto" }).mode, "auto")
end

assert_error({ "--mode" }, "--mode requires one of: safe, auto, yolo")
assert_error({ "--mode", "--prompt", "hello" }, "--mode requires one of: safe, auto, yolo")
assert_error({ "--mode", "reckless" }, "invalid startup mode: reckless")
assert_error({ "--wat" }, "unknown startup arg: --wat")
assert_error({ "--resume" }, "--resume requires a session id")
assert_error({ "--prompt" }, "--prompt requires a prompt")

do
  local flags = {
    ["--text"] = { field = "text", requires = "text", allow_flag_like = true },
    ["--prompt"] = { field = "prompt", requires = "a prompt" },
  }
  local opts = assert(parse({ "--text", "--help" }, flags))
  assert_eq(opts.text, "--help")
  local _, err = parse({ "--prompt", "--help" }, flags)
  assert(err)
  assert_eq(err.message, "--prompt requires a prompt")
end

local empty, empty_err = parse({})
assert_eq(empty_err, nil, "empty arguments return no error")
assert(empty)
assert_eq(empty.frontend, "tui", "default frontend remains TUI")
assert_eq(empty.mode, nil)
assert_eq(empty.prompt, nil)
assert_eq(empty.session_id, nil)
local cli = assert(parse({ "--exec", "--resume", "s1" }))
assert_eq(cli.frontend, "exec")
assert_eq(cli.session_id, "s1")
assert_eq(cli.prompt, nil, "exec waits for a control message")
local latest = assert(parse({ "--exec", "--last" }))
assert(launch.choose_session(latest, { list_recent = function(limit)
  assert_eq(limit, 1)
  return { { id = "newest" } }
end }))
assert_eq(latest.session_id, "newest")
local _, missing = launch.choose_session(parse({ "--last" }), { list_recent = function() return {} end })
assert_eq(missing.code, "no_session")
local picker = assert(parse({ "--picker" }))
local popup = { variant = "session_picker" }
assert(launch.choose_session(picker, { picker = function() return popup end }))
assert_eq(picker.popup, popup)
assert_error({ "--exec", "--mode", "safe" }, "safe needs manual approvals; use auto or yolo")
assert_error({ "--exec", "--prompt", "hello" }, "exec takes input over the private channel")
assert_error({ "--exec", "--picker" }, "exec takes input over the private channel")
assert_error({ "--last", "--resume", "s1" }, "contradictory session selectors")
assert_error({ "--resume", "s1", "--picker" }, "contradictory session selectors")
assert_error({ "--resume", "../a" }, "invalid session id")
assert_error({ "--model", "mock/" }, "--model requires [provider/]model")
assert_error({ "--effort", "max" }, "invalid reasoning effort: max")
for _, arg in ipairs({ "--frontend", "--format", "--session", "--yolo", "--help", "run" }) do
  assert_error({ arg }, "unknown startup arg: " .. arg)
end
print("example_startup_test: all assertions passed")
