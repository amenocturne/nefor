-- Shell-style persistent input history. Submitted prompts (NOT every
-- keystroke — only the user-typed text at submit time) live in
-- `state.prompt_history` in-memory and mirror to a single file on disk
-- so they survive nefor restarts. Past INPUT_HISTORY_MAX entries the
-- oldest roll off the disk file the next time we trim.

local common = require("libs.chat.common")

local codec = require("nefor.input_history_codec")

local M = {}

M.INPUT_HISTORY_MAX = 50

local function history_path()
  local root = common.data_root()
  if root == nil then return nil end
  return root .. "/input-history"
end

-- Best-effort `mkdir -p` so the writer can drop the file even on a
-- fresh data-root. The TUI plugin's Lua VM only exposes
-- `nefor.fs.list_dir` (see plugins/nefor-tui/src/fs.rs) — `mkdir_p` is
-- not bridged, so we shell out here. Errors here mean the writer's
-- io.open will fail next, which the writer logs and swallows —
-- history just won't persist this session.
local function ensure_dir()
  local root = common.data_root()
  if root == nil then return end
  os.execute(string.format("mkdir -p %q 2>/dev/null", root))
end

-- Read the on-disk history into the in-memory list shape the rest of
-- chat.lua uses: newest at index 1. The file is written newest-first
-- on every append, so a forward read into a list keeps that order.
-- Caps at INPUT_HISTORY_MAX defensively in case an older nefor wrote
-- beyond the current cap.
function M.load()
  local path = history_path()
  if path == nil then return {} end
  local f = io.open(path, "r")
  if f == nil then return {} end
  local out = {}
  for line in f:lines() do
    if #line > 0 then
      out[#out + 1] = codec.decode_line(line)
      if #out >= M.INPUT_HISTORY_MAX then break end
    end
  end
  f:close()
  return out
end

-- Persist a `history` list. Called after every submit; rewrites the
-- whole file rather than appending + truncating because the file is
-- small (≤ INPUT_HISTORY_MAX lines) and the rewrite is atomic enough
-- for our durability needs (last-session crash loses at most the tail
-- entry — os.rename-style atomic-replace via tmp file is overkill for
-- shell-history-grade data). I/O failure is best-effort.
function M.persist(history)
  local path = history_path()
  if path == nil then return end
  ensure_dir()
  local f = io.open(path, "w")
  if f == nil then return end
  for i = 1, math.min(#history, M.INPUT_HISTORY_MAX) do
    f:write(codec.encode_line(history[i]))
    f:write("\n")
  end
  f:close()
end

return M
