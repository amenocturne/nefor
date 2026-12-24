use super::*;
use serde_json::json;
use std::io::Write;
use tempfile::NamedTempFile;

#[cfg(unix)]
use std::ffi::CString;
#[cfg(unix)]
use std::fs::OpenOptions;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::net::UnixListener;
#[cfg(unix)]
use std::path::Path;
#[cfg(unix)]
use std::time::Duration;

#[tokio::test]
async fn eof_rejects_incomplete_utf8_and_tiny_cap_never_stalls() {
    let mut malformed = NamedTempFile::new().unwrap();
    malformed.write_all(b"a\xd0").unwrap();
    for args in [
        json!({"path": malformed.path()}),
        json!({"path": malformed.path(), "max_bytes": 2}),
    ] {
        assert!(matches!(
            run(&args, Some(TEST_MAX_BYTES)).await,
            Err(ToolError::NotUtf8 { .. })
        ));
    }
    let mut invalid_start = NamedTempFile::new().unwrap();
    invalid_start.write_all(b"\x80a").unwrap();
    assert!(matches!(
        run(&json!({"path": invalid_start.path()}), Some(TEST_MAX_BYTES)).await,
        Err(ToolError::NotUtf8 { .. })
    ));
    let mut valid = NamedTempFile::new().unwrap();
    valid.write_all("Ж😀Ж".as_bytes()).unwrap();
    assert!(matches!(
        run(
            &json!({"path": valid.path(), "max_bytes": 1}),
            Some(TEST_MAX_BYTES)
        )
        .await,
        Err(ToolError::BadArgs { .. })
    ));
    for (offset, end, text) in [(0, 2, "Ж"), (2, 6, "😀"), (6, 8, "Ж")] {
        let result = run(
            &json!({"path": valid.path(), "offset": offset, "max_bytes": 4}),
            Some(TEST_MAX_BYTES),
        )
        .await
        .unwrap();
        assert!(
            result.starts_with(&format!(
                "[read_file slice: bytes {offset}..{end} of 8]\n{text}"
            )),
            "{result}"
        );
        if end < 8 {
            assert!(result.contains(&format!("next offset: {end}")));
        }
    }
}

#[tokio::test]
async fn rejects_arguments_that_name_no_file() {
    for args in [json!({}), json!({"path": ""}), json!("just a string")] {
        let err = run(&args, Some(TEST_MAX_BYTES)).await.unwrap_err();
        assert!(matches!(err, ToolError::BadArgs { .. }), "got {err:?}");
    }
}

const TEST_MAX_BYTES: u64 = 1024 * 1024;

#[cfg(unix)]
fn create_fifo(path: &Path) {
    let path = CString::new(path.as_os_str().as_bytes()).expect("fifo path");
    let result = unsafe { libc::mkfifo(path.as_ptr(), 0o600) };
    assert_eq!(
        result,
        0,
        "mkfifo failed: {}",
        std::io::Error::last_os_error()
    );
}

#[cfg(unix)]
async fn assert_not_regular(path: &Path) {
    let result = tokio::time::timeout(
        Duration::from_secs(20),
        run(
            &json!({ "path": path.to_str().expect("utf8 path") }),
            Some(TEST_MAX_BYTES),
        ),
    )
    .await
    .expect("read_file must reject before a special file can block")
    .unwrap_err();
    assert!(
        matches!(result, ToolError::NotRegularFile { .. }),
        "got {result:?}"
    );
}

#[tokio::test]
async fn reads_utf8_contents() {
    let mut f = NamedTempFile::new().expect("tempfile");
    write!(f, "hello world").expect("write");
    let path = f.path().to_str().expect("utf8 path").to_owned();
    let out = run(&json!({ "path": path }), Some(1024 * 1024))
        .await
        .expect("ok");
    assert_eq!(out, "hello world");
}

#[tokio::test]
async fn reads_empty_file() {
    let f = NamedTempFile::new().expect("tempfile");
    let path = f.path().to_str().expect("utf8 path").to_owned();
    let out = run(&json!({ "path": path }), Some(1024 * 1024))
        .await
        .expect("ok");
    assert_eq!(out, "");
}

#[cfg(unix)]
#[tokio::test]
async fn reads_symlink_to_regular_file() {
    let mut file = NamedTempFile::new().expect("tempfile");
    file.write_all(b"linked text").expect("write");
    let dir = tempfile::tempdir().expect("tempdir");
    let link = dir.path().join("text-link");
    std::os::unix::fs::symlink(file.path(), &link).expect("symlink");

    let out = run(
        &json!({ "path": link.to_str().expect("utf8 path") }),
        Some(TEST_MAX_BYTES),
    )
    .await
    .expect("symlink to regular file accepted");
    assert_eq!(out, "linked text");
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_device_and_symlink_to_device() {
    for device in ["/dev/null", "/dev/random", "/dev/urandom"] {
        assert_not_regular(Path::new(device)).await;
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let link = dir.path().join("device-link");
    std::os::unix::fs::symlink("/dev/null", &link).expect("symlink");
    assert_not_regular(&link).await;
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_fifo_before_opening_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fifo = dir.path().join("pipe");
    create_fifo(&fifo);
    let _guard = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&fifo)
        .expect("open fifo guard");

    assert_not_regular(&fifo).await;
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_unix_socket() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("socket");
    let _listener = UnixListener::bind(&socket).expect("bind unix socket");

    assert_not_regular(&socket).await;
}

#[tokio::test]
async fn rejects_missing_path() {
    let err = run(
        &json!({ "path": "/definitely/does/not/exist/abcxyz" }),
        Some(1024 * 1024),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, ToolError::NotFound { .. }), "got {err:?}");
}

