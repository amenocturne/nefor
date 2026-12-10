-- The bounds this agent runs with. init.lua passes each value to the actors
-- that apply it; nothing below it chooses its own.
return {
  -- What a model sees of tool output. item_limit bounds one result and
  -- continuation_limit everything one continuation carries. The prompts state
  -- both, and basic-tools, the skill tool and the conversation reader's
  -- settlement ingress apply item_limit. The conversation reader's own checks,
  -- the MAG kernel and the tool gate still use the same stock numbers from
  -- libs.model-context-policy, so change these only together with those.
  model_context = { item_limit = 32 * 1024, continuation_limit = 96 * 1024 },
  -- How long startup waits for the processes it needs before giving up.
  -- NEFOR_STARTUP_TIMEOUT_MS overrides it.
  startup_timeout_ms = 10000,
  -- How long one command classification may take before it counts as failed
  -- (the classifier is a local process; `da --ml` loads a model).
  classifier_timeout_ms = 5000,
  -- MAG's writer evidence (runtime/mag-writer-evidence.lua). Longer IDs carry
  -- no evidence; the two counts are how many context reads and flushed rows
  -- are remembered at once.
  writer_evidence = {
    max_id_bytes = 512,
    max_ids_per_read = 64,
    remembered_reads = 32,
    remembered_receipts = 256,
  },
}
