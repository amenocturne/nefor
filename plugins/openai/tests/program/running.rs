//! Several requests, their end before the answer, and the end of the program.

use std::time::Duration;

use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::time::timeout;

use crate::program::{delta, http, kind, says, stream, Answer, Program};

const WAIT: Duration = Duration::from_secs(10);

#[tokio::test]
async fn a_cancel_closes_the_connection_of_one_request() {
    let mut program = Program::start().await;
    let part = stream(&[delta(json!({"content": "x"}))]);
    program.ask("one", json!({})).await;
    let mut one = program.service.asked().await;
    program.ask("two", json!({})).await;
    let mut two = program.service.asked().await;
    one.write(&part).await;
    assert_eq!(program.hear().await["request_id"], "one");

    program
        .say(json!({"kind": "completion.cancel", "request_id": "one"}))
        .await;
    assert_eq!(
        program.hear().await,
        json!({"kind": "cancelled", "request_id": "one"})
    );
    one.is_closed().await;

    two.answer(&Answer::Whole(says("y"))).await;
    assert_eq!(program.hear().await["request_id"], "two");
    assert_eq!(kind(&program.hear().await), "completed");
}

/// What the tokens cost, they cost.
#[tokio::test]
async fn a_cancelled_answer_still_says_its_usage() {
    let mut program = Program::start().await;
    program.ask("1", json!({})).await;
    let usage = json!({"id": "gen-1", "usage": {"total_tokens": 5}});
    let mut asked = program.service.asked().await;
    asked
        .write(&stream(&[usage, delta(json!({"content": "x"}))]))
        .await;
    program.hear().await;
    program
        .say(json!({"kind": "completion.cancel", "request_id": "1"}))
        .await;
    assert_eq!(
        program.hear_all().await,
        [
            json!({"kind": "usage", "model": "small", "completion_id": "gen-1", "usage": {"total_tokens": 5}}),
            json!({"kind": "cancelled"}),
        ]
    );
}

#[tokio::test]
async fn a_request_can_be_cancelled_while_it_waits_for_the_next_attempt() {
    let minute = json!({"initial_delay_ms": 60000, "max_delay_ms": 60000});
    let mut program = Program::start_with(minute, &[]).await;
    program.ask("1", json!({})).await;
    program
        .service
        .asked()
        .await
        .answer(&Answer::Whole(http("503 Busy", "")))
        .await;
    assert_eq!(kind(&program.hear().await), "retry");
    program
        .say(json!({"kind": "completion.cancel", "request_id": "1"}))
        .await;
    assert_eq!(program.hear_all().await, [json!({"kind": "cancelled"})]);
    program.service.is_quiet().await;
}

#[tokio::test]
async fn a_slow_list_of_models_holds_up_nothing() {
    let mut program = Program::start().await;
    program
        .say(json!({"kind": "models.list", "request_id": "list"}))
        .await;
    let _slow = program.service.asked().await;
    let (_, heard) = program
        .converse(json!({}), &[Answer::Whole(says("x"))])
        .await;
    assert_eq!(kind(heard.last().unwrap()), "completed");
}

/// The answer waits for a reader that is slower than the service.
#[tokio::test]
async fn nothing_is_lost_when_nobody_reads_for_a_while() {
    let mut program = Program::start().await;
    program.ask("1", json!({})).await;
    let word = "word ".repeat(50);
    let mut chunks = vec![delta(json!({"content": word})); 2000];
    chunks.push(crate::program::finish("stop"));
    let mut asked = program.service.asked().await;
    let answer = Answer::Whole(stream(&chunks));
    let answered = tokio::spawn(async move { asked.answer(&answer).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    let heard = program.hear_all().await;
    answered.await.unwrap();
    assert_eq!(heard.len(), 2001);
    assert_eq!(heard[2000]["text"], word.repeat(2000));
}

#[tokio::test]
async fn the_program_ends_with_its_input() {
    // As when the config closes it, and when what it reads is broken.
    for (last_words, success) in [(&b""[..], true), (&b"\xff\n"[..], false)] {
        let mut program = Program::start().await;
        program.say(json!({"kind": "something new"})).await;
        program.ask("1", json!({})).await;
        let mut asked = program.service.asked().await;
        let mut stdin = program.stdin.take().unwrap();
        stdin.write_all(last_words).await.unwrap();
        drop(stdin);
        asked.is_closed().await;
        let status = timeout(WAIT, program.child.wait()).await.unwrap().unwrap();
        assert_eq!(status.success(), success);
        assert_eq!(
            program.stdout.next_line().await.unwrap(),
            None,
            "nobody knows how the request ended"
        );
    }
}

#[tokio::test]
async fn the_program_ends_when_nobody_can_hear_it() {
    let mut program = Program::start().await;
    program.ask("1", json!({})).await;
    let mut one = program.service.asked().await;
    program.ask("2", json!({})).await;
    let mut two = program.service.asked().await;
    let Program {
        mut child,
        stdin: _stdin,
        stdout,
        ..
    } = program;
    drop(stdout);
    one.write(&stream(&[delta(json!({"content": "x"}))])).await;
    two.is_closed().await;
    assert!(!timeout(WAIT, child.wait())
        .await
        .unwrap()
        .unwrap()
        .success());
}
