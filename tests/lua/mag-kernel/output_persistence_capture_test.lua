local files, dirs = {}, {}
nefor = {
  json = { encode = function(value) return "encoded:" .. value.fixture end },
  fs = {
    mkdir_p = function(path) dirs[path] = true; return { ok = true } end,
    write_file_new = function(path, bytes)
      if files[path] ~= nil then return { ok = false } end
      files[path] = bytes
      return { ok = true }
    end,
  },
}
package.preload["nefor.shell"] = function() return { quote = function() error("unexpected shell") end } end
local persist = require("libs.output-persistence")
local root = "/results"
local body = { session_id = "session", run_id = "run:4", run_name = "renamed run", node_id = "tool" }
local output = { fixture = "original\0bytes" }
local capture = assert(persist.capture(root, body, output, 5))
assert(next(files) == nil and next(dirs) == nil, "capture writes nothing")
output.fixture = "routed"
body.run_name = "mutated"
local result = assert(persist.persist_captured(capture))
assert(result.output_relpath == "runs/renamed-run/@arrival-5.output")
assert(result.output_path == "/results/session/mag/" .. result.output_relpath)
assert(files[result.output_path] == "encoded:original\0bytes")
assert(not persist.persist_captured(capture), "create-only collision")
assert(files[result.output_path] == "encoded:original\0bytes")
local eager = assert(persist.persist(root, body, {text = "full\ntext"}, 6))
assert(files[eager.output_path] == "full\ntext")
assert(not persist.persist(root, {}, output, 5))
print("output persistence capture: bytes, identity, create-only and eager verified")
