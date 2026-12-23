-- What waits for the lead: prompts and workflow results, in the order they came.
--
-- The lead takes all of it at once, as messages. A message keeps the items it
-- was made of until it is `settled`, because it can come back before that: MAG
-- can refuse it, or the turn can end first. What comes back goes to the front,
-- since everything that waits now came later.
--
--   add ──> items ──take──> messages ──settled──> the lead has read them
--             ^                │
--             └────put_back────┘
--
-- Each item holds its requests (requests.lua), so none of them ends before the
-- lead has read what belongs to it.

local new_id = require("core.envelope").uuid_lite

local M = {}

-- Between items that became one message.
local SEPARATOR = { person = "\n", result = "\n\n---\n\n" }

function M.new(requests)
  -- { source = "person" or "result", id, text, request_ids, holder }
  local items = {}
  local waiting = {}

  function waiting.add(source, text, request_ids, holder)
    requests.hold(request_ids, holder)
    items[#items + 1] = { source = source, id = "lead-delivery-" .. new_id(), text = text,
      request_ids = request_ids, holder = holder }
  end

  -- Without a source, whether anything waits.
  function waiting.any(source)
    for _, item in ipairs(items) do
      if not source or item.source == source then return true end
    end
    return false
  end

  -- Neighbours from the same source become one message, so ten workflows that
  -- end together cost the lead one. A message has the ID of its first item, and
  -- the conversation records it with that.
  function waiting.take()
    local messages = {}
    for _, item in ipairs(items) do
      local message = messages[#messages]
      if message and message.source == item.source then
        message.text = message.text .. SEPARATOR[item.source] .. item.text
      else
        message = { source = item.source, id = item.id, text = item.text, request_ids = {}, items = {} }
        messages[#messages + 1] = message
      end
      message.items[#message.items + 1] = item
      requests.add_ids(message.request_ids, item.request_ids)
    end
    items = {}
    return messages
  end

  function waiting.settled(message)
    for _, item in ipairs(message.items) do requests.release(item.request_ids, item.holder) end
    message.items = {}
  end

  -- What is left without the requests that don't want it any more. A result can
  -- belong to several requests, or to none.
  local function without(some, unwanted)
    local kept = {}
    for _, item in ipairs(some) do
      local left = {}
      for _, id in ipairs(item.request_ids) do
        if unwanted(id) then requests.release({ id }, item.holder) else left[#left + 1] = id end
      end
      if #left > 0 or #item.request_ids == 0 then
        item.request_ids = left
        kept[#kept + 1] = item
      end
    end
    return kept
  end

  function waiting.put_back(messages)
    local back = {}
    for _, message in ipairs(messages) do table.move(message.items, 1, #message.items, #back + 1, back) end
    back = without(back, requests.is_stopped)
    items = table.move(items, 1, #items, #back + 1, back)
  end

  function waiting.drop(request_id)
    items = without(items, function(id) return id == request_id end)
  end

  -- Stops the requests of all prompts, also of those in `messages`. Results
  -- stay: their work is done, and the lead should hear of it.
  function waiting.drop_prompts(messages, failure)
    local dropped, kept = {}, {}
    for _, item in ipairs(items) do
      local list = item.source == "person" and dropped or kept
      list[#list + 1] = item
    end
    items = kept
    for _, message in ipairs(messages) do
      if message.source == "person" then
        table.move(message.items, 1, #message.items, #dropped + 1, dropped)
        message.items, message.request_ids = {}, {}
      end
    end
    for _, item in ipairs(dropped) do
      requests.stop(item.request_ids[1], "interrupted", failure)
      requests.release(item.request_ids, item.holder)
    end
  end

  function waiting.fail(failure)
    local failed = items
    items = {}
    for _, item in ipairs(failed) do
      requests.finish(item.request_ids, "error", nil, failure)
      requests.release(item.request_ids, item.holder)
    end
  end

  function waiting.clear() items = {} end

  return waiting
end

return M
