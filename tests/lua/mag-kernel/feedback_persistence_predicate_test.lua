local proof = require("feedback-persistence")
local function named(name) return { name = name } end
local function port(id, wire, expected, hash)
  return { endpoint = { constructor = "ActorEndpoint", value = { id = id } },
    wire = wire, type = named(expected), type_id = hash }
end
local raw = port("different-executor-id", "generic-tool.ToolHandle", "nefor.wire.ToolHandle", "handle")
local target = port("different-model-id", "nefor.model.Input", "nefor.turn.ModelInput", "input")
local edge = { from = raw, to = target, transforms = {
  { constructor = "EmptyNudgeRound", value = { feedback = raw.type, round = named("nefor.turn.Round") } },
  { constructor = "Pack", value = { constructor = "Right", owner = target.type, payload = named("nefor.turn.Round") } },
} }
local actors = {
  ["different-executor-id"] = { factory = "nefor.factory.run-tool", state = "ready" },
  ["different-model-id"] = { factory = "nefor.factory.model-turn", state = "idle", input = target },
}
local function destination(topology, ops, type_id)
  return proof.stock_right_destination(topology, function(id) return actors[id] end,
    ops, "different-executor-id", type_id or "handle")
end
assert(destination({ routes = {edge} }) == "different-model-id")
assert(not destination({ routes = {edge, edge} }))
assert(not destination({ routes = {edge}, result = { leaves = {{ port = raw }} } }))
assert(not destination({ routes = {edge} }, {{ on = raw }}))
assert(not destination({ routes = {edge} }, nil, "other"))
actors["different-model-id"].state = "dead"
assert(not destination({ routes = {edge} }))
actors["different-model-id"].state = "idle"
actors["different-model-id"].factory = "nefor.factory.host-outcome"
assert(not destination({ routes = {edge} }))
actors["different-model-id"].factory = "nefor.factory.model-turn"
edge.transforms[2].value.constructor = "Left"
assert(not destination({ routes = {edge} }))
assert(not destination({ routes = {} }))
