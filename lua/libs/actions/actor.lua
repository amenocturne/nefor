-- The actor that does things for others: it reads and writes files, runs commands and asks
-- git, each through a program attached to it.
--
--   caller ── action.request ──> this actor ── invoke ──> program
--   caller <── action.stream ─── this actor <── stream ── program
--   caller <── action.result ─── this actor <── result ── program
--
-- It doesn't decide whether something may be done: who sends a request has asked before.
local action = require("nefor.action_protocol")
local envelope = require("core.envelope")
local event = require("core.event")
local model_context = require("libs.model-context")
local private_bodies = require("libs.private-bodies")

local PROGRAM_LOST = "Capability backend lost; accepted outcomes are unknown"

local FILES, GIT = "basic-tools", "git-worktree"
-- The program that does each operation, and says what is wrong with its arguments.
local PROGRAM_OF = {
  read_file = FILES, read_image = FILES, write_file = FILES, ["shell.script"] = FILES, ["process.exec"] = FILES,
  git_worktree_root = GIT, git_worktree_open = GIT, git_worktree_create = GIT,
}
local IS_COMMAND = { ["shell.script"] = true, ["process.exec"] = true }

local M = {}

-- `opts`:
--
--   name                            of the actor
--   on_loss(program, message)       a program ended, and what was open has its error
--   before_dispatch(request, go_on) optional: something to do before a request is carried
--                                   out. `go_on()` carries it out
function M.new(opts)
  local name = opts.name
  local actor = { name = name }
  local programs = {} -- by name: { client, state = "starting" | "live" | "lost", asked }
  local open = {}     -- the requests without an answer, by their caller and its id
  local private = {}  -- how the callers of private_answers get theirs

  local function key(caller, id) return caller .. "\n" .. id end

  local function answer(request, fields)
    fields.id, fields.caller = request.id, request.caller
    local result = action.result(fields)
    local leave = private[request.caller]
    if leave then return leave(result) end
    envelope.emit_as(name, nil, result)
  end

  local function close(request)
    open[key(request.caller, request.id)] = nil
    request.program.asked[request.native_id] = nil
  end

  -- Who asks for a repository can tell that git is gone from a folder that has none.
  local function code_of_loss(operation)
    return operation == "git_worktree_root" and "backend_unavailable" or nil
  end

  local function lose(program_name)
    local program = programs[program_name]
    if not program or program.state == "lost" then return end
    program.state = "lost"
    for _, request in pairs(program.asked) do
      close(request)
      answer(request, { error = PROGRAM_LOST, error_code = code_of_loss(request.operation) })
    end
    opts.on_loss(program_name, PROGRAM_LOST)
  end

  -- Dropping a request undoes nothing: a file stays written. Only a command is stopped, and
  -- when it has, nobody hears of it.
  local function drop(request)
    close(request)
    if IS_COMMAND[request.operation] then request.program.client.cancel(request.native_id) end
  end

  local function carry_out(request, args)
    -- While it waited, it can have been dropped, or have failed with its program.
    if open[key(request.caller, request.id)] ~= request then return end
    local sent, problem = request.program.client.invoke(request.native_id, request.operation, args)
    if sent then return end
    close(request)
    answer(request, { error = "Capability invocation refused: " .. problem.message,
      error_code = problem.code == "unavailable" and code_of_loss(request.operation) or nil })
  end

  local function take_request(caller, body)
    local operation = body.operation
    local request = { id = body.id, caller = caller, operation = operation }
    if open[key(caller, body.id)] then return end
    if not PROGRAM_OF[operation] then return answer(request, { error = "Unknown action operation" }) end
    local program = programs[PROGRAM_OF[operation]]
    if not program or program.state ~= "live" then
      return answer(request, { error = "Action backend is not ready", error_code = code_of_loss(operation) })
    end
    request.program = program
    -- An id of its own: two callers can use the same one, and a caller can use one again
    -- while a late answer to the first is on its way.
    request.native_id = envelope.next_id("native-action")
    request.shows_image = operation == "read_image" and body.image_reference == true
    open[key(caller, body.id)] = request
    program.asked[request.native_id] = request
    -- Asking for a repository is part of what is done before other requests.
    if opts.before_dispatch and operation ~= "git_worktree_root" then
      return opts.before_dispatch(body, function() carry_out(request, body.args) end)
    end
    carry_out(request, body.args)
  end

  function actor.receive_msg(entry)
    if entry.origin ~= "step" or (entry.target ~= nil and entry.target ~= name) then return end
    local row = event.decode(entry)
    if not row or row.decoded.type ~= "event" or row.body.executor ~= name then return end
    if row.kind == action.request.kind then
      take_request(row.decoded.from, row.body)
    elseif row.kind == action.cancel.kind then
      local request = open[key(row.decoded.from, row.body.id)]
      if request then drop(request) end
    end
  end

  local function report(request, reply)
    close(request)
    local fields = { output = reply.output, error = reply.error }
    if request.shows_image and reply.error == nil and model_context.is_image_media(reply.output) then
      fields.image_occurrence = envelope.uuid_lite()
    end
    answer(request, fields)
  end

  -- Lets a program do its operations. `client.invoke(id, operation, args)` and
  -- `client.cancel(id)` pass them on; `invoke` returns true, or nil and why not, with a
  -- `code` and a `message`. What the program says comes back through what this returns.
  function actor.attach_peer(program_name, client)
    local program = { client = client, state = "starting", asked = {} }
    programs[program_name] = program
    return {
      -- It takes requests now. False when it has already ended.
      ready = function()
        if program.state == "lost" then return false end
        program.state = "live"
        return true
      end,
      result = function(native_id, reply)
        local request = program.asked[native_id]
        if request then report(request, reply) end
      end,
      stream = function(native_id, piece)
        local request = program.asked[native_id]
        if not request then return end
        envelope.emit_as(name, nil, action.stream { id = request.id, caller = request.caller,
          stream = piece.stream, text = piece.text, skipped_bytes = piece.skipped_bytes })
      end,
    }
  end

  -- The answers to this caller stay off the bus, which gets a receipt of each. The caller
  -- gets those whose ids it `expects`, in exchange for the receipt.
  function actor.private_answers(caller)
    local bodies, expected = private_bodies.new(), {}
    private[caller] = function(result)
      if not expected[result.id] then return end
      expected[result.id] = nil
      bodies.leave(name, { kind = action.pending_result_kind }, result)
    end
    return {
      expect = function(id) expected[id] = true end,
      forget = function(id) expected[id] = nil end,
      take = bodies.take,
    }
  end

  -- A program or a caller ended. What it asked for is dropped, and what was asked of it
  -- fails.
  function actor.process_lost(peer)
    for _, request in pairs(open) do
      if request.caller == peer then drop(request) end
    end
    lose(peer)
  end

  return actor
end

return M
