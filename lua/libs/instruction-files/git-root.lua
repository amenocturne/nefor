-- A caller-local consumer of the existing Actions request/result contract.
local action = require("nefor.action_protocol")
local envelope = require("core.envelope")
local event = require("core.event")
local replay = require("libs.sessions.replay")

local M = {}

local function complete(body, done)
  if body.error ~= nil then
    local kind = body.error_code == "backend_unavailable" and "peer_unavailable" or "transport"
    return done(nil, { kind = kind, message = tostring(body.error) })
  end
  local output = body.output
  if type(output) == "table" then
    if output.ok == true and type(output.root) == "string" and output.root:sub(1, 1) == "/"
        and not output.root:find("\0", 1, true) then
      return done(output.root)
    end
    local err = output.error
    if output.ok == false and type(err) == "table" and err.operation == "root"
        and type(err.message) == "string" then
      -- The narrow peer currently preserves Git's diagnostic, not a separate
      -- negative variant. Unknown diagnostics (including translations) fail closed.
      if err.kind == "git-failed" and (err.message == "fatal: not a git repository (or any of the parent directories): .git"
          or err.message:match("^fatal: not a git repository %(or any parent up to mount point [^\n]+%)\nStopping at filesystem boundary %(GIT_DISCOVERY_ACROSS_FILESYSTEM not set%).$")) then
        return done(nil)
      end
      return done(nil, { kind = "git_query", message = err.message })
    end
  end
  done(nil, { kind = "transport", message = "Invalid Git worktree root result" })
end

function M.new(opts)
  local caller, executor = assert(opts.caller), assert(opts.actions)
  local pending = {}
  local historical = replay.reader()

  local function query(directory, done)
    if type(directory) ~= "string" or directory:sub(1, 1) ~= "/" or directory:find("\0", 1, true) then
      return done(nil, { kind = "git_query", message = "Git worktree root requires an absolute directory" })
    end
    local id = envelope.next_id("instruction-root")
    pending[id] = done
    local sent, err = envelope.checked_emit_as(caller, nil, action.request {
      id = id, executor = executor, operation = "git_worktree_root", args = { directory = directory },
    })
    if not sent then
      pending[id] = nil
      done(nil, { kind = "transport", message = "Could not publish Git worktree root request: " .. tostring(err) })
    end
  end

  local function receive_msg(raw, before_attachment)
    local ev = event.decode(raw)
    if not ev or historical(raw, ev.decoded) or before_attachment or raw.origin ~= "step" or raw.target ~= nil
        or ev.decoded.type ~= "event" or ev.decoded.from ~= executor or ev.kind ~= action.result.kind
        or ev.body.caller ~= caller then return end
    local id = ev.body.id
    local done = pending[id]
    if not done then return end
    pending[id] = nil
    complete(ev.body, done)
  end

  return { query = query, receive_msg = receive_msg }
end

return M
