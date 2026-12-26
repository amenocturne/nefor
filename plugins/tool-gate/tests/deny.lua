-- Only the gate and its JSON lines helper, with no actors or agent protocols.
local root = assert(os.getenv("FIXTURE_ROOT"))
package.path = root .. "/plugins/nefor-pm/lua/?/init.lua"
assert(require("nefor-pm").setup {
  { root, dev = root },
  { root, dev = root, folder = "plugins/tool-gate" },
})

local bin = nefor.engine.executable():match("^(.*)/")
local gate
gate = assert(require("tool-gate").start {
  program = bin .. "/tool-gate", deny = { "delete" },
  on_message = function(body)
    if body.kind == "tool-gate.mode_changed" then return end
    if body.kind == "tool.register" then
      return assert(gate.tell("reader", {
        kind = "tool-gate.tool.invoke", id = "call", name = "delete",
        args = { path = "notes.txt" }, approval_policy = "Default",
      }))
    end
    assert(body.kind == "tool.result" and body.id == "call")
    assert(body.error:find("configured to deny", 1, true))
    assert(not package.loaded["core.envelope"] and not package.loaded["nefor.tool_protocol"])
    print("denied the call")
    gate.child:close()
  end,
  on_exit = function(code) nefor.engine.exit(code) end,
})
assert(gate.tell("files", {
  kind = "tool-gate.tools.advertise", source = "files",
  tools = { { name = "delete", description = "", parameters = {}, display = { compact = {} } } },
}))
