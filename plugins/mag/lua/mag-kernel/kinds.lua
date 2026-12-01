-- Reserved actor-to-kernel signals; bus events live in nefor.graph_protocol.

local M = {
  -- Kernel-synthesized completion status (docs/ir.md, Firing). A factory never
  -- returns or declares these; the kernel emits them when applying a completion.
  Unit = "mag.Unit", -- successful completion (a pure dependency edge, C -> A)
  Failed = "mag.Failed", -- a suffered failure the kernel synthesizes

  -- Reserved emit acks an actor sends through its emitter (routing intercepts).
  ready = "mag.ready", -- readiness confirm (emitted in construct, at first activation)
  busy = "mag.busy", -- start an activity window without another graph firing
  complete = "mag.complete", -- deferred-activation success (async completion / drain flush)
  failed = "mag.failed", -- deferred-activation failure (async completion)

  -- The sink's terminal signal is distinct from the run_complete bus event.
  RunComplete = "mag.RunComplete",
}

return M
