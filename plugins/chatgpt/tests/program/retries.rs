//! When the program asks again, how long it waits before, and what ends that.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::program::{
    completed, failed, folder, gives, http, kind, kinds, made, said, says, stream, whole, Answer,
    Asked, Program,
};

const QUICK: [&str; 4] = [
    "--response-headers-timeout-ms",
    "1000",
    "--stream-idle-timeout-ms",
    "1000",
];

fn busy() -> Answer {
    http("503 Service Unavailable", "private")
}

fn busy_until(seconds: u32) -> Answer {
    http(
        &format!("503 Service Unavailable\r\nRetry-After: {seconds}"),
        "private",
    )
}

#[tokio::test]
async fn half_an_answer_is_taken_back_and_asked_for_again() {
    let part = || stream(&[said("half")]);
    for (answer, category, status, summary) in [
        (
            busy(),
            "endpoint",
            json!(503),
            "HTTP 503 Service Unavailable",
        ),
        (
            http("429 Too Many Requests", "private"),
            "endpoint",
            json!(429),
            "HTTP 429 Too Many Requests",
        ),
        (
            http("500 Internal Server Error", ""),
            "endpoint",
            json!(500),
            "HTTP 500 Internal Server Error",
        ),
        // The connection closes, or no answer ever begins.
        (
            Answer::Whole(String::new()),
            "other",
            Value::Null,
            "could not send the request",
        ),
        (
            Answer::Stuck(String::new()),
            "headers_timeout",
            Value::Null,
            "no response headers after 1000ms",
        ),
        (
            Answer::Whole(part()),
            "clean_eof",
            Value::Null,
            "the answer ended before it was complete",
        ),
        (
            Answer::Cut(part()),
            "body_read",
            Value::Null,
            "could not read the answer",
        ),
        (
            Answer::Stuck(part()),
            "idle_timeout",
            Value::Null,
            "no event for 1000ms",
        ),
        (
            whole(&[said("half"), failed("Our servers are overloaded.")]),
            "semantic",
            Value::Null,
            "the service reported response.failed",
        ),
    ] {
        let mut program = Program::start_with(&QUICK).await;
        let (asked, heard) = program.converse(json!({}), &[answer, says("whole")]).await;
        assert_eq!(asked[0].body, asked[1].body);
        let mut events = heard.iter().filter(|event| kind(event) != "text_delta");
        let mut retry = events.next().unwrap().clone();
        let fields = retry.as_object_mut().unwrap();
        assert!(fields.remove("delay_ms").unwrap().as_u64().unwrap() <= 200);
        assert!(fields.remove("error").unwrap().is_string());
        let mut expected = json!({"kind": "retry", "attempt": 1, "category": category, "message": summary,
            "failure_message": summary});
        if !status.is_null() {
            expected["status"] = status;
        }
        assert_eq!(retry, expected);
        assert_eq!(heard.last().unwrap()["text"], "whole");
        assert_eq!(kind(events.next().unwrap()), "usage");
    }
}

fn thought(text: &str) -> Value {
    json!({"type": "response.reasoning_text.delta", "delta": text})
}

fn message(text: &str) -> Value {
    json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": text}]})
}

