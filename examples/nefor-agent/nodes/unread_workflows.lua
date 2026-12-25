-- The workflows that a model hasn't heard of yet, for the nudges node (nudges.lua) of a session
-- that is opened again: how they ended, or that they were cut off with the nefor that ran them.
--
--   learns[kind](memory, message)     what a message of the saved session changes
--   results(memory, conversation_id)  what the model of this conversation still has to hear, as
--                                     WorkflowResults
--
-- `memory` is a list in the order in which the workflows began:
-- { run_id, conversation_id, name, ended }. `ended` is the WorkflowResult.
local conversation = require("nefor.conversation_protocol")
local graph = require("nefor.graph_protocol")
local lead = require("nefor.lead_protocol")
local provider = require("nefor.provider_protocol")
local tool = require("nefor.tool_protocol")

local M = { learns = {} }

local function place_of(memory, run_id)
  for i, workflow in ipairs(memory) do
    if workflow.run_id == run_id then return i end
  end
end

M.learns[lead.workflow_started.kind] = function(memory, started)
  table.insert(memory, { run_id = started.run_id, conversation_id = started.conversation_id, name = started.run_name })
end

-- The message is everybody's, and what is kept of it is a copy.
local function copy(value)
  local fields = {}
  for name, field in pairs(value) do fields[name] = field end
  return fields
end

M.learns[graph.deferred_reply.kind] = function(memory, reply)
  local place = place_of(memory, reply.value.run_id)
  if place then memory[place].ended = copy(reply.value) end
end

-- One that was quick was the result of its call.
M.learns[lead.workflow_ended.kind] = function(memory, ended)
  local place = place_of(memory, ended.run_id)
  if place and not memory[place].ended then table.remove(memory, place) end
end

local function forget_those_in(memory, message)
  for _, said in ipairs(message.messages) do
    local place = said.workflow and place_of(memory, said.workflow)
    if place then table.remove(memory, place) end
  end
end
M.learns[provider.generate.kind] = forget_those_in
M.learns[conversation.added.kind] = forget_those_in

-- No workflow goes on in another nefor.
local function was_cut_off(workflow)
  return { run_id = workflow.run_id, text = "", after = "", output_path = { present = false, value = "" },
    before = ("The workflow %s: %s"):format(workflow.name, tool.CUT_OFF) }
end

function M.results(memory, conversation_id)
  local results = {}
  for _, workflow in ipairs(memory) do
    if workflow.conversation_id == conversation_id then
      results[#results + 1] = workflow.ended or was_cut_off(workflow)
    end
  end
  return results
end

return M
