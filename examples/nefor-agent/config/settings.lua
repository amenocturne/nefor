-- What the agent runs with. Everything in this file is yours to change: no other file
-- relies on a value being what it is now. The next session picks it up.
--
-- For one machine only, put the same names in config/local.lua (Git ignores it). It
-- returns a table like this one, with `model` for the model of the chosen provider:
--
--   return { provider = "chatgpt", model = "gpt-5.5", reasoning_effort = "medium" }
--
-- For one start, use the command line: `nefor --model chatgpt/gpt-5.5 --effort low`. What
-- wins, from the weakest: this file, the environment (NEFOR_DEFAULT_PROVIDER,
-- NEFOR_DEFAULT_MODEL, NEFOR_SESSIONS_DIR), config/local.lua, the command line. A setting
-- that is misspelt or can't be right stops the start.
--
-- What else there is to change, each in a file of its own:
--
--   config/providers.lua         where the models are, and how long to wait for them
--   mock-provider/init.lua       what the mock answers to a prompt
--   config/classifier.lua        which commands count as safe
--   prompt-sources/              what the lead and the workers are told
--   tools.lua                    tools of your own
--   mag/lib/nefor/toolsets.json  the tools and approval policy of each named toolset
--   config/mag-authoring.lua     what agents learn about writing workflows
--   frontend/chat/init.lua       the welcome text, @path completion, the status line
--   frontend/chat/keys.lua       what a key does
--   frontend/chat/common.lua     the colors
return {
  -- === The model ===

  -- One of config/providers.lua. The mock answers from a script and needs no account.
  provider = "mock-plugin",
  -- The model to start with, for each provider that can be the one above.
  models = {
    ["mock-plugin"] = "mock-model",
    chatgpt = "gpt-5.6-sol",
  },
  -- How much the model thinks: none, low, medium, high or xhigh. Some services refuse any
  -- effort for a model that can't think. Without this line they aren't told one.
  reasoning_effort = "xhigh",
  -- When a long conversation is shortened by itself, the lead's and that of an agent in a
  -- workflow, which has its own context. { kind = "Disabled" } leaves the lead's to
  -- /compact. With { soft_percent = 60, step_percent = 10, hard_percent = 90 } the model
  -- is told when 60% of its context is used, then at 70% and 80%, and may do it itself;
  -- at 90% it happens. Only ChatGPT can do it. With another provider every request would
  -- fail, so nefor doesn't start with one, and /model shouldn't switch to one.
  compaction_policy = { kind = "Disabled" },

  -- === Skills, sessions and pictures ===

  -- A relative folder is looked up in every project the agent works in.
  skills_folders = { ".claude/skills", ".codex/skills", ".nefor/skills" },
  sessions_folder = nefor.fs.data_root() .. "/sessions",
  -- Ctrl+V with a picture in the clipboard saves it here as a PNG file and writes its path
  -- into the prompt. With false, pictures can't be pasted.
  pasted_images_folder = nefor.fs.data_root() .. "/clipboard-images",

  -- === What needs a question first ===
  --
  -- The toolset decides which calls an agent can make. For example, the lead has
  -- read_file but no write_file, even in /yolo. For a tool it does have, the gate uses
  -- the tool's judgement: /safe asks about "unsure", /auto refuses it, /yolo runs it
  -- and also what is "denied". A ReadOnly agent gets only "safe" in every mode.

  -- For a Default agent, write_file says "safe" in the folder nefor was started in and
  -- in these, "denied" outside. A worker can also write in its own folder, even with
  -- ReadOnly, so it can leave an answer there. Use absolute paths or ~/ here. Symbolic
  -- links are followed first (runtime/files/writes.lua).
  write_folders = {},
  -- Which commands are safe is said in config/classifier.lua.

  -- === Limits ===
  --
  -- How much is too much. Only how long to wait for a model is elsewhere, in
  -- config/providers.lua. config/local.lua can change one of them alone:
  --
  --   limits = { result_bytes = 64 * 1024 }

  limits = {
    -- What a model reads. Everything it reads stays in its context.
    result_bytes = 32 * 1024, -- of one result of a tool or a workflow, and of a file at once;
                              -- a longer result goes to a file, where it can read on
    preview_bytes = 4 * 1024, -- of a tool's result that went to a file
    round_bytes = 96 * 1024,  -- of all results that it gets together
    mentioned_file_bytes = 16 * 1024, -- of a file that you name with @path
    instruction_files = 50,   -- how many AGENTS.md and CLAUDE.md of a project it is told of
    instruction_levels = 4,   -- outside a Git repository, how deep they are searched for below
                              -- the folder it works in; it isn't told of deeper ones

    -- What the programs take on.
    command_output_bytes = 1024 * 1024,   -- of what a command prints, the first and the last half
    edited_file_bytes = 16 * 1024 * 1024, -- the largest file that write_file changes in part
    image_file_bytes = 50 * 1024 * 1024,  -- the largest picture that read_image opens
    sent_image_bytes = 5 * 1024 * 1024,   -- a larger one is made smaller; providers refuse it

    -- When to give up, and how long to wait.
    -- A model can write a tool call whose arguments aren't valid JSON. It is told so and
    -- tries again. After this many such answers in a row, the turn ends with an error.
    invalid_answers = 5,
    -- How often an agent of a workflow may correct an answer that doesn't have its type.
    answer_corrections = 5,
    classifier_ms = 5000, -- for judging one command; the classifier may load a model first

    -- An agent waits this long for a workflow that it starts. Of a longer one it hears later,
    -- and can end its turn or do something else until then.
    quick_workflow_ms = 3000,
    -- An agent that asks how a workflow is doing, and asks the same again within this time,
    -- is refused. It hears of the end by itself, and asking all the time costs tokens.
    status_pause_ms = 60 * 1000,

    remembered_prompts = 50, -- for the up arrow, also after a restart
  },
}