/// Thinking can take minutes, and nobody should have to wait for it twice.
#[tokio::test]
async fn what_was_finished_before_an_answer_broke_off_stays() {
    let reasoning = |text: &str| json!({"type": "reasoning", "encrypted_content": text});
    let first = whole(&[
        thought("Why. "),
        made(0, reasoning("one")),
        said("Look. "),
        made(1, message("Look. ")),
        thought("Half a th"),
        said("Half an an"),
    ]);
    let second = whole(&[thought("How."), made(0, reasoning("two")), said("Hal")]);
    let third = whole(&[said("Done."), made(0, message("Done.")), completed()]);
    let mut program = Program::start().await;
    let answers = [first, busy(), second, third];
    let (asked, heard) = program.converse(json!({}), &answers).await;

    let new_input = |asked: &crate::program::Asked| {
        let input = asked.json()["input"].as_array().unwrap().clone();
        input[1..].to_vec()
    };
    let kept = [reasoning("one"), message("Look. ")];
    assert!(new_input(&asked[0]).is_empty());
    assert_eq!(new_input(&asked[1]), kept);
    assert_eq!(new_input(&asked[2]), kept);
    let kept = [&kept[..], &[reasoning("two")]].concat();
    assert_eq!(new_input(&asked[3]), kept);

    // A `retry` takes back everything, so what stays is said again after it.
    let after_retry = |number: usize| {
        let mut retries = heard.iter().enumerate();
        let mut retries = retries.by_ref().filter(|(_, event)| kind(event) == "retry");
        let (place, _) = retries.nth(number).unwrap();
        let texts = heard[place + 1..][..2].iter();
        texts.map(|event| event["text"].clone()).collect::<Vec<_>>()
    };
    assert_eq!(after_retry(0), ["Why. ", "Look. "]);
    assert_eq!(after_retry(1), ["Why. ", "Look. "]);
    assert_eq!(after_retry(2), ["Why. How.", "Look. "]);
    let answer = heard.last().unwrap();
    assert_eq!(answer["text"], "Look. Done.");
    assert_eq!(answer["reasoning"], "Why. How.");
    let items = [&kept[..], &[message("Done.")]].concat();
    assert_eq!(
        answer["provider_context"]["artifact"]["items"],
        json!(items)
    );
}

#[tokio::test]
async fn an_answer_that_breaks_off_after_a_whole_tool_call_ends_there() {
    let call = |id: &str| json!({"type": "function_call", "id": id, "call_id": id, "name": "look", "arguments": "{}"});
    let tools = json!({"tools": [{"name": "look"}]});
    let answer = whole(&[said("Look."), made(0, message("Look.")), made(1, call("c"))]);
    let mut program = Program::start().await;
    let (_, heard) = program.converse(tools, &[answer]).await;
    let expected = ["text_delta", "usage", "tool_call", "completed"];
    assert_eq!(kinds(&heard), expected);
    assert_eq!(heard[2]["id"], "c");
    assert_eq!(heard[3]["finish_reason"], "tool_calls");
    let items = json!([message("Look."), call("c")]);
    assert_eq!(heard[3]["provider_context"]["artifact"]["items"], items);
}

#[tokio::test]
async fn an_answer_with_a_schema_starts_from_nothing() {
    let first = whole(&[said("{}"), made(0, message("{}"))]);
    let mut program = Program::start().await;
    let request = json!({"output_schema": {"type": "object"}});
    let (asked, heard) = program.converse(request, &[first, says("[]")]).await;
    assert_eq!(asked[0].body, asked[1].body);
    assert_eq!(kinds(&heard), ["retry", "usage", "completed"]);
    assert_eq!(heard[2]["text"], "[]");
}

/// The ways that the service says it with `response.failed`, in any field of the error.
#[tokio::test]
async fn an_error_of_the_service_can_pass() {
    let mut program = Program::start().await;
    for error in [
        json!({"code": "server_is_overloaded"}),
        json!({"type": "server_error"}),
        json!({"type": "service_unavailable_error"}),
        json!({"message": "The model is temporarily unavailable."}),
        json!({"message": "Server busy."}),
        json!({"message": "Please try again later."}),
        json!({"message": "An error occurred while processing your request."}),
    ] {
        let failed = json!({"type": "response.failed", "response": {"error": error}});
        let answers = [whole(&[failed]), says("x")];
        let (_, heard) = program.converse(json!({}), &answers).await;
        assert_eq!(kind(&heard[0]), "retry", "{error}");
    }
}

