-- core — aggregator for the multi-consumer protocol primitives.
--
-- Two consumption patterns are both supported by Lua's package
-- resolution after `lua/?.lua;lua/?/init.lua` is on package.path:
--
--   * Bundle:    local core = require("core")
--                core.envelope, core.actor, ...
--   * Granular:  local envelope = require("core.envelope")
--
-- `core/` holds what every consumer of the bus depends on: envelopes, the
-- actor runtime and IDs. Independent generic libs live under `libs/`;
-- plugin-specific helpers live alongside the plugin.

local M = {}
M.envelope       = require("core.envelope")
M.actor          = require("core.actor")
M.ids            = require("core.ids")
M.event          = require("core.event")
return M
