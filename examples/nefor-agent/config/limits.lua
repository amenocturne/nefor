-- Timeouts this example passes to its startup and classifier.
return {
  -- How long startup waits for the processes it needs before giving up.
  -- NEFOR_STARTUP_TIMEOUT_MS overrides it.
  startup_timeout_ms = 10000,
  -- How long one command classification may take before it counts as failed
  -- (the classifier is a local process; `da --ml` loads a model).
  classifier_timeout_ms = 5000,
}