#[tokio::test]
async fn what_would_fail_again_is_not_asked_again() {
    let quota = r#"{"error":{"code":"insufficient_quota"}}"#;
    let hangs = "HTTP/1.1 403 Forbidden\r\nContent-Length: 9\r\n\r\nhalf".to_owned();
    for (answer, category, status, summary, detail) in [
        (
            http("400 Bad Request", "bad input"),
            "endpoint",
            json!(400),
            "HTTP 400 Bad Request",
            "bad input",
        ),
        (
            http("403 Forbidden", "go away"),
            "endpoint",
            json!(403),
            "HTTP 403 Forbidden",
            "go away",
        ),
        // A plan that has nothing left.
        (
            http("429 Too Many Requests", quota),
            "endpoint",
            json!(429),
            "HTTP 429 Too Many Requests",
            quota,
        ),
        (
            Answer::Stuck(hangs),
            "endpoint",
            json!(403),
            "HTTP 403 Forbidden",
            "<response body timed out>",
        ),
    ] {
        let mut program = Program::start_with(&QUICK).await;
        let (_, heard) = program.converse(json!({}), &[answer]).await;
        let expected = json!({
            "kind": "failed", "model": "small", "attempt": 1, "category": category, "status": status,
            "message": format!("{summary}: {detail}"), "failure_message": summary,
        });
        assert_eq!(heard, [expected]);
    }

    let mut program = Program::start().await;
    let answers = [
        busy(),
        whole(&[failed("Your input exceeds the context window.")]),
    ];
    let (_, heard) = program.converse(json!({}), &answers).await;
    assert_eq!(kinds(&heard), ["retry", "usage", "failed"]);
    let expected = json!({
        "kind": "failed", "model": "small", "attempt": 2, "category": "semantic",
        "message": "Your input exceeds the context window.",
        "failure_message": "the service reported response.failed",
    });
    assert_eq!(heard[2], expected);
}

