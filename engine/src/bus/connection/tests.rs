use super::*;
use tokio::io::duplex;

#[tokio::test]
async fn writer_drains_lines_verbatim() {
    let (client, server) = duplex(1024);
    let (tx, rx) = mpsc::unbounded_channel();
    let handle = tokio::spawn(async move { run_writer("peer", Box::pin(server), rx).await });

    tx.send(ConnectionOutbound::Send("first\n".into())).unwrap();
    tx.send(ConnectionOutbound::Send("second\n".into()))
        .unwrap();
    tx.send(ConnectionOutbound::Close).unwrap();

    let mut reader = BufReader::new(client);
    let mut line1 = String::new();
    reader.read_line(&mut line1).await.unwrap();
    assert_eq!(line1, "first\n");
    let mut line2 = String::new();
    reader.read_line(&mut line2).await.unwrap();
    assert_eq!(line2, "second\n");
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn writer_delivers_every_line_to_a_slow_consumer_then_closes() {
    const DISPLAY_EVENTS: usize = 1_536;

    // The tiny duplex capacity stalls the writer until the simulated TUI
    // starts reading. The queue has no cap, so nothing queued meanwhile
    // is lost and the connection stays up.
    let (client, server) = duplex(64);
    let (tx, rx) = mpsc::unbounded_channel();
    let handle = tokio::spawn(async move { run_writer("tui", Box::pin(server), rx).await });

    tx.send(ConnectionOutbound::Send("ready_ok\n".into()))
        .unwrap();
    let mut replay = Vec::with_capacity(DISPLAY_EVENTS + 3);
    replay.push("sessions.replay.start\n".to_owned());
    for index in 0..DISPLAY_EVENTS {
        replay.push(format!("chat.message.append:{index}\n"));
    }
    replay.push("sessions.replay.end\n".to_owned());
    replay.push("sessions.resume_done\n".to_owned());
    for line in replay {
        tx.send(ConnectionOutbound::Send(line)).unwrap();
    }
    tx.send(ConnectionOutbound::Send("live.after_resume\n".into()))
        .unwrap();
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

    assert_eq!(seen.len(), DISPLAY_EVENTS + 5, "replay line was lost");
    assert_eq!(seen[0], "ready_ok");
    assert_eq!(seen[1], "sessions.replay.start");
    assert_eq!(seen[2], "chat.message.append:0");
    assert_eq!(
        seen[2 + DISPLAY_EVENTS / 2],
        format!("chat.message.append:{}", DISPLAY_EVENTS / 2)
    );
    assert_eq!(
        seen[1 + DISPLAY_EVENTS],
        format!("chat.message.append:{}", DISPLAY_EVENTS - 1)
    );
    assert_eq!(seen[2 + DISPLAY_EVENTS], "sessions.replay.end");
    assert_eq!(seen[3 + DISPLAY_EVENTS], "sessions.resume_done");
    assert_eq!(seen[4 + DISPLAY_EVENTS], "live.after_resume");
    handle.await.unwrap().unwrap();
}
