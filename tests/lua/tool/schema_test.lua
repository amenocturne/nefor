-- What a tool's parameters can be, and what the model reads when it calls the
-- tool with something else.
local schema = require("nefor.json_schema")
local eq, json = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua").eq, nefor.json

for problem, property in pairs { -- a schema that a provider wouldn't take, or that says less than its author thinks
  ["parameters.properties.a uses unsupported keyword `format`"] = '{"type":"string","format":"uri"}',
  ["must declare type, enum, or oneOf"] = '{"description":"untyped"}',
  [".type must be one of"] = '{"type":["string","null"]}',
  ["minimum requires type integer or number"] = '{"type":"string","minimum":1}',
  ["minLength requires type string"] = '{"type":"integer","minLength":1}',
  ["items requires type array"] = '{"type":"string","items":{"type":"string"}}',
  ["minItems must be a non-negative integer"] = '{"type":"array","minItems":-1}',
  ["maximum must be a finite number"] = '{"type":"integer","maximum":null}',
  ["minimum exceeds maximum"] = '{"type":"integer","minimum":5,"maximum":1}',
  ["enum must be a non-empty array"] = '{"type":"string","enum":{}}',
  ["oneOf must be a non-empty array"] = '{"oneOf":{}}',
  ["oneOf[0] uses unsupported keyword `const`"] = '{"oneOf":[{"type":"string","const":"x"}]}',
  [".items must be a schema object"] = '{"type":"array","items":[{"type":"string"}]}',
  [".pattern is not supported"] = '{"type":"string","pattern":"(?=x)"}',
} do
  local ok, err = schema.check { type = "object", properties = { a = json.decode(property) } }
  assert(not ok and err:find(problem, 1, true), problem .. ": " .. tostring(err))
end
for problem, parameters in pairs {
  ["parameters.type must be \"object\""] = '{"type":"string"}',
  ["additionalProperties may only be false"] = '{"type":"object","additionalProperties":{"type":"string"}}',
  ["names undeclared argument `missing`"] = '{"type":"object","properties":{},"required":["missing"]}',
  ["lists `a` twice"] = '{"type":"object","properties":{"a":{"type":"string"}},"required":["a","a"]}',
  ["properties must be an object"] = '{"type":"object","properties":[]}',
} do
  local ok, err = schema.check(json.decode(parameters))
  assert(not ok and err:find(problem, 1, true), problem .. ": " .. tostring(err))
end

local parameters = json.decode [[{ "type": "object", "required": ["file"], "properties": {
  "file": { "type": "string", "pattern": "\\.(mag|json)$", "minLength": 1, "description": "d" },
  "count": { "type": "integer", "minimum": 1, "maximum": 10, "default": 1 },
  "ratio": { "type": "number", "minimum": 0, "maximum": 1 },
  "flag": { "type": "boolean" },
  "scope": { "type": "string", "enum": ["auto", "subfolders"] },
  "argv": { "type": "array", "items": { "type": "string", "minLength": 1 }, "minItems": 1 },
  "name": { "oneOf": [{ "type": "string" }, { "type": "array", "items": { "type": "string" } }] },
  "timeout": { "type": "object", "required": ["present", "milliseconds"],
    "properties": { "present": { "type": "boolean" }, "milliseconds": { "type": "integer", "minimum": 0 } } } } }]]
assert(schema.check(parameters))

for _, args in ipairs {
  '{"file":"a.mag"}', '{"file":"a.mag","name":"skill","count":2.0}',
  '{"file":"a.json","count":3,"ratio":0.5,"flag":true,"scope":"auto","argv":["ls"],"name":["x","y"],"timeout":{"present":false,"milliseconds":0}}',
} do
  eq(schema.validate(parameters, json.decode(args)), nil, args)
end

for args, problem in pairs {
  ['"x"'] = "arguments must be an object, got string", ['[]'] = "arguments must be an object, got array",
  ['{}'] = "missing required argument `file`",
  ['{"file":7}'] = "argument `file` must be a string, got integer",
  ['{"file":""}'] = "argument `file` must be at least 1 character long",
  ['{"file":"notes.txt"}'] = "argument `file` must match pattern `\\.(mag|json)$`",
  ['{"file":"a.mag","run_id":"r"}'] = "unknown argument `run_id`; accepted arguments: file, argv, count, flag, name, ratio, scope, timeout",
  ['{"file":"a.mag","count":"3"}'] = "argument `count` must be an integer, got string",
  ['{"file":"a.mag","count":1.5}'] = "argument `count` must be an integer, got number",
  ['{"file":"a.mag","count":null}'] = "argument `count` must be an integer, got null",
  ['{"file":"a.mag","count":0}'] = "argument `count` must be at least 1, got 0",
  ['{"file":"a.mag","count":11}'] = "argument `count` must be at most 10, got 11",
  ['{"file":"a.mag","ratio":1.5}'] = "argument `ratio` must be at most 1, got 1.5",
  ['{"file":"a.mag","flag":"yes"}'] = "argument `flag` must be a boolean, got string",
  ['{"file":"a.mag","scope":"all"}'] = 'argument `scope` must be one of "auto", "subfolders", got "all"',
  ['{"file":"a.mag","argv":"ls"}'] = "argument `argv` must be an array, got string",
  ['{"file":"a.mag","argv":[]}'] = "argument `argv` must contain at least 1 item, got 0",
  ['{"file":"a.mag","argv":["ls",3]}'] = "argument `argv[1]` must be a string, got integer",
  ['{"file":"a.mag","name":3}'] = "argument `name` must be exactly one of: string or array of string, got integer",
  ['{"file":"a.mag","name":[1]}'] = "argument `name` must be exactly one of: string or array of string, got array",
  ['{"file":"a.mag","timeout":[]}'] = "argument `timeout` must be an object, got array",
  ['{"file":"a.mag","timeout":{"present":true}}'] = "missing required argument `timeout.milliseconds`",
  ['{"file":"a.mag","timeout":{"present":true,"milliseconds":-1}}'] = "argument `timeout.milliseconds` must be at least 0, got -1",
  ['{"file":"a.mag","timeout":{"present":true,"milliseconds":1,"unit":"s"}}'] = "unknown argument `timeout.unit`; accepted in `timeout`: present, milliseconds",
} do
  eq(schema.validate(parameters, json.decode(args)), problem, args)
end

local nothing = { type = "object", properties = {} }
eq(schema.validate(nothing, {}), nil)
eq(schema.validate(nothing, { x = 1 }), "unknown argument `x`; this tool accepts no arguments")
