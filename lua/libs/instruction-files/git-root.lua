-- Asks Git which repository a folder is in, through the actions actor. `caller` is the actor
-- that asks, and `actions` the name of the one that does it.
local action = require("nefor.action_protocol")
local envelope = require("core.envelope")
local event = require("core.event")

local M = {}

local function tell(reply, done)
  if reply.error ~= nil then
    local kind = reply.error_code == "backend_unavailable" and "peer_unavailable" or "transport"
    return done(nil, { kind = kind, message = reply.error })
  end
  local answer = reply.output
  if answer.ok then return done(answer.root) end
  if answer.error.kind == "no-worktree" then return done(nil) end
  done(nil, { kind = "git_query", message = answer.error.message })
end

function M.new(caller, actions)
  local waiting = {} -- who waits for an answer, by the id of the request
  local git = {}

  -- `done(root)`, without one if the folder is in no repository, or `done(nil, err)`.
  function git.root(folder, done)
    local id = envelope.next_id("instruction-root")
    waiting[id] = done
    envelope.emit_as(caller, nil, action.request {
      id = id, executor = actions, operation = "git_worktree_root", args = { directory = folder },
    })
  end

  function git.receive_msg(entry)
    if entry.origin ~= "step" or entry.target ~= nil then return end
    local message = event.decode(entry)
    if not message or message.kind ~= action.result.kind or message.decoded.from ~= actions
        or message.body.caller ~= caller then return end
    local done = waiting[message.body.id]
    if not done then return end
    waiting[message.body.id] = nil
    tell(message.body, done)
  end

  return git
end

return M
