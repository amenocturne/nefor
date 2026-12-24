-- The tools with which an agent looks at the web, through a client that can, such as
-- plugins/chatgpt. What a model is told of them, how their calls are shown, and that they
-- need no approval is said here; what they do is the client's part.

local tool = require("libs.tool")
local tool_display = require("nefor.tool_display")

local M = {}

local CITATIONS = " When citing web sources in a user-facing answer, use regular Markdown links with URLs returned by these tools. Raw OpenAI citation markers are not rendered in this interface, so do not use them as citations. Keep opaque source IDs for tool navigation."

-- Looking at a page changes nothing.
local SAFE = { decide = "safe", describe = tool.nothing }

-- === How a call is shown ===

local function field(label, source, path, kind)
  return tool_display.field(label, source, path, kind, { omit = "missing" })
end

local function argument(label, name, kind)
  return field(label, "args", name, kind or "scalar")
end

local function display(label, primary, fields)
  return {
    compact = { label = label, primary = primary },
    expanded = { label = label, fields = fields },
    result = { kind = "content", fields = {
      tool_display.field("text", "result", "text", "text", { omit = "missing", max_lines = 40, max_bytes = 12000 }),
      field("results", "result", "results", "structured"),
    } },
    lifecycle = "delayed",
  }
end

-- === What the tools take ===

local function arguments(required, properties)
  return { type = "object", properties = properties, required = required, additionalProperties = false }
end

local function text(description)
  return { type = "string", minLength = 1, description = description }
end

local function number_from_zero(description)
  return { type = "integer", minimum = 0, description = description }
end

local PAGE = text("URL or web result reference.")

local function search(name, label, description)
  return {
    name = name, description = description,
    parameters = arguments({ "query" }, {
      query = text("Search query."),
      recency_days = number_from_zero("Only include results from this many recent days."),
      domains = { type = "array", items = { type = "string", minLength = 1 },
        description = "Optional domain allowlist." },
    }),
    display = display(label, argument("query", "query"), {
      argument("query", "query"),
      argument("recency days", "recency_days"),
      argument("domains", "domains", "list"),
    }),
  }
end

local function descriptions()
  return {
    search("web_search", "web search", "Search the public web. Use separate calls for separate queries."),
    {
      name = "web_open",
      description = "Open a URL or web result reference, optionally near a zero-indexed line number.",
      parameters = arguments({ "url" }, { url = PAGE, line = number_from_zero("Optional zero-indexed line number.") }),
      display = display("web open page", argument("page", "url", "path"), {
        argument("page", "url", "path"),
        argument("line (zero-indexed)", "line"),
      }),
    },
    {
      name = "web_click",
      description = "Open a numbered link from a URL or provider-issued web result reference.",
      parameters = arguments({ "url", "link" }, {
        url = PAGE,
        link = number_from_zero("Numbered link from the opened page."),
      }),
      display = display("web click", { parts = {
        argument("target", "url", "path"), { text = " link " }, argument("link", "link"),
      } }, {
        argument("page", "url", "path"),
        argument("link", "link"),
      }),
    },
    {
      name = "web_find",
      description = "Find text within a URL or provider-issued web result reference.",
      parameters = arguments({ "url", "pattern" }, { url = PAGE, pattern = text("Text to find.") }),
      display = display("web find", { parts = {
        { text = "“" }, argument("pattern", "pattern"), { text = "” in " }, argument("target", "url", "path"),
      } }, {
        argument("pattern", "pattern"),
        argument("page", "url", "path"),
      }),
    },
    search("web_image_search", "web image search",
      "Search the public web for images. This remains an image query on the provider wire."),
    {
      name = "web_screenshot",
      description = "Request a zero-indexed PDF page screenshot. Open the PDF with web_open first, then pass the provider-issued PDF reference returned in its output; direct PDF URLs may not resolve. The endpoint currently returns plaintext and opaque references, not proven image media.",
      parameters = arguments({ "url", "page" }, {
        url = text("Provider-issued PDF reference returned by web_open."),
        page = number_from_zero("Zero-indexed PDF page number."),
      }),
      display = display("web screenshot", { parts = {
        argument("target", "url", "path"), { text = " page " }, argument("page", "page"),
      } }, {
        argument("page reference", "url", "path"),
        argument("page (zero-indexed)", "page"),
      }),
    },
  }
end

local function definitions(run, cancel)
  local defined = {}
  for i, spec in ipairs(descriptions()) do
    defined[i] = tool.define {
      name = spec.name, description = spec.description .. CITATIONS,
      parameters = spec.parameters, display = spec.display, execution = { kind = "routed" },
      permission = "ReadOnly", approval = { ReadOnly = SAFE, Default = SAFE }, prepare = tool.nothing,
      execute = function(args, call) run(spec.name, args, call) end,
      cancel = cancel,
    }
  end
  return defined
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
