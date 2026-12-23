use super::*;
use tokio::sync::mpsc;

#[tokio::test]
async fn reader_decodes_split_utf8_and_reports_invalid_bytes() {
    let line = format!("{}Ж", "x".repeat(64 * 1024 - 1));
    let mut input = line.as_bytes().to_vec();
    input.extend_from_slice(b"\n\xff\n");
    let (tx, mut rx) = mpsc::unbounded_channel();
    read_frames(
        (),
        Box::pin(std::io::Cursor::new(input)),
        tx,
        Framing::Stdout,
    )
    .await;
    assert!(matches!(rx.recv().await, Some(((), ConnectionInbound::Line(text))) if text == line));
    assert!(matches!(
        rx.recv().await,
        Some((
            (),
            ConnectionInbound::Closed {
                reason: ReaderEnd::InvalidUtf8
            }
        ))
    ));
}
