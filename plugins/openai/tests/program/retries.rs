//! When the program asks again, and how long it waits before.

use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Value};

use crate::program::{delta, events, finish, http, kind, says, stream, Answer, Program};

fn busy() -> Answer {
    Answer::Whole(http("429 Too Many Requests", "private"))
}

fn failing(status: &str) -> Answer {
    Answer::Whole(http(status, "private"))
}

/// Its category and the end of the request, for each of these answers and a good one.
async fn after(changes: Value, answer: Answer) -> (Value, Value) {
    let mut program = Program::start_with(changes, &[]).await;
    let (asked, heard) = program
        .converse(json!({}), &[answer, Answer::Whole(says("x"))])
        .await;
    assert_eq!(asked[0].body, asked[1].body);
    let kinds: Vec<_> = heard.iter().map(kind).collect();
    assert_eq!(kinds, ["retry", "text_delta", "completed"]);
    let text = heard[0].to_string();
    assert!(
        !text.contains("private") && !text.contains("127.0.0.1"),
        "{text}"
    );
    // The user reads only the end of a long reason, where its cause is.
    let message = heard[0]["message"].as_str().unwrap();
    let whole = heard[0]["failure_message"].as_str().unwrap();
    assert!(
        !message.is_empty() && !message.contains("source: "),
        "{message}"
    );
    assert!(whole.ends_with(message), "{whole}");
    (heard[0]["category"].clone(), heard[0]["status"].clone())
}

#[tokio::test]
async fn it_asks_again_when_nothing_was_said() {
    let nothing = stream(&[delta(json!({"role": "assistant"}))]);
    let quick = json!({"response_headers_timeout_ms": 1000, "stream_idle_timeout_ms": 1000});
    for (answer, expected) in [
        (busy(), ("rate_limit", json!(429))),
        (failing("500 Oops"), ("server", json!(500))),
        (failing("503 Busy"), ("server", json!(503))),
        // The connection closes, or nothing ever comes.
        (Answer::Whole(String::new()), ("transport", Value::Null)),
        (Answer::Stuck(String::new()), ("transport", Value::Null)),
        (
            Answer::Whole(nothing.clone()),
            ("stream_transport", json!(200)),
        ),
        (
            Answer::Cut(nothing.clone()),
            ("stream_transport", json!(200)),
        ),
        (Answer::Stuck(nothing), ("stream_transport", json!(200))),
    ] {
        let (category, status) = after(quick.clone(), answer).await;
        assert_eq!((category.as_str().unwrap(), status), expected);
    }
}

