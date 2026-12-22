-- Translation between the shared messages and a chatgpt-provider process. It
-- speaks openai-provider's messages, and adds compaction, the web tools and
-- the account's limits.

local tool_protocol = require("nefor.tool_protocol")
local message_type = require("nefor.message_type").new
local oa = require("openai-provider")
local tool = require("libs.tool")

local function field(label, source, path, kind, omit)
  return {
    label = label,
    select = { source = source, path = path },
    kind = kind,
    omit = omit,
  }
end

local function composed_primary(parts)
  return { parts = parts }
end

local function literal(text)
  return { text = text }
end

local function content_display(label, primary, fields)
  return {
    compact = {
      label = label,
      primary = type(primary) == "string"
        and field(primary, "args", primary, "scalar", "missing") or primary,
    },
    expanded = { label = label, fields = fields },
    result = {
      kind = "content",
      fields = {
        {
          label = "text",
          select = { source = "result", path = "text" },
          kind = "text",
          omit = "missing",
          max_lines = 40,
          max_bytes = 12000,
        },
        field("results", "result", "results", "structured", "missing"),
      },
    },
    lifecycle = "delayed",
  }
end

local function query_schema()
  return {
    type = "object",
    properties = {
      query = { type = "string", minLength = 1, description = "Search query." },
      recency_days = {
        type = "integer", minimum = 0,
        description = "Only include results from this many recent days.",
      },
      domains = {
        type = "array",
        items = { type = "string", minLength = 1 },
        description = "Optional domain allowlist.",
      },
    },
    required = { "query" },
    additionalProperties = false,
  }
end

local function object_schema(properties, required)
  return {
    type = "object",
    properties = properties,
    required = required,
    additionalProperties = false,
  }
end

local citation_guidance = " When citing web sources in a user-facing answer, use regular Markdown links with URLs returned by these tools. Raw OpenAI citation markers are not rendered in this interface, so do not use them as citations. Keep opaque source IDs for tool navigation."

-- Model-facing definitions for the routed web reads. Argument validation is
-- the constructor's closed-schema check; `handle(name, args, call)` only lowers
-- already-valid arguments into the private provider command.
local function definitions(handle)
  local function define(spec)
    spec.execution = { kind = "routed" }
    local name = spec.name
    -- Web reads change nothing: safe for every caller.
    spec.permission = "ReadOnly"
    spec.approval = {
      ReadOnly = { decide = "safe", describe = tool.nothing },
      Default = { decide = "safe", describe = tool.nothing },
    }
    spec.prepare = tool.nothing
    spec.execute = function(args, call) return handle(name, args, call) end
    return tool.define(spec)
  end
  return {
    define {
      name = "web_search",
      description = "Search the public web. Use separate calls for separate queries." .. citation_guidance,
      parameters = query_schema(),
      display = content_display("web search", "query", {
        field("query", "args", "query", "scalar", "missing"),
        field("recency days", "args", "recency_days", "scalar", "missing"),
        field("domains", "args", "domains", "list", "missing"),
      }),
    },
    define {
      name = "web_open",
      description = "Open a URL or web result reference, optionally near a zero-indexed line number." .. citation_guidance,
      parameters = object_schema({
        url = { type = "string", minLength = 1, description = "URL or web result reference." },
        line = { type = "integer", minimum = 0, description = "Optional zero-indexed line number." },
      }, { "url" }),
      display = content_display("web open page",
        field("page", "args", "url", "path", "missing"), {
        field("page", "args", "url", "path", "missing"),
        field("line (zero-indexed)", "args", "line", "scalar", "missing"),
      }),
    },
    define {
      name = "web_click",
      description = "Open a numbered link from a URL or provider-issued web result reference." .. citation_guidance,
      parameters = object_schema({
        url = { type = "string", minLength = 1, description = "URL or web result reference." },
        link = { type = "integer", minimum = 0, description = "Numbered link from the opened page." },
      }, { "url", "link" }),
      display = content_display("web click", composed_primary({
        field("target", "args", "url", "path", "missing"),
        literal(" link "),
        field("link", "args", "link", "scalar", "missing"),
      }), {
        field("page", "args", "url", "path", "missing"),
        field("link", "args", "link", "scalar", "missing"),
      }),
    },
    define {
      name = "web_find",
      description = "Find text within a URL or provider-issued web result reference." .. citation_guidance,
      parameters = object_schema({
        url = { type = "string", minLength = 1, description = "URL or web result reference." },
        pattern = { type = "string", minLength = 1, description = "Text to find." },
      }, { "url", "pattern" }),
      display = content_display("web find", composed_primary({
        literal("“"),
        field("pattern", "args", "pattern", "scalar", "missing"),
        literal("” in "),
        field("target", "args", "url", "path", "missing"),
      }), {
        field("pattern", "args", "pattern", "scalar", "missing"),
        field("page", "args", "url", "path", "missing"),
      }),
    },
    define {
      name = "web_image_search",
      description = "Search the public web for images. This remains an image query on the provider wire." .. citation_guidance,
      parameters = query_schema(),
      display = content_display("web image search", "query", {
        field("query", "args", "query", "scalar", "missing"),
        field("recency days", "args", "recency_days", "scalar", "missing"),
        field("domains", "args", "domains", "list", "missing"),
      }),
    },
    define {
      name = "web_screenshot",
      description = "Request a zero-indexed PDF page screenshot. Open the PDF with web_open first, then pass the provider-issued PDF reference returned in its output; direct PDF URLs may not resolve. The endpoint currently returns plaintext and opaque references, not proven image media." .. citation_guidance,
      parameters = object_schema({
        url = { type = "string", minLength = 1, description = "Provider-issued PDF reference returned by web_open." },
        page = { type = "integer", minimum = 0, description = "Zero-indexed PDF page number." },
      }, { "url", "page" }),
      display = content_display("web screenshot", composed_primary({
        field("target", "args", "url", "path", "missing"),
        literal(" page "),
        field("page", "args", "page", "scalar", "missing"),
      }), {
        field("page reference", "args", "url", "path", "missing"),
        field("page (zero-indexed)", "args", "page", "scalar", "missing"),
      }),
    },
  }
