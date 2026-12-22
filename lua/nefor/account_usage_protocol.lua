-- What a provider account has used: a plan's limits or a session's cost.
-- `query` names the accounts to read, as `{ usage_ids }`; each provider answers
-- for the ones it knows. `values` carries `{ values = { { usage_id, usage } } }`,
-- as an answer or whenever a value changes, so a reader keeps the latest.
local message = require("nefor.message_type").new

return {
  query = message("account_usage.query"),
  values = message("account_usage.values"),
}
