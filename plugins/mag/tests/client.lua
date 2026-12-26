-- Only structural nodes, so the config needs no node actors. The process
-- keeps what it compiled and we tell it which program to run by its hash.
local root = assert(os.getenv("FIXTURE_ROOT"))
local library = assert(os.getenv("FIXTURE_MAG_LIB"))
package.path = root .. "/plugins/nefor-pm/lua/?/init.lua"
assert(require("nefor-pm").setup {
  { root, dev = root },
  { root, dev = root, folder = "plugins/mag" },
})

local bin = nefor.engine.executable():match("^(.*)/")
local mag
local function receive(body)
  if body.kind == "mag.error" then
    assert(body.in_reply_to == "broken", body.message)
    assert(body.message:find("source_dir", 1, true))
    assert(mag.tell("reader", {
      kind = "mag.load", id = "load", source_dir = NEFOR_CONFIG_DIR, entry = "hello.mag",
      module_roots = { library, root .. "/mag/lib" }, keep = true,
    }))
  elseif body.kind == "mag.loaded" then
    assert(body.in_reply_to == "load")
    assert(mag.tell("reader", {
      kind = "mag.execute", id = "run", kept = body.hash, session_id = "demo",
    }))
  elseif body.kind == "mag.run_result" then
    assert(body.in_reply_to == "run" and body.status == "completed")
    assert(not package.loaded["core.envelope"] and not package.loaded["nefor.graph_protocol"])
    print(body.result.value)
    mag.child:close()
  end
end

mag = assert(require("mag-plugin").start {
  program = bin .. "/mag-plugin", nodes = NEFOR_CONFIG_DIR .. "/nodes.json",
  on_message = receive,
  on_exit = function(code) nefor.engine.exit(code) end,
})
assert(mag.tell("reader", { kind = "mag.load", id = "broken" }))
