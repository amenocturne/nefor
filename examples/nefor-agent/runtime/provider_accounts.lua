-- What a provider's accounts have used, answered by the provider's actor.
--
-- There are two kinds of account. A plan's limits belong to the provider: its
-- client is asked for them, and also reports them when it learns of a
-- change. A session's cost is the sum of what its answers cost, as far as the
-- service says so. Each charge is published once, and a resumed session reads
-- them again.
--
-- The config describes them in `usage`:
--
--   exposures      { { usage_id, initial } }: every account this provider
--                  answers for, named `<provider>/<account>`.
--   subscription   { usage_id }: which one is the plan. Only for a client that
--                  has `limits`.
--   contributions  { { usage_id, currency, event_kind, price } }: price(usage)
--                  says what an answer with this usage has cost, or nil if
--                  nobody knows. `event_kind` is what its charge is published as.

local account_usage = require("nefor.account_usage_protocol")

local M = {}

-- `publish(body)` sends a message from the provider.
function M.new(provider, usage, publish, client)
  local readings = {} -- the latest reading of each account
  local ledgers = {} -- { rule, counted, total } of each counted account; `counted` by request
  local ledger_by_kind = {}
  local subscription = usage.subscription

  for _, exposure in ipairs(usage.exposures or {}) do
    local id = exposure.usage_id
    assert(type(id) == "string" and id:sub(1, #provider + 1) == provider .. "/",
      "provider usage: an account must be named `" .. provider .. "/<account>`")
    assert(not readings[id], "provider usage: duplicate account")
    readings[id] = exposure.initial
  end
  if subscription then
    assert(readings[subscription.usage_id] and client.limits, "provider usage: invalid subscription")
  end
  for index, rule in ipairs(usage.contributions or {}) do
    assert(readings[rule.usage_id] and rule.price and rule.currency and rule.event_kind,
      "provider usage: invalid contribution")
    local ledger = { rule = rule, counted = {}, total = 0 }
    assert(not ledger_by_kind[rule.event_kind], "provider usage: duplicate contribution event_kind")
    for _, other in ipairs(ledgers) do
      assert(other.rule.usage_id ~= rule.usage_id, "provider usage: duplicate contribution account")
    end
    ledgers[index], ledger_by_kind[rule.event_kind] = ledger, ledger
  end

  local function publish_readings(ids)
    local values = {}
    for index, id in ipairs(ids) do values[index] = { usage_id = id, usage = readings[id] } end
    if #values > 0 then publish(account_usage.values { values = values }) end
  end

  -- The one place a charge is counted, whether the client has just reported
  -- it or it was saved in an earlier run. A request is charged once, however
  -- often its usage is reported. Returns whether the charge is new.
  local function count(ledger, request_id, amount)
    if ledger.counted[request_id] then return false end
    ledger.counted[request_id] = true
    ledger.total = ledger.total + amount
    readings[ledger.rule.usage_id] = { kind = "monetary", amount = ledger.total, currency = ledger.rule.currency }
    return true
  end

  local accounts = {}

  local function subscription_read(reading)
    readings[subscription.usage_id] = reading
    publish_readings { subscription.usage_id }
  end

  -- What is left of the plan, asked for or not.
  function accounts.limits_changed(limits)
    if subscription then
      subscription_read { kind = "subscription", plan = limits.plan, windows = limits.windows, credits = limits.credits }
    end
  end

  -- When nobody has asked, a failure is no news.
  function accounts.refresh_limits()
    if not subscription then return end
    client:limits(function(limits) if limits then accounts.limits_changed(limits) end end)
  end

  -- Answers with what is known. Limits that were never read are asked for, and
  -- published when they arrive.
  function accounts.answer(query)
    local known, unread = {}, false
    for _, id in ipairs(query.usage_ids or {}) do
      if subscription and id == subscription.usage_id and readings[id].kind == "unknown" then
        unread = true
      elseif readings[id] then
        known[#known + 1] = id
      end
    end
    publish_readings(known)
    if unread then
      client:limits(function(limits, err)
        if limits then return accounts.limits_changed(limits) end
        subscription_read { kind = "unknown", reason = err.code == "lost" and "provider_transport_lost" or err.message }
      end)
    end
  end

  -- A usage report for `request`: counts and publishes each charge in it. One
  -- that arrives after a cancel counts too.
  function accounts.charge(request, body)
    for _, ledger in ipairs(ledgers) do
      local rule = ledger.rule
      local amount = rule.price(body.usage)
      if amount and count(ledger, request.id, amount) then
        publish_readings { rule.usage_id }
        publish { kind = rule.event_kind, usage_id = rule.usage_id, request_id = request.id,
          cancelled = request.cancelled, amount = amount, currency = rule.currency }
      end
    end
  end

  -- A charge saved in an earlier run. Nobody can have asked yet, so the reading
  -- isn't published for each.
  function accounts.restore(body)
    local ledger = ledger_by_kind[body.kind]
    if ledger and type(body.amount) == "number" then count(ledger, body.request_id, body.amount) end
  end

  function accounts.reading(id) return readings[id] end

  return accounts
end

return M
