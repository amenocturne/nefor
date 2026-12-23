-- The requests of a session: what a person asked for, from the prompt to its end.
--
-- A prompt usually outlives its turn: the turn starts workflows, and their
-- results start more turns. So whoever still works on a request holds it: the
-- list of what waits for the lead, the lead's turn, each workflow. A request
-- ends once, when it has a result and nobody holds it any more:
--
--   add ──> hold ──> finish ──> release ──> agentic_loop.request_completed
--
-- Every turn that worked on a request finishes it, and the last one counts.
-- Two things outrank that: a workflow of its own that failed, and a stop.

local request_completed = require("nefor.agentic_loop_protocol").request_completed

local M = {}

-- `session_id()` names the session in each end. While `holding_back()` is true
-- no request ends; `settle` then ends those that could have.
function M.new(publish, session_id, holding_back)
  -- By ID: `holders`; how it goes so far as `finished`, `failed` and `stopped`,
  -- each { status, answer, error }; and `ended`. An ended request stays, so
  -- that the same submission is not taken twice.
  local by_id = {}
  local open = {} -- the IDs of those that have not ended, oldest first
  local requests = {}

  local function publish_end(id, outcome, answer)
    by_id[id].ended = true
    for i, other in ipairs(open) do
      if other == id then table.remove(open, i) break end
    end
    publish(request_completed { request_id = id, session_id = session_id(),
      status = outcome.status, answer = answer or "", error = outcome.error })
  end

  local function end_if_done(id)
    local request = by_id[id]
    if not request or request.ended or next(request.holders) or holding_back() then return end
    if request.stopped then
      publish_end(id, request.stopped)
    elseif request.finished then
      publish_end(id, request.failed or request.finished, request.finished.answer)
    end
  end

  -- False for a request it already knows.
  function requests.add(id)
    if by_id[id] then return false end
    by_id[id] = { holders = {} }
    open[#open + 1] = id
    return true
  end

  function requests.hold(ids, holder)
    for _, id in ipairs(ids) do
      requests.add(id)
      by_id[id].holders[holder] = true
    end
  end

  function requests.release(ids, holder)
    for _, id in ipairs(ids) do
      if by_id[id] then by_id[id].holders[holder] = nil end
      end_if_done(id)
    end
  end

  function requests.finish(ids, status, answer, failure)
    for _, id in ipairs(ids) do
      by_id[id].finished = { status = status, answer = answer, error = failure }
      end_if_done(id)
    end
  end

  -- A workflow of these requests failed. The first failure counts, unless a
  -- later one is the person's own doing.
  function requests.workflow_failed(ids, status, failure)
    for _, id in ipairs(ids) do
      local request = by_id[id]
      if request and (not request.failed or status == "interrupted") then
        request.failed = { status = status, error = failure }
      end
    end
  end

  -- Adds to a list of IDs those that it doesn't have yet.
  function requests.add_ids(ids, more)
    local known = {}
    for _, id in ipairs(ids) do known[id] = true end
    for _, id in ipairs(more) do
      if not known[id] then ids[#ids + 1] = id end
      known[id] = true
    end
  end

  -- Decides how a request ends, whatever still works on it. False when it is
  -- unknown or has ended.
  function requests.stop(id, status, failure)
    local request = by_id[id]
    if not request or request.ended then return false end
    request.stopped = { status = status, error = failure }
    end_if_done(id)
    return true
  end

  function requests.is_stopped(id)
    return by_id[id] ~= nil and by_id[id].stopped ~= nil
  end

  function requests.all_open()
    return table.move(open, 1, #open, 1, {})
  end

  function requests.settle()
    for _, id in ipairs(requests.all_open()) do end_if_done(id) end
  end

  -- Nobody can say any more what became of the work.
  function requests.end_all(failure)
    for _, id in ipairs(requests.all_open()) do publish_end(id, { status = "error", error = failure }) end
  end

  return requests
end

return M
