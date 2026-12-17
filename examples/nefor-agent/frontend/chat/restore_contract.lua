-- Private to this composition. Lifecycle markers themselves stay unmodified.
return {
  terminal_mag = "frontend.restore_terminal_mag",
  notice = "frontend.restore_notice",
  graph_timeline = "frontend.restore_graph_timeline",
  failed = "frontend.restore_failed",
  identity = function(body)
    return { session_id = body.session_id, producer_id = body.producer_id,
      request_id = body.request_id, resume_id = body.resume_id }
  end,
}
