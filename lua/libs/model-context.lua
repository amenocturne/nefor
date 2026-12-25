-- Gives long texts the room that a request to a model has for them.
--
-- Of a text that is too long, such as the output of a tool, the model reads the first three
-- quarters and the last quarter of its room, and between them how much is left out and where
-- all of it is. How much one text gets at most, and all texts that go into one request
-- together, is up to the config.
--
-- An entry is { value, original_size, output_path }. A `value` that isn't text is read as
-- JSON. When only the two ends of a long text were kept (`prepare_text`), `original_size` is
-- how many bytes it had. `output_path` is the file with all of it, if there is one.

local image = require("nefor.image_media")
local utf8_prefix = require("nefor.utf8_prefix")

local M = {}

local EXPLANATION = [[## Bounded model context

Model-visible MAG and tool-result content is bounded to %d bytes per result and %d bytes combined in one continuation. If a truncation marker names a persisted output path, use its omitted zero-based half-open byte range `[start, end)` to retrieve bytes with `read_file(path=<canonical path>, offset=start, max_bytes=end-start)`. If the marker says full output is unavailable, there is no file to read.
]]

local function as_text(value)
  if type(value) == "string" then return value end
  return nefor.json.encode(value) or ""
end

-- The first bytes and the last ones, without a part of a character.
local function head_of(text, bytes)
  return (utf8_prefix.take(text, bytes))
end

local function tail_of(text, bytes)
  local start = #text - bytes + 1
  while start <= #text and text:byte(start) >= 0x80 and text:byte(start) < 0xC0 do start = start + 1 end
  return text:sub(start)
end

-- === One text ===

local function note(size, first, last, path)
  local where = path and "Full output: " .. path or "Full output is unavailable (no persisted output path)."
  return ("\n\n[output truncated: original %d bytes; omitted %d bytes at zero-based half-open range [%d, %d). %s]\n\n")
    :format(size, last - first, first, last, where)
end

-- `text` in `budget` bytes. `size` is how long it was, if these are only its ends.
local function render(text, budget, path, size)
  size = size or #text
  if size <= budget then return text end
  local kept, shown = budget, nil
  -- The note says which bytes are left out. How many digits that takes depends on how many
  -- are left out, and that depends on how long the note is; so try until it fits.
  for _ = 1, 8 do
    local room = math.max(0, budget - #note(size, kept, size, path))
    local for_tail = room - room * 3 // 4
    local head, tail = head_of(text, room - for_tail), tail_of(text, for_tail)
    kept = #head + #tail
    shown = head .. note(size, #head, size - #tail, path) .. tail
    if #shown <= budget then return shown end
  end
  -- Not even the note fits, because of a very long path.
  return head_of(shown, budget)
end

-- One text in the room that it has got (`project_tool_contents`).
function M.render_tool_text_at_budget(entry, budget)
  return render(as_text(entry.value), budget, entry.output_path, entry.original_size)
end

-- === Several texts in one request ===

-- How many of the `total` bytes each text gets. All get the same, and what a short one
-- doesn't need goes to the others.
local function share_out(sizes, total)
  local budgets, long = {}, {}
  for i in ipairs(sizes) do long[i] = i end
  repeat
    local before, share, longer = #long, total // math.max(1, #long), {}
    for _, i in ipairs(long) do
      if sizes[i] <= share then
        budgets[i], total = sizes[i], total - sizes[i]
      else
        longer[#longer + 1] = i
      end
    end
    long = longer
  until #long == before or #long == 0
  for n, i in ipairs(long) do
    budgets[i] = total // #long + (n <= total % #long and 1 or 0)
  end
  return budgets
end

-- `limits` has `result_bytes`, the most of one text, and `round_bytes`, of all that go into
-- one request.
function M.new(limits)
  local context = {}

  -- The two ends of a long text and how long it was, or a short text as it is. The ends are
  -- as much as any room would show of it, so nobody has to keep more.
  function context.prepare_text(value)
    local text = as_text(value)
    if #text <= limits.result_bytes then return text end
    local head = limits.result_bytes * 3 // 4
    return head_of(text, head) .. tail_of(text, limits.result_bytes - head), #text
  end

  local function fit(entries, keep_values)
    local texts, sizes, shown = {}, {}, {}
    for i, entry in ipairs(entries) do
      texts[i] = as_text(entry.value)
      sizes[i] = entry.original_size or #texts[i]
    end
    local wanted = {}
    for i, size in ipairs(sizes) do wanted[i] = math.min(size, limits.result_bytes) end
    local budgets = share_out(wanted, limits.round_bytes)
    for i, entry in ipairs(entries) do
      if keep_values and sizes[i] <= budgets[i] then shown[i] = entry.value
      else shown[i] = render(texts[i], budgets[i], entry.output_path, sizes[i]) end
    end
    return shown, budgets
  end

  -- What the model reads of each entry. With `keep_values`, a value that fits stays a value.
  function context.project(entries, keep_values)
    return (fit(entries, keep_values))
  end

  -- The same for results of tools, some of which can be images: those stay as they are, and
  -- take no room. Returns also how much each got, so that one can be made again alone.
  function context.project_tool_contents(entries)
    local shown, budgets, texts, place = {}, {}, {}, {}
    for i, entry in ipairs(entries) do
      if image.is_image(entry.value) then
        shown[i] = entry.value
      else
        texts[#texts + 1], place[#place + 1] = entry, i
      end
    end
    local contents, shares = fit(texts)
    for n, i in ipairs(place) do shown[i], budgets[i] = contents[n], shares[n] end
    return shown, budgets
  end

  -- A prompt that says so: before its section on tools, or at the end if there is none.
  function context.explain_in(prompt)
    local said = EXPLANATION:format(limits.result_bytes, limits.round_bytes)
    local tools_at = prompt:find("\n## Tools\n", 1, true)
    if not tools_at then return prompt .. "\n\n" .. said end
    return prompt:sub(1, tools_at - 1) .. "\n\n" .. said .. prompt:sub(tools_at)
  end

  return context
end

return M
