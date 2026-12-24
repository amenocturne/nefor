-- How a call is shown, and what is refused of a tool that says it.
local display = require("nefor.tool_display")
local eq = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua").eq
local field = display.field

local function tool(primary, fields, result)
  return { compact = { label = "read", primary = primary }, expanded = { label = "read file", fields = fields or {} },
    result = result or { kind = "content", fields = {} } }
end

local function shows(kind, value, extra)
  local contract = tool(nil, { field("it", "args", "value", kind, extra) })
  assert(display.validate(contract))
  local shown = display.project(contract, { value = value }).arguments[1]
  return shown and shown.value
end

do -- a value, by its kind
  eq({ shows("scalar", false), shows("scalar"), shows("scalar", nil, { omit = "missing" }) }, { "false", "" })
  eq({ shows("bytes", 1536), shows("bytes", "12345"), shows("list", { "a", "b" }) }, { "1.5 KiB", "5 B", "a · b" })
  eq(shows("structured", { a = 1 }), '{"a":1}')
  local two_lines = { max_lines = 2, max_bytes = 100 }
  eq({ shows("text", "a\nb", two_lines), shows("text", "a\nb\nc", two_lines) }, { "a\nb", "a\nb\n…" })
  eq(shows("text", "aéé", { max_lines = 9, max_bytes = 4 }), "aé\n…", "no half of a character")
end

do -- the line of a call
  local parts = { parts = { field("name", "args", { "file", "name" }, "path", { omit = "missing" }), { text = " in " },
    { label = "run", kind = "scalar", select = { source = "result", path = "run", fallback = { source = "args", path = "run" } } } } }
  local args = { file = { name = "a.lua" }, run = "asked" }
  eq(display.project(tool(parts), args).primary, "a.lua in asked")
  eq(display.project(tool(parts), args, { run = "given" }).primary, "a.lua in given")
  eq(display.project(tool(parts), {}).primary, nil, "a part is missing")
  eq(display.project(tool(field("path", "args", "run", "path")), args).primary_is_path, true)
end

do -- the result
  local function result(kind, text, fields, output, failed)
    local shown = display.project(tool(nil, nil, { kind = kind, text = text, fields = fields }), {}, output, failed)
    return { shown.result.kind, shown.result.text, #shown.result_fields }
  end
  eq(result("content", nil, {}), { "running", nil, 0 })
  eq(result("content", nil, {}, "all of it"), { "content", "all of it", 0 })
  eq(result("content", nil, { field("it", "result", "x", "scalar") }, { x = 1 }), { "content", "", 1 })
  eq(result("receipt", "written", {}, "all of it"), { "receipt", "written", 0 })
  eq(result("receipt", "written", {}, "it broke", true), { "content", "it broke", 0 })
end

do -- a mistake is named
  assert(display.validate(display.generic("read")))
  for problem, wrong in pairs {
    ["display.compact has unknown field `colour`"] = { compact = { label = "read", colour = "red" } },
    ["display.compact.label must be a non-empty string"] = { compact = {} },
    ["display.compact.primary.kind is unknown"] = { compact = { label = "read", primary = field("x", "args", "x", "blob") } },
    ["display.compact.primary.parts[1].text must be a string"] = { compact = { label = "read", primary = { parts = { { text = 1 } } } } },
    ["display.expanded.fields must be a JSON array"] = { expanded = { label = "read", fields = { x = 1 } } },
    ["display.expanded.fields[1].select.source must be `args` or `result`"] =
      { expanded = { label = "read", fields = { field("x", "arguments", "x", "scalar") } } },
    ["display.expanded.fields[1].max_bytes must be a positive integer for text"] =
      { expanded = { label = "read", fields = { field("x", "args", "x", "text", { max_lines = 1 }) } } },
    ["display.result.text must be a non-empty string"] = { result = { kind = "receipt", fields = {} } },
    ["display.result.text is only valid for a receipt"] = { result = { kind = "content", text = "x", fields = {} } },
    ["display.lifecycle must be `delayed` when present"] = { lifecycle = "slow" },
  } do
    local contract = display.generic("read")
    for part, value in pairs(wrong) do contract[part] = value end
    eq({ display.validate(contract) }, { nil, problem })
  end
end
