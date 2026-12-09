use super::*;
use tokio::io::{duplex, split};

#[tokio::test]
async fn queued_entries_do_not_block_publish_and_exit_has_no_receipt() {
    let (stdio, client, mut entries) = Stdio::new();
    let (local, engine) = duplex(128);
    let (reader, writer) = split(local);
    let transport = tokio::spawn(stdio.run(Box::pin(reader), Box::pin(writer)));
    let (reader, mut writer) = split(engine);
    let mut commands = BufReader::new(reader).lines();
    let request = tokio::task::spawn_blocking(move || {
        let receipt = client
            .request(|request_id| BusCommand::Publish {
                request_id,
                batch: vec![],
            })
            .unwrap();
        client.exit(130).unwrap();
        receipt
    });
    assert_eq!(
        commands.next_line().await.unwrap().unwrap(),
        r#"{"op":"publish","request_id":1,"batch":[]}"#
    );
    for position in 1..=12 {
        let line = format!("{{\"op\":\"entry\",\"position\":{position},\"row\":{{\"ts\":\"t\",\"origin\":\"step\",\"payload\":\"opaque\"}}}}\n");
        writer.write_all(line.as_bytes()).await.unwrap();
    }
    writer
        .write_all(b"{\"op\":\"published\",\"request_id\":1,\"through\":12}\n")
        .await
        .unwrap();
    assert_eq!(
        commands.next_line().await.unwrap().unwrap(),
        r#"{"op":"exit","code":130}"#
    );
    assert!(matches!(
        request.await.unwrap(),
        BusFrame::Published { through: 12, .. }
    ));
    for expected in 1..=12 {
        assert!(
            matches!(entries.recv().await, Some(BusFrame::Entry { position, .. }) if position.get() == expected)
        );
    }
    transport.await.unwrap().unwrap();
}

#[tokio::test]
async fn eof_does_not_confirm_unterminated_receipt() {
    let (stdio, client, _entries) = Stdio::new();
    let (local, engine) = duplex(128);
    let (reader, writer) = split(local);
    let transport = tokio::spawn(stdio.run(Box::pin(reader), Box::pin(writer)));
    let (reader, mut writer) = split(engine);
    let mut commands = BufReader::new(reader).lines();
    let request = tokio::task::spawn_blocking(move || {
        client
            .request(|request_id| BusCommand::Publish {
                request_id,
                batch: vec![],
            })
            .unwrap_err()
            .to_string()
    });
    assert!(commands.next_line().await.unwrap().is_some());
    writer
        .write_all(b"{\"op\":\"published\",\"request_id\":1,\"through\":1}")
        .await
        .unwrap();
    writer.shutdown().await.unwrap();
    transport.await.unwrap().unwrap();
    assert!(request.await.unwrap().contains("bus outcome unknown"));
}
