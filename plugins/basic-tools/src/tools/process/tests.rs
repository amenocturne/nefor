use super::*;

#[test]
fn every_partition_matches_whole_buffer_lossy() {
    for bytes in [
        "Ж€😀".as_bytes(),
        b"a\xf0\x9f\xff\xd0",
        b"\xe2\x82x\xff\xc0\xaf",
    ] {
        for mask in 0..(1usize << (bytes.len() - 1)) {
            let mut decoder = StreamDecoder::default();
            let mut actual = String::new();
            let mut start = 0;
            for end in 1..=bytes.len() {
                if end == bytes.len() || mask & (1 << (end - 1)) != 0 {
                    actual.push_str(&decoder.push(&bytes[start..end]));
                    start = end;
                }
            }
            actual.push_str(&decoder.finish());
            assert_eq!(actual, String::from_utf8_lossy(bytes), "mask={mask}");
            assert_eq!(decoder.finish(), "");
        }
    }
}

#[test]
fn every_read_and_timer_drain_partition_preserves_contiguous_utf8() {
    let bytes = "Ж€😀".as_bytes();
    for reads in 0..(1usize << (bytes.len() - 1)) {
        for drains in 0..(1usize << bytes.len()) {
            let mut buffer = PreviewBuffer::default();
            let mut decoder = StreamDecoder::default();
            let mut text = String::new();
            let mut start = 0;
            for end in 1..=bytes.len() {
                if end == bytes.len() || reads & (1 << (end - 1)) != 0 {
                    buffer.push(&bytes[start..end]);
                    start = end;
                }
                if drains & (1 << (end - 1)) != 0 {
                    if let Some(chunk) = buffer.take() {
                        assert_eq!(chunk.skipped_bytes, 0);
                        text.push_str(&decoder.push(&chunk.bytes));
                    }
                }
            }
            if let Some(chunk) = buffer.take() {
                text.push_str(&decoder.push(&chunk.bytes));
            }
            text.push_str(&decoder.finish());
            assert_eq!(text, String::from_utf8_lossy(bytes));
        }
    }
}

#[test]
fn preview_thresholds_and_repeated_drains_account_for_every_raw_byte() {
    for size in [
        0,
        1,
        PREVIEW_WINDOW_BYTES - 1,
        PREVIEW_WINDOW_BYTES,
        PREVIEW_WINDOW_BYTES + 1,
        2 * PREVIEW_WINDOW_BYTES,
        2 * PREVIEW_WINDOW_BYTES + 1,
        7 * PREVIEW_WINDOW_BYTES + 19,
    ] {
        for stride in [1, 127, 8192] {
            let source: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let mut buffer = PreviewBuffer::default();
            for chunk in source.chunks(stride) {
                buffer.push(chunk);
                assert!(buffer.pending.len() <= 2 * PREVIEW_WINDOW_BYTES);
            }
            if let Some(chunk) = buffer.take() {
                let kept = size.min(PREVIEW_WINDOW_BYTES);
                assert_eq!(chunk.bytes, source[size - kept..]);
                assert_eq!(chunk.skipped_bytes as usize + kept, size);
            } else {
                assert_eq!(size, 0);
            }
            assert!(buffer.take().is_none());
            buffer.push(b"next");
            assert_eq!(buffer.take().unwrap().skipped_bytes, 0);
        }
    }
}

#[test]
fn retained_thresholds_counts_and_raw_utf8_cuts_match_reference() {
    let edge = RETAINED_EDGE_BYTES;
    for size in [
        edge - 1,
        edge,
        edge + 1,
        2 * edge - 1,
        2 * edge,
        2 * edge + 1,
        3 * edge + 17,
        5 * edge + 3,
    ] {
        let source: Vec<u8> = "€😀Ж"
            .as_bytes()
            .iter()
            .copied()
            .cycle()
            .take(size)
            .collect();
        for stride in [127, 8192] {
            let mut retained = RetainedOutput::default();
            let mut total = 0;
            for chunk in source.chunks(stride) {
                total += chunk.len();
                retained.push(chunk);
                assert!(retained.head.len() <= edge);
                assert!(retained.tail.len() <= 2 * edge);
                assert_eq!(
                    retained.omitted as usize + retained.head.len() + retained.tail.len(),
                    total
                );
            }
            let omitted = size.saturating_sub(2 * edge);
            let expected = if omitted == 0 {
                source.clone()
            } else {
                let mut bytes = source[..edge].to_vec();
                bytes.extend_from_slice(
                    format!("\n[... {omitted} bytes of output omitted ...]\n").as_bytes(),
                );
                bytes.extend_from_slice(&source[size - edge..]);
                bytes
            };
            let actual = retained.into_bytes();
            assert_eq!(actual, expected);
            if omitted > 0 {
                let displayed = format!(
                    "{}\n[... {omitted} bytes of output omitted ...]\n{}",
                    String::from_utf8_lossy(&source[..edge]),
                    String::from_utf8_lossy(&source[size - edge..])
                );
                assert_eq!(String::from_utf8_lossy(&actual), displayed);
            }
        }
    }
}
