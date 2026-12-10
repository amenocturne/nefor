-- Config-side widget library. Widgets render bus-agnostic UI primitives the
-- consumer composes into their own surface — they take data via opts and
-- zero-arg source functions; they never reach into I/O.

local M = {}

M.util = require("libs.tui.util")

M.widget = {
  prompt    = require("libs.tui.widget.prompt"),
  chat      = require("libs.tui.widget.chat"),
  text_pane = require("libs.tui.widget.text_pane"),
  popup     = require("libs.tui.widget.popup"),
  picker    = require("libs.tui.widget.picker"),
  toast     = require("libs.tui.widget.toast"),
}

return M
