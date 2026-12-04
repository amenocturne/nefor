# jq -se --arg session SESSION --arg request executor-recovery-GENERATION
# Input is the appended suffix only, after independently verifying the exact prefix.
def rows($kind): map(select(.kind == $kind));
map(select(.payload != null) | .payload | fromjson | .body)
| . as $events
| rows("sessions.session_start") as $start
| rows("sessions.resume_done") as $resume
| rows("sessions.flush_request") as $ask
| rows("sessions.flush_done") as $done
| all([$start, $resume, $ask, $done][]; length == 1)
  and all([$start, $resume, $ask, $done][]; .[0].session_id == $session)
  and ($start[0].from_resume == true and ($start[0].resume_id | type == "string" and length > 0))
  and ($start[0].request_id == $request and $resume[0].request_id == $request
       and $resume[0].resume_id == $start[0].resume_id)
  and ($start[0].producer_id | type == "string" and length > 0)
  and all([$resume, $ask, $done][]; .[0].producer_id == $start[0].producer_id)
  and ($ask[0].request_id | type == "string" and length > 0)
  and ($done[0].request_id == $ask[0].request_id and $done[0].error == null)
  and (($events | map(.kind) | index("sessions.session_start")) < ($events | map(.kind) | index("sessions.resume_done")))
  and (($events | map(.kind) | index("sessions.resume_done")) < ($events | map(.kind) | index("sessions.flush_request")))
  and (($events | map(.kind) | index("sessions.flush_request")) < ($events | map(.kind) | index("sessions.flush_done")))
  and all($events[]; (.kind as $kind | ["chat.input.submit", "agentic_loop.run_start", "conversation.provider.invoke", "tool.invoke"] | index($kind)) == null)
