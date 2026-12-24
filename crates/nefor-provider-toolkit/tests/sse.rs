use nefor_provider_toolkit::sse::SseBuffer;

#[test]
fn yields_complete_frames_and_keeps_partial() {
    let mut b = SseBuffer::new();
    b.push_slice(
        b"data: one\n\n\
          data: two\n\n\
          data: three",
    );
    let frames = b.drain();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].as_ref().expect("valid").data, "one");
    assert_eq!(frames[1].as_ref().expect("valid").data, "two");
}

#[test]
fn handles_crlf_and_cr_frame_boundaries() {
    let mut b = SseBuffer::new();
    b.push_slice(b"data: one\r\n\r\ndata: two\r\r");
    let frames = b.drain();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].as_ref().expect("valid").data, "one");
    assert_eq!(frames[1].as_ref().expect("valid").data, "two");
}

#[test]
fn joins_multiline_data_fields() {
    let mut b = SseBuffer::new();
    b.push_slice(b"event: chunk\ndata: {\"a\":\ndata: 1}\n\n");
    let frame = b.drain().remove(0).expect("valid");
    assert_eq!(frame.event.as_deref(), Some("chunk"));
    assert_eq!(frame.data, "{\"a\":\n1}");
}

#[test]
fn preserves_utf8_split_across_chunks() {
    let mut b = SseBuffer::new();
    let raw = "data: é\n\n".as_bytes();
    let split = raw
        .windows("é".len())
        .position(|w| w == "é".as_bytes())
        .expect("contains e acute")
        + 1;
    b.push_slice(&raw[..split]);
    assert!(b.drain().is_empty());
    b.push_slice(&raw[split..]);
    let frame = b.drain().remove(0).expect("valid");
    assert_eq!(frame.data, "é");
}

#[test]
fn captures_id_and_retry_metadata() {
    let mut b = SseBuffer::new();
    b.push_slice(b"id: abc\nretry: 1500\ndata: hello\n\n");
    let frame = b.drain().remove(0).expect("valid");
    assert_eq!(frame.id.as_deref(), Some("abc"));
    assert_eq!(frame.retry, Some(1500));
    assert_eq!(frame.data, "hello");
}
