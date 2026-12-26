-- A config that uses only the file plugin and its JSON lines helper.
local root = assert(os.getenv("FIXTURE_ROOT"))
package.path = root .. "/plugins/nefor-pm/lua/?/init.lua"
assert(require("nefor-pm").setup {
  { root, dev = root },
  { root, dev = root, folder = "plugins/basic-tools" },
})

local files
local function answer(id, reply)
  if id == "write" then
    assert(reply.output, reply.error)
    assert(files.invoke("read", "read_file", { path = "notes.txt" }))
  elseif id == "read" then
    assert(reply.output == "one note", reply.error)
    assert(files.invoke("missing", "read_file", { path = "missing.txt" }))
  else
    assert(id == "missing" and reply.error:find("missing.txt", 1, true))
    assert(not package.loaded["libs.tool"] and not package.loaded["nefor.tool_approval"])
    print("read the note")
    files.child:close()
  end
end

local bin = nefor.engine.executable():match("^(.*)/")
files = assert(require("basic-tools").start {
  program = bin .. "/basic-tools",
  limits = { result_bytes = 1024, edited_file_bytes = 1024, image_file_bytes = 1024,
    sent_image_bytes = 1024, command_output_bytes = 1024 },
  on_result = answer,
  on_exit = function(code) nefor.engine.exit(code) end,
})
assert(files.invoke("write", "write_file", { path = "notes.txt", new_string = "one note" }))
