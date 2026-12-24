-- What MAG says about the type of an answer. The type is MAG's, so it is asked
-- (`mag.schema`), and replies in its own time (`mag.schema_result`).
local turns = require("nodes.turn.phases")
local uuid = require("core.envelope").uuid_lite

local M = {}

function M.new(publish)
  local waiting = {} -- what goes on with each reply, by the id of the question
  local answer_type = {}

  -- With a `text`, MAG checks whether it is a value of the type. Without one, it gives the
  -- type as JSON Schema, for the model. The turn waits for `done`. If MAG can't say, the
  -- turn fails, and if the turn ends first, nobody waits any more.
  function answer_type.ask(node, text, done)
    local turn, id = node.turn, uuid()
    turn.phase = "schema"
    function turn.cancel_check() waiting[id] = nil end
    waiting[id] = function(reply)
      waiting[id], turn.cancel_check = nil, nil
      if reply.error then return turns.fail(node, reply.error) end
      done(reply.validation or reply.json_schema)
    end
    publish { kind = "mag.schema", id = id, schema = turn.firing.params.schema, source = text }
  end

  function answer_type.receive(reply)
    if waiting[reply.id] then waiting[reply.id](reply) end
  end

  return answer_type
end

return M
