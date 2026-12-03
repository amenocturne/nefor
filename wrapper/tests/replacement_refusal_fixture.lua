-- Loaded only as the engine entrypoint of the disposable composed PTY fixture.
local target = os.getenv("FIXTURE_RESUME_TARGET")
local trace = assert(os.getenv("FIXTURE_TRACE"))
local argv = nefor.runtime.argv
local request_id = os.getenv("NEFOR_PRIVATE_SESSION_REQUEST_ID")
local function record(kind, body)
  local f = assert(io.open(trace, "a"))
  assert(f:write(nefor.json.encode { kind = kind, request_id = request_id, body = body }, "\n"))
  assert(f:close())
end
assert(argv[1] == "--channel")
record("boot", argv)
if target and request_id and argv[3] == "--resume" and argv[4] == target then
  -- The supervisor boots us only after a successful old engine exit. Move a
  -- valid fixture journal aside before executing any replacement example config code.
  local path = assert(os.getenv("NEFOR_SESSIONS_DIR")) .. "/" .. target .. ".jsonl"
  assert(os.rename(path, path .. ".moved"))
  record("renamed", target)
  local verified_append, seed_log = nefor.fs.open_verified_append, nefor.engine.seed_log
  nefor.fs.open_verified_append = function(...)
    record("verified_append")
    return verified_append(...)
  end
  nefor.engine.seed_log = function(...)
    record("seed_log")
    return seed_log(...)
  end
end

local send = nefor.engine.send
nefor.engine.send = function(payload, ...)
  local ok, env = pcall(nefor.json.decode, payload)
  local body = ok and type(env) == "table" and env.body
  if type(body) == "table" and type(body.kind) == "string" and
      (body.kind:match("^sessions%.") or body.kind == "chat.input.submit"
       or body.kind:match("%.completion%.request$")) then
    record("bus", { kind = body.kind, from = env.from, session_id = body.session_id,
      producer_id = body.producer_id, request_id = body.request_id, error = body.error,
      text = body.text })
  end
  return send(payload, ...)
end
return dofile(NEFOR_CONFIG_DIR .. "/example-original.lua")