/// A proxy goes on with its comments when the service behind it has gone silent.
#[tokio::test]
async fn comments_are_no_signs_of_life_but_events_are() {
    let progress = json!({"type": "response.in_progress"});
    let progress = format!("data: {progress}\n\n");
    for (sign, passes) in [(": still here\n\n", false), (&progress, true)] {
        let mut program = Program::start_with(&QUICK).await;
        program.ask("1", json!({})).await;
        let mut asked = program.service.asked().await;
        asked.write(&stream(&[])).await;
        let signs = async {
            for _ in 0..15 {
                asked.write(sign).await;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let end = crate::program::frame(&completed());
            asked.answer(&Answer::Whole(end)).await;
            std::future::pending().await
        };
        let event = tokio::select! {
            event = program.hear() => event,
            () = signs => unreachable!(),
        };
        assert_eq!(kind(&event) == "usage", passes, "{event}");
    }
}

/// Codex sends it back too, so that the next attempts reach the same machine.
#[tokio::test]
async fn the_next_attempts_name_the_state_that_the_first_answer_had() {
    let with = |state: &str, answer: &str| {
        Answer::Whole(answer.replacen("\r\n", &format!("\r\nx-codex-turn-state: {state}\r\n"), 1))
    };
    let half = stream(&[said("x")]);
    let end = stream(&[completed()]);
    let mut program = Program::start().await;
    let answers = [
        busy(),
        with("one", &half),
        with("two", &half),
        with("two", &end),
    ];
    let (asked, _) = program.converse(json!({}), &answers).await;
    let states: Vec<_> = asked
        .iter()
        .map(|asked| asked.header("x-codex-turn-state"))
        .collect();
    assert_eq!(states, [None, None, Some("one"), Some("one")]);
    let (asked, _) = program.converse(json!({}), &[says("x")]).await;
    assert_eq!(asked[0].header("x-codex-turn-state"), None);
}

fn refusal(message: &str, field: &str) -> Answer {
    let error = json!({"error": {"message": message, "param": field}});
    http("400 Bad Request", &error.to_string())
}

/// Some models of the plan think, but don't sum it up, and the list doesn't say which.
#[tokio::test]
async fn a_model_that_refuses_a_summary_is_asked_without_it_from_then_on() {
    let unsupported =
        "Unsupported parameter: 'reasoning.summary' is not supported with the 'small' model.";
    let mut program = Program::start().await;
    let request = json!({"reasoning_effort": "low"});
    let answers = [refusal(unsupported, "reasoning.summary"), says("x")];
    let (asked, heard) = program.converse(request.clone(), &answers).await;
    assert_eq!(kinds(&heard), ["text_delta", "usage", "completed"]);
    let mut expected = asked[0].json();
    expected["reasoning"] = json!({"effort": "low"});
    assert_eq!(asked[1].json(), expected);

    let (asked, _) = program.converse(request, &[says("x")]).await;
    assert_eq!(asked[0].json(), expected);

    // Without an effort nothing is left to say.
    let expected = json!({"include": [], "reasoning": null});
    let without_either = |asked: &Asked| {
        let body = asked.json();
        json!({"include": body["include"], "reasoning": body["reasoning"]})
    };
    let (asked, _) = program.converse(json!({}), &[says("x")]).await;
    assert_eq!(without_either(&asked[0]), expected);
    let request = json!({"model": "large"});
    let (asked, _) = program.converse(request, &answers).await;
    assert_eq!(without_either(&asked[1]), expected);
}

/// It isn't asked with another effort: the person has chosen this one.
#[tokio::test]
async fn an_effort_that_the_model_refuses_fails_with_a_code() {
    let mut program = Program::start().await;
    for (message, code) in [
        (
            "Unsupported value: 'none' is not supported with the 'small' model.",
            "effort_unsupported",
        ),
        (
            "Unsupported parameter: 'reasoning.effort' is not supported with this model.",
            "thinking_unsupported",
        ),
    ] {
        let request = json!({"reasoning_effort": "none"});
        let answer = refusal(message, "reasoning.effort");
        let (asked, heard) = program.converse(request, &[answer]).await;
        assert_eq!(asked[0].json()["reasoning"]["effort"], "none");
        assert_eq!(kinds(&heard), ["failed"]);
        assert_eq!(heard[0]["code"], code);
        assert!(heard[0]["message"].as_str().unwrap().contains(message));
    }
}

#[tokio::test]
async fn it_waits_as_long_as_the_service_wants_but_not_for_ever() {
    let mut program = Program::start_with(&["--max-delay-ms", "2000"]).await;
    let started = Instant::now();
    let answers = [busy_until(1), says("x")];
    let (_, heard) = program.converse(json!({}), &answers).await;
    assert_eq!(heard[0]["delay_ms"], 1000);
    assert!(started.elapsed() >= Duration::from_secs(1));

    program.ask("1", json!({})).await;
    program.service.answer(&[busy_until(3600)]).await;
    assert_eq!(program.hear().await["delay_ms"], 2000);
}

#[tokio::test]
async fn a_short_request_gives_up_when_no_answer_comes() {
    let mut program = Program::start_with(&["--short-request-timeout-ms", "200"]).await;
    program.request("limits.read", "1", json!({})).await;
    let _still_open = program.service.asked().await;
    let failed = program.last().await;
    let message = failed["message"].as_str().unwrap();
    assert!(
        message.starts_with("timed out sending the request"),
        "{failed}"
    );
}

/// Clients that failed together must not come back together.
#[tokio::test]
async fn the_waits_are_random_and_can_get_longer() {
    const ATTEMPTS: usize = 4;
    const REQUESTS: usize = 20;
    let mut program = Program::start().await;
    for request in 0..REQUESTS {
        program.ask(&request.to_string(), json!({})).await;
    }
    let mut delays = vec![Vec::new(); ATTEMPTS];
    let Program {
        service, stdout, ..
    } = &mut program;
    let answering = async {
        loop {
            service.answer(&[busy()]).await;
        }
    };
    let hearing = async {
        while delays.iter().any(|delays| delays.len() < REQUESTS) {
            let line = stdout.next_line().await.unwrap().unwrap();
            let retry: Value = serde_json::from_str(&line).unwrap();
            let attempt = retry["attempt"].as_u64().unwrap() as usize;
            // Some are ahead of the others.
            if let Some(delays) = delays.get_mut(attempt - 1) {
                delays.push(retry["delay_ms"].as_u64().unwrap());
            }
        }
    };
    tokio::select! {
        () = answering => {}
        () = hearing => {}
    }
    for (attempt, delays) in delays.iter().enumerate() {
        let limit = 200 << attempt;
        assert_eq!(delays.len(), REQUESTS);
        assert!(delays.iter().all(|delay| *delay <= limit), "{delays:?}");
        assert!(delays.iter().any(|delay| *delay > limit / 2), "{delays:?}");
        assert!(delays.iter().any(|delay| *delay < limit / 2), "{delays:?}");
    }
}

#[tokio::test]
async fn a_cancel_ends_one_request_and_closes_its_connection() {
    let mut program = Program::start().await;
    program.ask("one", json!({})).await;
    let mut one = program.service.asked().await;
    program.ask("two", json!({})).await;
    let mut two = program.service.asked().await;
    one.write(&stream(&[said("x")])).await;
    assert_eq!(program.hear().await["request_id"], "one");

    program.cancel("one").await;
    let cancelled = json!({"kind": "cancelled", "request_id": "one"});
    assert_eq!(program.hear().await, cancelled);
    one.is_closed().await;

    two.answer(&says("y")).await;
    assert_eq!(program.hear().await["request_id"], "two");
    assert_eq!(program.last().await["text"], "y");
}

#[tokio::test]
async fn a_request_can_be_cancelled_while_it_waits_for_the_next_attempt() {
    let mut program = Program::start().await;
    program.ask("1", json!({})).await;
    program.service.answer(&[busy_until(20)]).await;
    assert_eq!(kind(&program.hear().await), "retry");
    program.cancel("1").await;
    assert_eq!(program.hear_all().await, [json!({"kind": "cancelled"})]);
    program.service.is_quiet().await;
}

/// They wait at least half a second, because a failed attempt was not a quick one.
#[tokio::test]
async fn the_models_and_a_compaction_are_asked_for_again() {
    let least = Duration::from_millis(500);
    let mut program = Program::start().await;
    program.request("models.list", "1", json!({})).await;
    let started = Instant::now();
    let models = gives(json!({"models": []}));
    program.service.answer(&[busy(), models]).await;
    assert!(started.elapsed() >= least);
    assert_eq!(kinds(&program.hear_all().await), ["completed"]);

    let messages = json!([{"role": "user", "content": "hi"}]);
    let request = json!({"model": "small", "messages": messages});
    let sealed = json!({"type": "compaction", "encrypted_content": "sealed"});
    program.request("compaction.request", "2", request).await;
    let half = || whole(&[made(0, sealed.clone())]);
    let end = whole(&[made(0, sealed.clone()), completed()]);
    program.service.answer(&[busy_until(2), half()]).await;
    let first = program.hear().await;
    assert_eq!(first["delay_ms"], 2000);
    assert_eq!(first["status"], 503);
    assert_eq!(program.hear().await["attempt"], 2);
    program.service.answer(&[end]).await;
    assert_eq!(program.last().await["checkpoint"], json!([sealed]));

    for kind in ["models.list", "limits.read"] {
        program.request(kind, "3", json!({})).await;
        program.service.answer(&[http("403 Forbidden", "no")]).await;
        let failed = program.last().await;
        assert_eq!(failed["message"], "HTTP 403 Forbidden: no");
    }
}

#[tokio::test]
async fn a_timeout_that_ends_every_request_is_refused() {
    let folder = folder(None);
    let mut command = crate::program::command("http://localhost", &folder);
    let help = crate::program::spawn(command.arg("--help"));
    let help = help.wait_with_output().await.unwrap();
    let help = String::from_utf8(help.stdout).unwrap();
    for usual in [
        "https://chatgpt.com/backend-api/codex",
        "10000",
        "30000",
        "120000",
        "300000",
    ] {
        assert!(help.contains(&format!("[default: {usual}]")), "{help}");
    }
    for option in [
        "--response-headers-timeout-ms",
        "--stream-idle-timeout-ms",
        "--connect-timeout-ms",
        "--short-request-timeout-ms",
    ] {
        for value in ["0", "soon"] {
            let mut command = crate::program::command("http://localhost", &folder);
            let mut child = crate::program::spawn(command.args([option, value]));
            assert_eq!(child.wait().await.unwrap().code(), Some(2));
        }
    }
}
