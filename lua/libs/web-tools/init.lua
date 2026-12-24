-- The tools with which an agent looks at the web, through a client that can, such as
-- plugins/chatgpt. What a model is told of them, how their calls are shown, and that they
-- need no approval is said here; what they do is the client's part.

local tool = require("libs.tool")

local M = {}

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

local function definitions(run, cancel)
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
    spec.execute = function(args, call) run(name, args, call) end
    spec.cancel = cancel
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

-- The source of the tools. `client` has a function for each, called like the tool, and works
-- with the models of `provider`: an agent on another model can't use them.
function M.source(provider, client)
  local running = {} -- by the call's ID: what the client returned
  local source

  local function run(name, args, call)
    local invocation = call.request.invocation or {}
    if invocation.provider and invocation.provider ~= provider then
      return call.err(("%s works only with the models of `%s`, and this agent has one of `%s`"):format(
        name, provider, invocation.provider))
    end
    local request = {
      model = call.request.model or invocation.model,
      -- What one call finds, the others of the conversation can open.
      conversation = invocation.conversation_id or invocation.root_conversation_id or invocation.session_id,
    }
    for key, value in pairs(args) do request[key] = value end
    running[call.id] = client[name](client, request, function(found, err)
      running[call.id] = nil
      -- Also for a cancelled call: whoever cancelled it waits for its result.
      source.result(call.id, {
        output = found and { text = found.text, results = found.results },
        provider_state = found and found.encrypted_output and { encrypted_output = found.encrypted_output },
        error = err and (err.code == "cancelled" and "web request cancelled" or err.message),
      })
    end)
  end

  local function cancel(call)
    if running[call.id] then running[call.id]:cancel() end
  end

  source = tool.source { name = provider .. "-web", tools = definitions(run, cancel) }
  return source
end

return M