end

local WEB_COMMANDS = {
  web_search = "search_query",
  web_image_search = "image_query",
  web_open = "open",
  web_click = "click",
  web_find = "find",
  web_screenshot = "screenshot",
}

-- Lower schema-validated arguments into the provider's command shape.
local function lower_operation(name, args)
  if name == "web_search" or name == "web_image_search" then
    return { q = args.query, recency = args.recency_days, domains = args.domains }
  end
  if name == "web_open" then return { ref_id = args.url, lineno = args.line } end
  if name == "web_click" then return { ref_id = args.url, id = args.link } end
  if name == "web_find" then return { ref_id = args.url, pattern = args.pattern } end
  return { ref_id = args.url, pageno = args.page }
end

-- The IDs under which the provider groups one agent's web requests.
local function stable_scope(invocation)
  local scope = {}
  for _, key in ipairs({ "conversation_id", "root_conversation_id", "run_scope", "session_id" }) do
    scope[key] = invocation[key]
  end
  return next(scope) and scope or nil
end

local COMPACTION_FORMAT = "chatgpt.responses.compaction.v1"

local function translator(name)
  local t = oa.translator(name)
  local kinds, prefix = t.kinds, name .. "."
  kinds.web_request = prefix .. "web.request"
  kinds.web_cancel = prefix .. "web.cancel"
  kinds.web_result = prefix .. "web.result"
  kinds.compaction_request = prefix .. "compaction.request"
  kinds.compaction_cancel = prefix .. "compaction.cancel"
  kinds.compaction_result = prefix .. "compaction.result"
  kinds.compaction_retry = prefix .. "compaction.retry"

  -- Only the model that made a checkpoint can read it.
  local function usable(checkpoint, model)
    return checkpoint.provider == name and checkpoint.model == model
      and checkpoint.format == COMPACTION_FORMAT and #(checkpoint.artifact.items or {}) > 0
  end

  -- What to send of a conversation: all its messages, or a checkpoint and the
  -- messages after the ones it stands for.
  local function model_input(context, model)
    local checkpoint = context.compaction and context.compaction.checkpoint
    if checkpoint and usable(checkpoint, model) then return context.tail_messages, checkpoint end
    return context.messages
  end

  function t.complete(request, context)
    local source, checkpoint = model_input(context, request.model)
    local messages, err = oa.context_messages(source)
    if not messages then return nil, err end
    local body = message_type(kinds.completion_request)(request)
    if checkpoint then
      body.conversation_context = { compaction = { checkpoint = checkpoint }, tail_messages = messages }
    else
      body.messages = messages
    end
    return body
  end

  t.compaction_capability = function() return { kind = "supported" } end

  function t.compact_context(input)
    local request = input.request
    local source, checkpoint = model_input(input.context, request.model)
    local messages, err = oa.context_messages(source)
    if not messages then return nil, err end
    return {
      kind = kinds.compaction_request, request_id = request.request_id,
      conversation_id = request.conversation_id, model = request.model, trigger = request.trigger,
      provider_options = request.provider_options,
      model_context_artifact = checkpoint and checkpoint.artifact, messages = messages,
    }
  end

  -- The checkpoint a compaction ended with, or `nil, err`.
  function t.compaction_checkpoint(body, request)
    if body.error then return nil, body.error end
    local checkpoint = { provider = name, model = body.model, format = COMPACTION_FORMAT,
      artifact = body.model_context_artifact or {} }
    if usable(checkpoint, request.model) then return checkpoint end
    return nil, { code = "compaction_checkpoint_invalid", message = "Native checkpoint is incompatible or empty" }
  end

  function t.cancel_compaction(request_id)
    return { kind = kinds.compaction_cancel, request_id = request_id }
  end

  -- The web tools. `handle` lowers a valid call into the web request that
  -- `inbound` then returns for the process. Invalid arguments are answered by
  -- the tool source and never get here.
  local web_request
  local function handle(tool_name, args, call)
    local body = call.request
    local invocation = body.invocation or {}
    if invocation.provider and invocation.provider ~= name then
      return call.err("routed web tools owned by `" .. name
        .. "` cannot execute an invocation for provider `" .. invocation.provider .. "`")
    end
    web_request = {
      kind = kinds.web_request,
      id = call.id,
      caller_id = body.caller_id,
      invoking_from = body.from,
      name = tool_name,
      model = body.model or invocation.model,
      scope = stable_scope(invocation),
      invocation = body.invocation,
      settings = { allowed_callers = { "direct" }, external_web_access = true },
      commands = { [WEB_COMMANDS[tool_name]] = { lower_operation(tool_name, args) } },
    }
  end
  t.tool_source = tool.source { name = name, tools = definitions(handle) }

  local prepare_kind = tool_protocol.addressed(name, tool_protocol.prepare).kind
  local invoke_kind = tool_protocol.addressed(name, tool_protocol.invoke).kind
  local cancel_kind = tool_protocol.addressed(name, tool_protocol.cancel).kind
  local base_inbound, base_outbound = t.inbound, t.outbound

  function t.inbound(env)
    local body = env.body
    if body.kind == prepare_kind then
      -- The tool source answers what the call means; nothing runs yet.
      t.tool_source.prepare(body)
      return nil
    elseif body.kind == invoke_kind then
      web_request = nil
      t.tool_source.invoke(body)
      return web_request
    elseif body.kind == cancel_kind then
      local call = t.tool_source.cancel(body)
      local request = call and call.request
      if not request or not request.invocation then return nil end
      return { kind = kinds.web_cancel, id = body.id, caller_id = request.caller_id,
        invoking_from = request.from, model = request.model or request.invocation.model,
        invocation = request.invocation }
    end
    return base_inbound(env)
  end

  function t.outbound(env)
    local body = env.body
    if body.kind ~= kinds.web_result then return base_outbound(env) end
    t.tool_source.result(body.id, { output = body.output, provider_state = body.provider_state,
      error = body.error or not body.output and "web result missing output" or nil })
  end

  return t
end

-- The provider's account snapshot (`chatgpt.usage.updated`) as a usage
-- reading: the plan, each rate-limit window, and the credits.
local function usage_reading(snapshot)
  local windows = {}
  for _, entry in ipairs({
    { key = "primary_window", id = "primary" },
    { key = "secondary_window", id = "secondary" },
  }) do
    local window = snapshot.rate_limit and snapshot.rate_limit[entry.key]
    if type(window) == "table" then
      windows[#windows + 1] = { id = entry.id,
        used_percent = window.used_percent,
        window_seconds = window.limit_window_seconds,
        reset_at = window.reset_at }
    end
  end
  return { kind = "subscription", plan = snapshot.plan_type,
    windows = windows, credits = snapshot.credits }
end

return { translator = translator, usage_reading = usage_reading }
