use super::*;
use tokio::io::{duplex, AsyncBufReadExt, BufReader};

#[tokio::test]
async fn writer_delivers_every_line_to_a_slow_consumer_then_closes() {
    const LINES: usize = 1_536;

    // The tiny duplex capacity stalls the writer until the consumer
    // starts reading. The queue has no cap, so nothing queued meanwhile
    // is lost and the connection stays up.
    let (client, server) = duplex(64);
    let (tx, rx) = mpsc::unbounded_channel();
    let handle = tokio::spawn(async move { run_writer("peer", Box::pin(server), rx).await });

    let expected: Vec<_> = (0..LINES).map(|i| format!("line {i}")).collect();
    for line in &expected {
        tx.send(ConnectionOutbound::Send(format!("{line}\n")))
            .unwrap();
    }
    tx.send(ConnectionOutbound::Close).unwrap();

    tokio::task::yield_now().await;
    let mut reader = BufReader::new(client);
    let mut seen = Vec::new();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).await.unwrap();
        if read == 0 {
            break;
        }
        seen.push(line.trim_end_matches('\n').to_owned());
    }

    assert_eq!(seen, expected);
    handle.await.unwrap().unwrap();
}
