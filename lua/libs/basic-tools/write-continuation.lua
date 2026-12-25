-- Writes that are decided by the file they end in.
--
-- A path can lead through links to another folder. So the program looks the file up first
-- and keeps hold of it, the decision is about what it found, and the write goes there and
-- nowhere else:
--
--   the gate asks       prepare ──> write.prepare ──> `decide` ──> tool.prepared
--   the gate allows it  tool.file_allowed
--   MAG executes it     ──────────> write.execute
--
-- The gate asks under an id of its own, and the write has another one for MAG, which the
-- question names as `file_approval_id`. If the write ends in any other way, the program lets
-- the file go (`write.discard`).
--
-- An agent may always write in the folder that is its own, also one that only reads
-- otherwise: that is where it leaves its answer.
local approval = require("nefor.tool_approval")
local tool = require("libs.tool")
local tool_protocol = require("nefor.tool_protocol")

local M = {}

-- Why an agent that otherwise only reads can't write a file.
local NOT_ITS_FOLDER = "it writes a file outside your own folder"

-- `opts`:
--
--   name, gate      of the program and of the gate
--   cwd             where a relative path starts
--   decide(path)    what it means for an agent with the policy Default to write this file: a
--                   result and a reason
--   own_folder(call)
--                   optional: the real path of the folder of the agent that makes this
--                   call, with a slash at the end; or nil when it has none
--   send(line)      tell the program. Returns true, or nil and why not
--   cancel(id)      end the question of this id without an answer
function M.new(opts)
  local questions = {} -- the writes that were asked about, by the id of the question …
  local writes = {}    -- … and by the id of the write, until they are executed
  local executing = {} -- the calls that are being written, by the id of the question
  local program_ready, orphaned = false, false
  local continuation = {}

  local function send(operation, fields)
    fields.operation = "write." .. operation
    return opts.send(fields)
  end

  local function forget(write)
    questions[write.id], writes[write.write_id] = nil, nil
    opts.cancel(write.id)
  end

  local function discard(write)
    forget(write)
    if program_ready then send("discard", { id = write.id }) end
  end

  function continuation.ready() program_ready = true end

  function continuation.assess(args, call)
    local write_id = call.request.file_approval_id
    if type(write_id) ~= "string" then
      call.err("write_file requires ordered file approval")
    elseif not program_ready or orphaned then
      call.err("Write preparation service unavailable")
    elseif writes[write_id] then
      call.err("Duplicate write preparation")
    else
      local sent, problem = send("prepare", { id = call.id, args = args, cwd = opts.cwd })
      if sent then
        local write = { id = call.id, write_id = write_id, call = call, state = "looking up" }
        questions[write.id], writes[write_id] = write, write
      else
        call.err("Write preparation refused: " .. problem.message)
      end
    end
    return tool.deferred
  end

  -- Whether the question of this id is still open here.
  function continuation.owns(id) return questions[id] ~= nil end

  function continuation.allow(write_id)
    local write = writes[write_id]
    if write and write.state == "decided" then write.state = "allowed" end
  end

  -- The call has a result. Unless it was allowed, that means that nothing is written.
  function continuation.settled(write_id)
    local write = writes[write_id]
    if write and write.state ~= "allowed" then discard(write) end
  end

  function continuation.abandon(write_id)
    local write = writes[write_id]
    if write then discard(write) end
  end

  function continuation.execute(call, args)
    local write = writes[call.id]
    if not write or write.state ~= "allowed" or not program_ready
        or call.request.preparation_id ~= write.id then
      return call.err("Approved write preparation unavailable")
    end
    forget(write)
    executing[write.id] = call
    local sent, problem = send("execute", { id = write.id, handle = write.handle, args = args })
    if sent then return end
    executing[write.id] = nil
    call.err("Approved write refused: " .. problem.message)
  end

  -- What the program found is the real path, so a link can't lead out of the folder.
  local function decision(call, path)
    local result, reason = approval.denied, NOT_ITS_FOLDER
    if call.policy == approval.Default then
      result, reason = approval.ask("prepared_writes.decide", opts.decide, path)
      if result == approval.safe then return result, reason end
    end
    local own = opts.own_folder and opts.own_folder(call.request)
    if own and path:sub(1, #own) == own then return approval.safe end
    return result, reason
  end

  local function looked_up(write, line)
    if line.error then
      write.call.err(line.error)
      return discard(write)
    end
    write.state, write.handle = "decided", line.output.handle
    write.call.decided(decision(write.call, line.output.resolved))
    if write.call.settled() then discard(write) end -- `decide` gave no valid answer
  end

  -- What the program wrote. Returns true if it is about a write.
  function continuation.answer(line)
    local write, call = questions[line.id], executing[line.id]
    if write then
      looked_up(write, line)
    elseif call then
      executing[line.id] = nil
      if line.error then call.err(line.error) else call.ok(line.output) end
    end
    return write ~= nil or call ~= nil
  end

  -- A program ended. Without the gate no more is allowed; without MAG nothing is executed.
  function continuation.lost(peer)
    if peer == opts.name then program_ready = false end
    if peer == opts.gate or peer == "mag" then orphaned = true end
    for _, write in pairs(writes) do
      if peer == opts.name or peer == "mag" or (peer == opts.gate and write.state ~= "allowed") then
        discard(write)
      end
    end
    if peer ~= opts.name then return end
    for id, call in pairs(executing) do
      executing[id] = nil
      call.err(tool_protocol.CUT_OFF)
    end
  end

  return continuation
end

return M
