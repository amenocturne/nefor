//! The program as a whole: how it starts, and how it ends.

use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio::time::timeout;

use crate::program::{completed, said, stream, whole, Program, WAIT};

/// The answer waits for a reader that is slower than the service.
#[tokio::test]
async fn nothing_is_lost_when_nobody_reads_for_a_while() {
    let mut program = Program::start().await;
    program.ask("1", json!({})).await;
    let word = "word ".repeat(50);
    let mut events = vec![said(&word); 2000];
    events.push(completed());
    let mut asked = program.service.asked().await;
    let answered = tokio::spawn(async move { asked.answer(&whole(&events)).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    let heard = program.hear_all().await;
    answered.await.unwrap();
    assert_eq!(heard.len(), 2002);
    assert_eq!(heard[2001]["text"], word.repeat(2000));
}

#[tokio::test]
async fn the_program_ends_with_its_input() {
    // As when the config closes it, and when what it reads is broken.
    for (last_words, success) in [(&b""[..], true), (&b"\xff\n"[..], false)] {
        let mut program = Program::start().await;
        let mut asked = Vec::new();
        for request in 0..20 {
            program.ask(&request.to_string(), json!({})).await;
            asked.push(program.service.asked().await);
        }
        let stdin = program.stdin.as_mut().unwrap();
        stdin.write_all(last_words).await.unwrap();
        assert_eq!(program.end().await.success(), success);
        for mut asked in asked {
            asked.is_closed().await;
        }
        let more = program.stdout.next_line().await.unwrap();
        assert_eq!(more, None, "nobody knows how the request ended");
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
    one.write(&stream(&[said("x")])).await;
    two.is_closed().await;
    let ended = timeout(WAIT, child.wait()).await.unwrap();
    assert!(!ended.unwrap().success());
}

/// The service counts the installations of a login.
#[tokio::test]
async fn an_installation_keeps_its_id() {
    async fn id(folder: tempfile::TempDir) -> (String, tempfile::TempDir) {
        let mut program = Program::start_in(folder, &[]).await;
        program.account().await;
        program.give("token").await;
        program.ask("1", json!({"conversation": Value::Null})).await;
        let asked = program.service.asked().await;
        let id = asked.header("x-codex-installation-id").unwrap().to_owned();
        program.end().await;
        (id, program.folder)
    }
    let folder = tempfile::tempdir().unwrap();
    let (first, folder) = id(folder).await;
    assert_eq!(first.len(), 36, "{first}");
    assert_eq!(id(folder).await.0, first);
    assert_ne!(id(tempfile::tempdir().unwrap()).await.0, first);
}
