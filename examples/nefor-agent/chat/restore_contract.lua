-- Private to this composition. Lifecycle markers themselves stay unmodified.
return {
  notice = "frontend.restore_notice",
  failed = "frontend.restore_failed",
  identity = function(body)
    return { session_id = body.session_id, producer_id = body.producer_id,
      request_id = body.request_id, resume_id = body.resume_id }
  end,
}
