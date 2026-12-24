-- The draft of an answer that has a type.
--
-- The model doesn't say such an answer. It writes it to a file with `write_output`, as
-- often as it needs, and hands it in with `submit_output`. Both calls are done here, and
-- the others go to the tools:
--
--   write_output ──> the file is saved, and checked if the model asks for it
--   submit_output ─> the file is checked: a valid one is the answer and ends the turn,
--                    anything else is just another tool reply
--
-- The type is MAG's, and so is the check (answer_type.lua). An assignment has
-- one file, also when a workflow it started brings the model back to it.
local uuid = require("core.envelope").uuid_lite
local M = {}

M.reminder = "Your response ended without submitting the typed output. Continue the same assignment: finish or repair your existing draft with write_output, then call submit_output({}) as the sole tool call in its response. Do not rewrite an existing draft unnecessarily. Validation alone does not finish."

local function json_encode(value)
  return nefor.json.encode(value) or "<unencodable>"
end

local DIAGNOSTIC_LIMIT = 512

local function bounded(value)
  value = tostring(value or "")
  local cut = utf8.offset(value, DIAGNOSTIC_LIMIT + 1)
  if not cut then return value end
  return value:sub(1, cut - 1) .. "…"
end

local function excerpt(value, position)
  local start = math.max(1, (position or 1) - 80)
  while value:byte(start) and value:byte(start) >= 128 and value:byte(start) < 192 do
    start = start + 1
  end
  local finish = utf8.offset(value, 241, start)
  return value:sub(start, finish and finish - 1 or #value)
end

local function diagnostic(validation)
  if type(validation.error) == "table" then
    return bounded(tostring(validation.error.kind or "invalid") .. " at $: "
      .. tostring(validation.error.message or "invalid structured output"))
  end
  local details = {}
  local violations = validation.violations or {}
  for _, violation in ipairs(violations) do
    details[#details + 1] = string.format("%s [%s]: expected %s, got %s (%s)",
      bounded(violation.path or "$"), bounded(violation.code or "invalid"),
      bounded(violation.expected or "schema match"), bounded(violation.actual or "invalid"),
      bounded(violation.message or "validation failed"))
    if #details >= 4 then break end
  end
  if #violations > #details then
    details[#details + 1] = tostring(#violations - #details) .. " additional violations; see complete structured diagnostics"
  end
  return #details > 0 and table.concat(details, "; ") or "invalid structured output at $"
end

-- Keep a failed replacement from damaging the previous draft.
local function save(path, content)
  local temporary = path .. "." .. uuid()
  local written = nefor.fs.write_file(temporary, content)
  if not written.ok then os.remove(temporary); return written end
  local ok, err = os.rename(temporary, path)
  if not ok then os.remove(temporary) end
  return { ok = ok, error = err }
end

-- `check(text, done)` tells whether a text has the type. A `collection` is published item by
-- item, so its answer is wrapped as MAG's Draft.
function M.new(collection, check)
  local directory = nefor.fs.data_root() .. "/output-drafts/" .. uuid()
  local draft = directory .. "/output.json"
  local function receipt(operation, status, problem)
    return { draft = draft, operation = operation, write = status, error = problem,
      validation = { status = "not_requested" } }
  end
  local function read_draft_text()
    local text, err = nefor.fs.read(draft)
    if text == nil then return nil, err end
    -- fs.read preserves bytes; validation and literal edits consume draft text.
    local length, invalid_at = utf8.len(text)
    if length == nil then
      return nil, string.format("Draft is not valid UTF-8 at byte %d.", invalid_at)
    end
    return text
  end
  local function write_draft(args)
    for key in pairs(args) do
      if key ~= "new_string" and key ~= "old_string" and key ~= "validate" then
        return receipt("write", "failed", {
          code = "invalid_arguments",
          message = "Unknown parameter: " .. tostring(key),
        })
      end
    end
    if type(args.new_string) ~= "string" or (args.old_string ~= nil and type(args.old_string) ~= "string")
        or (args.validate ~= nil and type(args.validate) ~= "boolean") then
      return receipt("write", "failed", {
        code = "invalid_arguments",
        message = "new_string must be a string; old_string optional string; validate optional boolean.",
      })
    end
    local content = args.new_string
    if args.old_string ~= nil then
      local text, err = read_draft_text()
      if text == nil then
        return receipt("edit", "failed", {
          code = "draft_read_failed", operation = "read", draft = draft, message = err,
          action = "Create the draft with write_output before editing it.",
        })
      end
      local first, last = text:find(args.old_string, 1, true)
      if args.old_string == "" or not first or text:find(args.old_string, first + 1, true) then
        return receipt("edit", "failed", {
          code = first and "non_unique_match" or "missing_match",
          message = "old_string must be nonempty and match exactly once; draft unchanged.",
          excerpt = excerpt(text, first),
        })
      end
      content = text:sub(1, first - 1) .. args.new_string .. text:sub(last + 1)
    end
    local created = nefor.fs.mkdir_p(directory)
    if not created.ok then
      return receipt("write", "failed", {
        code = "draft_directory_failed", operation = "mkdir", draft = draft, message = created.error,
        action = "Repair the draft directory operation and try write_output again.",
      })
    end
    local saved = save(draft, content)
    if not saved.ok then
      return receipt("write", "failed", {
        code = "draft_write_failed", operation = "write", draft = draft, message = saved.error,
        action = "Restore draft file access and retry write_output.",
      })
    end
    return receipt(args.old_string and "edit" or "write", "saved")
  end

  local function validate(done)
    local text, err = read_draft_text()
    if not text then
      return done { status = "operational_error", error = {
        code = "draft_read_failed", operation = "read", draft = draft, message = err,
        action = "Create the draft with write_output, or repair the file operation and try again.",
      } }
    end
    check(text, function(checked)
      if checked.ok then return done({ status = "valid" }, checked.value) end
      done({ status = "invalid", error = checked.error, violations = checked.violations, message = diagnostic(checked) })
    end)
  end

  -- A validation can suspend this batch. Finish it before the next edit, so
  -- the receipt always describes the version the model asked about.
  return function(calls, done)
    local slots, external = {}, nefor.json.mark_array({})
    local function step(i)
      local call = calls[i]
      if not call then return done(external, slots) end
      local function reply(result, answer)
        local slot = { id = call.id, name = call.name, output = result }
        slots[i] = slot
        if answer then return done(external, slots, answer) end
        local path = draft .. ".receipt-" .. uuid() .. ".json"
        if nefor.fs.create_file(path, json_encode(result)).ok then slot.output_path = path end
        return step(i + 1)
      end
      if call.name == "write_output" then
        local result = write_draft(call.args)
        if result.write ~= "saved" or not call.args.validate then return reply(result) end
        return validate(function(checked)
          checked.saved = true
          result.validation = checked
          reply(result)
        end)
      end
      if call.name == "submit_output" then
        local function submit(checked, value)
          local answer
          if checked.status == "valid" then
            if collection then value = { collection = { items = nefor.json.mark_array(value) } } end
            answer = { constructor = "Ok", value = value }
          end
          reply({ draft = draft, operation = "submit", submission = answer and "accepted" or "rejected",
            validation = checked }, answer)
        end
        if #calls ~= 1 then
          return submit { status = "not_requested", error = {
            code = "standalone_submission_required",
            message = "submit_output must be the sole tool call in its response. No submission occurred; "
              .. "other permitted calls execute normally. "
              .. "Use write_output with validate:true, then submit separately.",
          } }
        end
        if next(call.args) then
          return submit { status = "not_requested", error = {
            code = "invalid_arguments", message = "submit_output takes an empty object {}.",
          } }
        end
        return validate(submit)
      end
      external[#external + 1] = call
      return step(i + 1)
    end
    step(1)
  end
end

return M
