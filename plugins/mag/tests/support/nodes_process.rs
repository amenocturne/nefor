//! The mag program as a process, with the example config's nodes beside it. The test sees what
//! is on the bus, and plays the rest.
use serde_json::{Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::process::Child;

use crate::example_nodes::ExampleNodes;

async fn line(writer: &mut (impl AsyncWriteExt + Unpin), text: &str) {
    writer.write_all(text.as_bytes()).await.unwrap();
    writer.write_all(b"\n").await.unwrap();
    writer.flush().await.unwrap();
}

/// Where the test writes `{"from", "body"}` lines, and reads the messages of the others.
pub(crate) fn attach(child: &mut Child) -> (DuplexStream, BufReader<DuplexStream>) {
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (input, commands) = tokio::io::duplex(1024 * 1024);
    let (output, mut bus) = tokio::io::duplex(1024 * 1024);
    tokio::spawn(async move {
        let data = tempfile::tempdir().unwrap();
        let nodes = ExampleNodes::new("table", data.path(), &[]);
        let mut commands = BufReader::new(commands).lines();
        let mut events = BufReader::new(stdout).lines();
        loop {
            let (rows, by_test) = tokio::select! {
                command = commands.next_line() => {
                    let Some(text) = command.unwrap() else { break };
                    let command: Value = serde_json::from_str(&text).unwrap();
                    let source = command["from"].as_str().unwrap();
                    (nodes.step(source, command["body"].as_object().unwrap()), true)
                }
                event = events.next_line() => {
                    let Some(text) = event.unwrap() else { break };
                    let body: Map<String, Value> = serde_json::from_str(&text).unwrap();
                    // MAG's first line, `{"ready":true}`, is not a message.
                    if !body.contains_key("kind") {
                        line(&mut bus, &text).await;
                        continue;
                    }
                    (nodes.step("mag", &body), false)
                }
            };
            for (i, row) in rows.iter().enumerate() {
                for message in row["to_mag"].as_array().into_iter().flatten() {
                    line(&mut stdin, &message.to_string()).await;
                }
                // The test knows what it sent.
                if i > 0 || !by_test {
                    line(&mut bus, &row["event"]["body"].to_string()).await;
                }
            }
        }
    });
    (input, BufReader::new(output))
}