/// OpenRouter sends comments while the service behind it works, or has stopped working.
#[tokio::test]
async fn comments_are_signs_of_life_but_not_for_ever() {
    let limits = json!({"stream_idle_timeout_ms": 1000, "stream_event_timeout_ms": 2000});
    let mut program = Program::start_with(limits, &[]).await;
    program.ask("1", json!({})).await;
    let mut silent = program.service.asked().await;
    let started = Instant::now();
    let comments = async {
        silent.write(&stream(&[])).await;
        loop {
            silent.write(": OPENROUTER PROCESSING\n\n").await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let retry = tokio::select! {
        event = program.hear() => event,
        () = comments => unreachable!(),
    };
    assert_eq!(retry["failure_message"], "only keep-alives for 2000ms");
    assert!(
        started.elapsed() >= Duration::from_millis(1900),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn an_answer_may_take_longer_than_the_wait_for_one_event() {
    let limits = json!({"stream_event_timeout_ms": 1000});
    let mut program = Program::start_with(limits, &[]).await;
    program.ask("1", json!({})).await;
    let mut asked = program.service.asked().await;
    asked.write(&stream(&[])).await;
    for _ in 0..4 {
        asked
            .write(&events(&[delta(json!({"content": "x"}))]))
            .await;
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    asked
        .answer(&Answer::Whole(events(&[finish("stop")])))
        .await;
    assert_eq!(program.hear_all().await.last().unwrap()["text"], "xxxx");
}

#[tokio::test]
async fn half_an_answer_is_taken_back_and_asked_for_again() {
    let said = |said: Value| stream(&[delta(said)]);
    let half = || said(json!({"content": "hal"}));
    let call = |arguments: &str| {
        said(
            json!({"tool_calls": [{"index": 0, "id": "half", "function": {"name": "look", "arguments": arguments}}]}),
        )
    };
    let error = |error: Value| half() + &events(&[json!({"error": error, "choices": []})]);
    let ended = "the answer ended before it was complete";
    for (answer, reason) in [
        (Answer::Whole(half()), ended),
        (Answer::Cut(half()), ""),
        (Answer::Stuck(half()), "no data for 1000ms"),
        // In the middle of an event.
        (
            Answer::Whole(half() + "data: {\"choices\": [{\"finish"),
            ended,
        ),
        (Answer::Whole(said(json!({"reasoning": "x"}))), ended),
        (Answer::Whole(call("{\"path\": \"a")), ended),
        // The service hasn't said that this is all of the call.
        (Answer::Whole(call("{}")), ended),
        // OpenRouter, when the service behind it broke off.
        (
            Answer::Whole(half() + &events(&[finish("error")])),
            "the service gave up the answer",
        ),
        (
            Answer::Whole(error(json!({"code": 502, "message": "private"}))),
            "the service reported an error",
        ),
    ] {
        let quick = json!({"stream_idle_timeout_ms": 1000});
        let mut program = Program::start_with(quick, &[]).await;
        let whole = stream(&[
            delta(json!({"content": "Whole."})),
            delta(
                json!({"tool_calls": [{"index": 0, "id": "whole", "function": {"name": "look", "arguments": "{}"}}]}),
            ),
            finish("tool_calls"),
        ]);
        let (asked, heard) = program
            .converse(json!({}), &[answer, Answer::Whole(whole)])
            .await;
        assert_eq!(asked[0].body, asked[1].body);

        let retry = heard
            .iter()
            .position(|event| kind(event) == "retry")
            .unwrap();
        assert_eq!(heard[retry]["category"], "stream_transport");
        let why = heard[retry]["failure_message"].as_str().unwrap();
        assert!(!why.is_empty() && why.contains(reason), "{why}");
        assert!(!heard[retry].to_string().contains("private"));
        let after: Vec<_> = heard[retry + 1..].iter().map(kind).collect();
        assert_eq!(after, ["text_delta", "tool_call", "completed"]);
        let calls = heard.iter().filter(|event| kind(event) == "tool_call");
        let calls: Vec<_> = calls.map(|call| &call["id"]).collect();
        assert_eq!(calls, ["whole"]);
        assert_eq!(heard.last().unwrap()["text"], "Whole.");
    }
}

#[tokio::test]
async fn an_answer_that_always_breaks_off_fails_after_the_last_attempt() {
    let mut program = Program::start().await;
    let half = || Answer::Whole(stream(&[delta(json!({"content": "x"}))]));
    let (_, heard) = program.converse(json!({}), &[half(), half(), half()]).await;
    let expected = "attempts_exhausted: round 1/2 attempt 3/3; \
        stream_transport: the answer ended before it was complete; 3 sends";
    let failed = heard.last().unwrap();
    assert_eq!(kind(failed), "failed");
    assert_eq!(failed["message"], expected);
    assert_eq!(failed["passing"], true);
}

#[tokio::test]
async fn it_does_not_ask_again_when_that_is_no_use() {
    for (answer, message) in [
        (failing("400 Bad Request"), "HTTP 400: private"),
        (failing("401 Unauthorized"), "HTTP 401: private"),
        (failing("403 Forbidden"), "HTTP 403: private"),
        // OpenAI, when the account has nothing left.
        (
            Answer::Whole(http("429 Too Many Requests", "insufficient_quota")),
            "HTTP 429: insufficient_quota",
        ),
        (
            Answer::Whole(stream(&[delta(json!({"content": "x"}))]) + "data: [DONE]\n\n"),
            "the service ended the answer without a finish_reason",
        ),
        (
            Answer::Stuck("HTTP/1.1 400 No\r\nContent-Length: 9\r\n\r\nhalf".into()),
            "HTTP 400: <response body timed out>",
        ),
    ] {
        let quick = json!({"response_headers_timeout_ms": 1000, "stream_idle_timeout_ms": 1000});
        let mut program = Program::start_with(quick, &[]).await;
        let (_, heard) = program.converse(json!({}), &[answer]).await;
        let failed = heard.last().unwrap();
        assert_eq!(kind(failed), "failed");
        assert!(
            failed["message"].as_str().unwrap().starts_with(message),
            "{failed}"
        );
        assert!(failed.get("retry").is_none(), "{failed}");
        assert!(failed.get("passing").is_none(), "{failed}");
        assert!(
            !heard
                .iter()
                .any(|event| ["retry", "tool_call"].contains(&kind(event))),
            "{heard:?}"
        );
    }
}

/// Some services close without the end that HTTP wants, or don't close, or leave out the empty
/// line after the last event.
#[tokio::test]
async fn a_finished_answer_counts_however_the_connection_ends() {
    for answer in [
        Answer::Cut(says("x")),
        Answer::Stuck(says("x")),
        Answer::Whole(says("x") + "data: [DONE]"),
        Answer::Cut(says("x") + "data: {\"choices\": [], \"usa"),
    ] {
        let quick = json!({"stream_idle_timeout_ms": 1000});
        let mut program = Program::start_with(quick, &[]).await;
        let (_, heard) = program.converse(json!({}), &[answer]).await;
        assert_eq!(kind(heard.last().unwrap()), "completed");
    }
}

#[tokio::test]
async fn a_busy_service_gets_all_rounds() {
    let mut program = Program::start_with(json!({"max_attempts": 2}), &[]).await;
    let (_, heard) = program
        .converse(json!({}), &[busy(), busy(), busy(), busy()])
        .await;
    let retry = |place: [u64; 4], phase: &str, total: u64| {
        let [round, attempt, next_round, next_attempt] = place;
        json!({
            "kind": "retry", "phase": phase, "round": round, "max_rounds": 2, "attempt": attempt, "max_attempts": 2,
            "next_round": next_round, "next_attempt": next_attempt, "total_attempts": total, "delay_ms": 0,
            "category": "rate_limit", "status": 429, "failure_message": "HTTP 429 Too Many Requests",
            "message": "HTTP 429 Too Many Requests",
        })
    };
    assert_eq!(
        heard,
        [
            retry([1, 1, 1, 2], "attempt", 1),
            retry([1, 2, 2, 1], "round", 2),
            retry([2, 1, 2, 2], "attempt", 3),
            json!({
                "kind": "failed", "model": "small", "passing": true,
                "message": "rounds_exhausted: round 2/2 attempt 2/2; rate_limit HTTP 429; 4 sends",
                "retry": {"reason": "rounds_exhausted", "round": 2, "max_rounds": 2, "attempt": 2, "max_attempts": 2,
                    "total_attempts": 4, "category": "rate_limit", "status": 429},
            }),
        ]
    );
}

#[tokio::test]
async fn there_is_another_round_only_if_the_service_was_busy_in_this_one() {
    for (answers, end) in [
        (
            vec!["503", "500", "502"],
            "attempts_exhausted: round 1/3 attempt 3/3; server HTTP 502; 3 sends",
        ),
        (
            vec!["503", "429", "503", "500", "500", "500"],
            "attempts_exhausted: round 2/3 attempt 3/3; server HTTP 500; 6 sends",
        ),
    ] {
        let mut program = Program::start_with(json!({"max_rounds": 3}), &[]).await;
        let answers: Vec<_> = answers.into_iter().map(failing).collect();
        let (_, heard) = program.converse(json!({}), &answers).await;
        assert_eq!(heard.last().unwrap()["message"], end);
    }
}

/// How long it says that it waits, for so many failures.
async fn delays(changes: Value, answers: Vec<Answer>) -> Vec<u64> {
    let mut program = Program::start_with(changes, &[]).await;
    let started = Instant::now();
    let (_, heard) = program.converse(json!({}), &answers).await;
    let delays: Vec<_> = heard
        .iter()
        .filter_map(|event| event["delay_ms"].as_u64())
        .collect();
    assert!(started.elapsed() >= Duration::from_millis(delays.iter().sum()));
    delays
}

#[tokio::test]
async fn the_waits_grow_up_to_a_limit() {
    let busy = |count| std::iter::repeat_with(busy).take(count).collect::<Vec<_>>();
    let policy = json!({"max_attempts": 5, "initial_delay_ms": 10, "backoff_multiplier": 1.5,
        "max_delay_ms": 30, "round_cooldown_ms": 70});
    assert_eq!(
        delays(policy.clone(), busy(10)).await,
        [10, 15, 22, 30, 70, 10, 15, 22, 30]
    );

    // Up to a tenth longer, but an attempt never waits longer than the limit.
    let mut policy = policy;
    policy.as_object_mut().unwrap().extend([
        ("jitter_bps".into(), json!(1000)),
        ("initial_delay_ms".into(), json!(100)),
        ("backoff_multiplier".into(), json!(1)),
        ("max_delay_ms".into(), json!(105)),
        ("round_cooldown_ms".into(), json!(200)),
    ]);
    let delays = delays(policy, busy(10)).await;
    for (index, delay) in delays.iter().enumerate() {
        let expected = if index == 4 { 200..=220 } else { 100..=105 };
        assert!(expected.contains(delay), "{delays:?}");
    }
    assert!(
        delays.iter().any(|&delay| delay != 100 && delay != 200),
        "{delays:?}"
    );
}

#[tokio::test]
async fn it_waits_at_least_as_long_as_the_service_wants() {
    let when = |value: String| {
        let answer =
            http("503 Busy", "").replacen("\r\n", &format!("\r\nRetry-After: {value}\r\n"), 1);
        vec![Answer::Whole(answer), Answer::Whole(says("x"))]
    };
    let short = json!({"initial_delay_ms": 5, "max_delay_ms": 5});
    let date = |seconds| httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(seconds));
    let delay = delays(short.clone(), when("1".into())).await[0];
    assert!((500..=1000).contains(&delay), "{delay}");
    // The start of the program takes some of the time until the date.
    let delay = delays(short.clone(), when(date(3))).await[0];
    assert!((6..=3000).contains(&delay), "{delay}");
    assert_eq!(delays(short.clone(), when(date(0))).await, [5]);
    assert_eq!(delays(short, when("soon".into())).await, [5]);
}

#[tokio::test]
async fn a_policy_that_makes_no_sense_is_refused() {
    for changes in [
        json!({"max_attempts": 0}),
        json!({"max_rounds": 0}),
        json!({"max_rounds": "2"}),
        json!({"backoff_multiplier": 0.5}),
        json!({"initial_delay_ms": 1}),
        json!({"response_headers_timeout_ms": 0}),
        json!({"connect_timeout_ms": 0}),
        json!({"short_request_timeout_ms": 0}),
        json!({"stream_idle_timeout_ms": 0}),
        json!({"max_attempt": 3}),
    ] {
        let policy = crate::program::policy(changes.clone());
        let mut child =
            crate::program::spawn(&crate::program::arguments("http://localhost", &policy));
        assert_eq!(child.wait().await.unwrap().code(), Some(2), "{changes}");
    }
}
