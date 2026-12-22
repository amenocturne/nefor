-- What a provider's accounts have used, answered by the provider's actor.
--
-- There are two kinds of account. A plan's limits belong to the provider: its
-- process is asked for a reading, and also reports one when it learns of a
-- change. A session's cost is counted here: the process reports what each
-- response cost, and each charge is published once, as is the moment the total
-- can't be told any more. A resumed session reads both again and arrives at
-- the same answer.
--
-- The config describes them in `usage`:
--
--   exposures      { { usage_id, initial } }: every account this provider
--                  answers for, named `<provider>/<account>`.
--   subscription   { usage_id, request_kind, updated_kind, error_kind, extract }:
--                  how to ask the process for the plan's limits, and how to
--                  read its answer.
--   contributions  { { usage_id, extension, currency, event_kind, byok_extension } }:
--                  which field of a response's usage is its price, and the kind
--                  its charge is published as. `byok_extension` names the field
--                  that says the person's own key paid the upstream; the price
--                  is not the whole cost then.

local account_usage = require("nefor.account_usage_protocol")

local M = {}

-- Prices are added as decimal text, because a sum of floats drifts. Returns
-- nil for anything that isn't an amount.
local function decimal(value)
  local text = tostring(value)
  local mantissa, exponent = text:match("^([%d.]+)[eE]([%+%-]?%d+)$")
  local whole, fraction = (mantissa or text):match("^(%d+)%.?(%d*)$")
  if not whole then return nil end
  local digits, point = whole .. fraction, #whole + (tonumber(exponent) or 0)
  if point < 0 then digits, point = ("0"):rep(-point) .. digits, 0 end
  digits = digits .. ("0"):rep(point - #digits)
  whole = digits:sub(1, point):gsub("^0+", "")
  fraction = digits:sub(point + 1):gsub("0+$", "")
  if whole == "" then whole = "0" end
  return fraction == "" and whole or whole .. "." .. fraction
end

local function add(left, right)
  local left_whole, left_fraction = left:match("^(%d+)%.?(%d*)$")
  local right_whole, right_fraction = right:match("^(%d+)%.?(%d*)$")
  local scale = math.max(#left_fraction, #right_fraction)
  left = left_whole .. left_fraction .. ("0"):rep(scale - #left_fraction)
  right = right_whole .. right_fraction .. ("0"):rep(scale - #right_fraction)
  local sum, carry = "", 0
  for place = 1, math.max(#left, #right) do
    local digits = (tonumber(left:sub(-place, -place)) or 0)
      + (tonumber(right:sub(-place, -place)) or 0) + carry
    sum, carry = digits % 10 .. sum, digits // 10
  end
  sum = carry .. sum
  return decimal(sum:sub(1, #sum - scale) .. "." .. sum:sub(#sum - scale + 1))
end

-- A response's price, or the reason its cost can't be told.
local function price(rule, body)
  local extensions = body.usage.extensions or {}
  local amount = decimal(extensions[rule.extension])
  if not amount then return nil, "authoritative_cost_missing" end
  if (body.completion_id or "") == "" then return nil, "missing_completion_id" end
  local byok = extensions[rule.byok_extension or ""]
  if rule.byok_extension and byok ~= false then
    return nil, byok == nil and "byok_status_missing" or "byok_cost_not_supported"
  end
  return amount
end

-- `publish(body)` sends a message from the provider; `deliver(body)` hands one
-- to its process and returns `true`, or `nil, err`.
function M.new(provider, usage, publish, deliver)
  local readings = {} -- the latest reading of each account
  local ledgers = {} -- { rule, charges, total, unknown } of each counted account
  local ledger_by_kind = {}
  local subscription = usage.subscription
  local subscription_asked = false

  for _, exposure in ipairs(usage.exposures or {}) do
    local id = exposure.usage_id
    assert(type(id) == "string" and id:sub(1, #provider + 1) == provider .. "/",
      "provider usage: an account must be named `" .. provider .. "/<account>`")
    assert(not readings[id], "provider usage: duplicate account")
    readings[id] = exposure.initial
  end
  if subscription then
    assert(readings[subscription.usage_id] and subscription.request_kind and subscription.updated_kind
      and subscription.error_kind and subscription.extract, "provider usage: invalid subscription")
  end
  for index, rule in ipairs(usage.contributions or {}) do
    assert(readings[rule.usage_id] and rule.extension and rule.currency and rule.event_kind,
      "provider usage: invalid contribution")
    local ledger = { rule = rule, charges = {} }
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

  -- A total that misses a charge is wrong, so the cost stays unknown for the
  -- rest of the session.
  local function give_up(ledger, reason)
    ledger.unknown = true
    readings[ledger.rule.usage_id] = { kind = "unknown", reason = reason }
  end

  local function publish_unknown(ledger, request_id)
    local rule = ledger.rule
    publish_readings { rule.usage_id }
    publish { kind = rule.event_kind, usage_id = rule.usage_id, request_id = request_id,
      unknown = readings[rule.usage_id].reason }
  end

  -- The one place a charge is counted, whether the process has just reported
  -- it or it was saved in an earlier run. A response is charged once, however
  -- often its usage is reported. Returns whether the charge is new.
  local function count(ledger, completion_id, amount)
    local counted = ledger.charges[completion_id]
    if counted then
      if counted ~= amount then give_up(ledger, "completion_id_conflict") end
      return false
    end
    ledger.charges[completion_id] = amount
    ledger.total = add(ledger.total or "0", amount)
    readings[ledger.rule.usage_id] = { kind = "monetary", amount = ledger.total, currency = ledger.rule.currency }
    return true
  end

  local function subscription_read(reading)
    subscription_asked = false
    readings[subscription.usage_id] = reading
    publish_readings { subscription.usage_id }
  end

  local accounts = {}

  -- The process's own account messages, by kind.
  accounts.from_process = subscription and {
    [subscription.updated_kind] = function(body) subscription_read(subscription.extract(body)) end,
    [subscription.error_kind] = function(body) subscription_read { kind = "unknown", reason = body.message } end,
  } or {}

  -- Answers with what is known. Limits that were never read are asked for, and
  -- published when the process reports them.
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
      subscription_asked = true
      local ok, err = deliver { kind = subscription.request_kind }
      if not ok then subscription_read { kind = "unknown", reason = err.message } end
    end
  end

  -- A usage report for `request`: counts and publishes each charge in it, and
  -- marks the request as charged. One that arrives after a cancel counts too.
  function accounts.charge(request, body)
    for _, ledger in ipairs(ledgers) do
      local rule = ledger.rule
      if not ledger.unknown then
        local amount, missing = price(rule, body)
        if missing then give_up(ledger, missing) end
        local new = amount and count(ledger, body.completion_id, amount)
        if ledger.unknown then
          publish_unknown(ledger, body.request_id)
        elseif new then
          request.charged[rule.usage_id] = true
          publish_readings { rule.usage_id }
          publish { kind = rule.event_kind, usage_id = rule.usage_id, contribution_id = body.completion_id,
            request_id = body.request_id, cancelled = request.cancelled, amount = amount, currency = rule.currency }
        end
      end
    end
  end

  -- A finished request that reported no cost leaves the total short.
  function accounts.require_charge(request, request_id)
    for _, ledger in ipairs(ledgers) do
      if not ledger.unknown and not request.charged[ledger.rule.usage_id] then
        give_up(ledger, "authoritative_usage_missing")
        publish_unknown(ledger, request_id)
      end
    end
  end

  -- A charge saved in an earlier run, or the row saying that the total was
  -- lost. Nobody can have asked yet, so the reading isn't published for each.
  function accounts.restore(body)
    local ledger = ledger_by_kind[body.kind]
    if not ledger or ledger.unknown then return end
    if body.unknown then return give_up(ledger, body.unknown) end
    local amount = decimal(body.amount)
    if amount and body.currency == ledger.rule.currency then
      count(ledger, body.contribution_id, amount)
    else
      give_up(ledger, "malformed_contribution_record")
    end
  end

  -- The process is gone and won't answer.
  function accounts.process_lost()
    if subscription_asked then subscription_read { kind = "unknown", reason = "provider_transport_lost" } end
  end

  function accounts.reading(id) return readings[id] end

  return accounts
end

return M
