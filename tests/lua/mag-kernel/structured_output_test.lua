-- A validation can finish after the tool call returns. The edit behind it
-- must wait, and submission always reads what is now in the file.
local draft = require("nodes.turn.draft")
local function exercise()
  local files, checks = {}, {}
  local function save(path, text)
    if text == "FAIL_IO" then return { ok = false, error = "disk unavailable" } end
    files[path] = text
    return { ok = true }
  end
  nefor.fs = {
    data_root = function() return "/runtime-data" end,
    read = function(path) return files[path], "missing" end,
    mkdir_p = function() return { ok = true } end,
    write_file = save, create_file = save,
  }
  os.rename = function(from, to) files[to], files[from] = files[from], nil; return true end
  os.remove = function(path) files[path] = nil end
  local function validate(text, reply)
    checks[#checks + 1] = function()
      if nefor.check_draft then return reply(nefor.check_draft({ version = 2, root = { kind = "string" } }, text)) end
      local value = nefor.json.decode(text)
      reply { ok = type(value) == "string", value = value }
    end
  end
  local submit = { id = "s", name = "submit_output", args = {} }
  local function write(text, old)
    return { id = "w", name = "write_output", args = { new_string = text, old_string = old, validate = true } }
  end
  local run = draft.new(false, validate)
  local function start(...)
    local result = {}
    run({ ... }, function(external, slots, answer)
      assert(not result.slots and #external == 0)
      result.slots, result.answer = slots, answer
    end)
    return result
  end
  local function finish() table.remove(checks, 1)() end
  local first = start(write("{}"), write('"é"', "{}"), submit)
  assert(not first.slots and #checks == 1)
  finish()
  assert(not first.slots and #checks == 1)
  finish()
  local slots = first.slots
  assert(not first.answer and slots[1].output.validation.status == "invalid")
  assert(slots[2].output.validation.status == "valid" and slots[2].output.validation.saved)
  assert(slots[3].output.validation.error.code == "standalone_submission_required")
  local path = slots[1].output.draft
  assert(files[path] == '"é"' and files[slots[1].output_path] ~= files[slots[2].output_path])
  assert(start(write("FAIL_IO")).slots[1].output.error.code == "draft_write_failed" and files[path] == '"é"')
  files[path] = "a" .. string.char(0xc3)
  local invalid = start(submit).slots[1].output.validation
  assert(invalid.error.code == "draft_read_failed" and invalid.error.message:find("byte 2"))
  assert(start(write("b", "a")).slots[1].output.error.code == "draft_read_failed" and #checks == 0)
  files[path] = "false"
  local rejected = start(submit)
  finish()
  assert(not rejected.answer and rejected.slots[1].output.submission == "rejected")
  files[path] = '"fixed"'
  local accepted = start(submit)
  finish()
  assert(accepted.answer.constructor == "Ok" and accepted.answer.value == "fixed")
  assert(accepted.slots[1].output.submission == "accepted")
  local fresh = draft.new(false, validate)
  fresh({ submit }, function(_, receipts, answer)
    assert(not answer and receipts[1].output.draft ~= path and receipts[1].output.validation.error.code == "draft_read_failed")
  end)
end
exercise()
