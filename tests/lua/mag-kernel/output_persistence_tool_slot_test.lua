local files, dirs = {}, {}
nefor = {
  fs = {
    mkdir_p = function(path) dirs[path] = true; return { ok = true } end,
    write_file_new = function(path, bytes)
      if files[path] ~= nil then return { ok = false } end
      files[path] = bytes
      return { ok = true }
    end,
  },
}
local persist = require("libs.output-persistence")
-- Tool slots persist create-only, to distinct files for run ids that would
-- collide once flattened, under relative roots too.
local function persist_slot(slot_root, slot_run_id, slot_output)
  return persist.persist_tool_slot(slot_root, "s2", slot_run_id, "firing:1", 1, slot_output)
end
local first_path = assert(persist_slot("/settlement-test", "same/run", "one"))
local second_path = assert(persist_slot("/settlement-test", "same-run", "two"))
assert(first_path ~= second_path)
assert(persist_slot("/settlement-test", "same/run", "replacement") == nil)
assert(files[first_path] == "one")
assert(files[second_path] == "two")
assert(files[assert(persist_slot("relative", "some-run", "written"))] == "written")