#[tokio::test]
async fn rejects_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().to_str().expect("utf8 path").to_owned();
    let err = run(&json!({ "path": path }), Some(1024 * 1024))
        .await
        .unwrap_err();
    assert!(matches!(err, ToolError::IsDirectory { .. }), "got {err:?}");
}

#[tokio::test]
async fn rejects_binary_content() {
    let mut f = NamedTempFile::new().expect("tempfile");
    // Write a NUL in the first 8 KiB.
    f.write_all(b"hello\0world").expect("write");
    let path = f.path().to_str().expect("utf8 path").to_owned();
    let err = run(&json!({ "path": path }), Some(1024 * 1024))
        .await
        .unwrap_err();
    assert!(
        matches!(err, ToolError::BinaryContent { .. }),
        "got {err:?}"
    );
}

#[tokio::test]
async fn rejects_too_large() {
    let mut f = NamedTempFile::new().expect("tempfile");
    // 1 MiB + 1 byte of ASCII 'a'.
    let big = vec![b'a'; (TEST_MAX_BYTES as usize) + 1];
    f.write_all(&big).expect("write");
    let path = f.path().to_str().expect("utf8 path").to_owned();
    let err = run(&json!({ "path": path }), Some(1024 * 1024))
        .await
        .unwrap_err();
    match err {
        ToolError::TooLarge { size, .. } => {
            assert_eq!(size, TEST_MAX_BYTES + 1);
        }
        other => panic!("expected TooLarge, got {other:?}"),
    }
}

#[tokio::test]
async fn accepts_exactly_max_bytes() {
    let mut f = NamedTempFile::new().expect("tempfile");
    let buf = vec![b'a'; TEST_MAX_BYTES as usize];
    f.write_all(&buf).expect("write");
    let path = f.path().to_str().expect("utf8 path").to_owned();
    let out = run(&json!({ "path": path }), Some(1024 * 1024))
        .await
        .expect("ok");
    assert_eq!(out.len(), TEST_MAX_BYTES as usize);
}

#[tokio::test]
async fn sliced_read_allows_large_file_in_bounded_chunks() {
    let mut f = NamedTempFile::new().expect("tempfile");
    let big = format!("{}END", "a".repeat((TEST_MAX_BYTES as usize) + 10));
    f.write_all(big.as_bytes()).expect("write");
    let path = f.path().to_str().expect("utf8 path").to_owned();

    let out = run(
        &json!({
            "path": path,
            "offset": TEST_MAX_BYTES + 5,
            "max_bytes": 16
        }),
        Some(1024 * 1024),
    )
    .await
    .expect("slice ok");

    assert!(out.contains("[read_file slice: bytes "));
    assert!(out.contains("aaaaaEND"));
    assert!(!out.contains("file too large"));
}

#[tokio::test]
async fn sliced_read_does_not_split_utf8_at_boundaries() {
    let mut f = NamedTempFile::new().expect("tempfile");
    f.write_all("aa€b".as_bytes()).expect("write");
    let path = f.path().to_str().expect("utf8 path").to_owned();

    let first = run(
        &json!({
            "path": path,
            "offset": 0,
            "max_bytes": 4
        }),
        Some(1024 * 1024),
    )
    .await
    .expect("first slice ok");
    assert!(first.contains("\naa"));
    assert!(first.contains("next offset: 2"));

    let second = run(
        &json!({
            "path": path,
            "offset": 3,
            "max_bytes": 4
        }),
        Some(1024 * 1024),
    )
    .await
    .expect("second slice ok");
    assert!(second.contains("[read_file slice: bytes 5..6 of 6]"));
    assert!(second.contains("\nb"));
}

#[tokio::test]
async fn configured_boundary_accepts_limit_rejects_above_and_reads_offset() {
    let mut f = NamedTempFile::new().expect("tempfile");
    f.write_all(&vec![b'x'; 40000]).expect("write");
    let path = f.path().to_str().expect("utf8 path").to_owned();

    let exact = run(
        &json!({
            "path": path,
            "offset": 1000,
            "max_bytes": 32768
        }),
        Some(32768),
    )
    .await
    .expect("exact configured maximum accepted");
    assert!(exact.contains("[read_file slice: bytes 1000..33768 of 40000]"));
    assert!(exact.contains(&"x".repeat(32768)));

    let err = run(
        &json!({
            "path": path,
            "offset": 1000,
            "max_bytes": 32769
        }),
        Some(32768),
    )
    .await
    .unwrap_err();
    assert!(
        err.to_string().contains(
            "`max_bytes` must not exceed the configured maximum of 32768 bytes (requested 32769)"
        ),
        "got {err}"
    );
}
