use super::*;
use tokio::sync::mpsc;

#[test]
fn protocol_admission_counts_the_delimiter_even_when_process_lines_are_unbounded() {
    let payload = "x".repeat(MAX_LINE_BYTES);
    let line = normalize_line(payload).unwrap();
    assert_eq!(line.len(), MAX_LINE_BYTES);
    assert_eq!(
        admit_frame(line).unwrap_err(),
        AdmissionError::FrameTooLarge {
            bytes: MAX_LINE_BYTES + 1,
            limit_bytes: MAX_LINE_BYTES,
        }
    );
    assert!(admit_frame("x".repeat(MAX_LINE_BYTES - 1)).is_ok());
}

#[tokio::test]
async fn reader_decodes_split_utf8_and_reports_invalid_bytes() {
    let line = format!("{}Ж", "x".repeat(64 * 1024 - 1));
    let mut input = line.as_bytes().to_vec();
    input.extend_from_slice(b"\n\xff\n");
    let (tx, mut rx) = mpsc::unbounded_channel();
    read_frames((), Box::pin(std::io::Cursor::new(input)), tx, false).await;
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
