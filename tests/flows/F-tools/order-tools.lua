-- Staged as the example agent's read-only-tools config for the ordering turn only.
local tool = require('libs.tool')
local display = require('nefor.tool_display')
local source = require('libs.read-only-tools')
local payload = {violet = 'violet order payload', copper = 'copper order payload', amber = 'amber order payload'}
local settle_violet, copper_done, amber_done

local function settle(color, call)
  if color == 'copper' then call.err(payload[color]) else call.ok(payload[color]) end
  assert(call.settled(), 'fixture tool did not settle: ' .. color)
  -- Write the receipt after submitting the result, not before it. This file
  -- records source settlement independently of the provider's next request.
  -- The executor refuses subprocesses from Lua; append with io instead.
  local receipts = assert(io.open(assert(os.getenv('NEFOR_FLOW_WORKSPACE')) .. '/order-settled.txt', 'a'))
  assert(receipts:write(color, '\n'))
  assert(receipts:close())
end

return {
  context = function() return '' end,
  project_notice = function() return function() end end,
  deferred_project_notice = function() return nil end,
  build = function(_, gate, instruction_cwd, actions)
    return source.build {
      gate = gate,
      instruction_cwd = instruction_cwd,
      instruction_actions = actions or 'actions',
      skills_dir = instruction_cwd .. '/skills',
      include = {'discover_instruction_files', 'skill'},
      extra_tools = {tool.define {
        name = 'order_probe',
        description = 'Settle a fixture probe and record its receipt.',
        parameters = {type = 'object', properties = {
          color = {type = 'string', enum = {'violet', 'copper', 'amber'}},
        }, required = {'color'}, additionalProperties = false},
        display = {
          compact = {label = 'order probe'},
          expanded = {label = 'order probe', fields = display.fields({})},
          result = {kind = 'content', fields = display.fields({})},
        },
        permission = "ReadOnly",
        approval = {
          ReadOnly = {decide = {'denied', 'writes a fixture receipt'}, describe = 'The probe writes a fixture receipt.'},
          Default = {decide = 'safe', describe = tool.nothing},
        },
        prepare = tool.nothing,
        execute = function(args, call)
          local color = args.color
          -- Violet remains pending until both later calls have settled. No
          -- timer or scheduling assumption decides when to release it.
          if color == 'violet' then
            settle_violet = function() settle(color, call) end
          else
            settle(color, call)
            if color == 'copper' then copper_done = true else amber_done = true end
          end
          if settle_violet and copper_done and amber_done then
            settle_violet()
            settle_violet = nil
          end
        end,
      }},
    }
  end,
}
