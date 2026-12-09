mod error {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/error.rs"));
}

mod tools {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) mod write_preparations {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/tools/write_preparations.rs"
        ));
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) mod prepared_write {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/tools/prepared_write.rs"
        ));
        include!("support/prepared_write_tests.rs");
    }

    pub(crate) mod process {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/tools/process.rs"));
    }

    pub(crate) mod process_exec {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/tools/process_exec.rs"
        ));

        #[cfg(test)]
        mod tests {
            use super::*;
            use serde_json::json;

            fn unbounded() -> Value {
                json!({ "present": false, "milliseconds": 0 })
            }

            #[tokio::test]
            async fn rejects_empty_argv() {
                assert!(matches!(
                    run(&json!({"argv": [], "cwd": "/", "timeout": unbounded()})).await,
                    Err(ToolError::BadArgs { .. })
                ));
            }
        }
    }

    pub(crate) mod read_file {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/tools/read_file.rs"
        ));

        #[cfg(test)]
        mod tests {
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
                    Duration::from_secs(2),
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
            async fn sliced_read_reports_next_offset_when_file_continues() {
                let mut f = NamedTempFile::new().expect("tempfile");
                f.write_all(b"0123456789abcdef").expect("write");
                let path = f.path().to_str().expect("utf8 path").to_owned();

                let out = run(
                    &json!({
                        "path": path,
                        "offset": 2,
                        "max_bytes": 5
                    }),
                    Some(1024 * 1024),
                )
                .await
                .expect("slice ok");

                assert!(out.contains("[read_file slice: bytes 2..7 of 16]"));
                assert!(out.contains("23456"));
                assert!(out.contains("next offset: 7"));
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
            async fn rejects_invalid_utf8() {
                let mut f = NamedTempFile::new().expect("tempfile");
                // Valid-looking ASCII followed by a stray UTF-8 continuation byte.
                // No NUL so it doesn't trip the binary heuristic.
                f.write_all(&[b'h', b'i', 0xC3, 0x28]).expect("write");
                let path = f.path().to_str().expect("utf8 path").to_owned();
                let err = run(&json!({ "path": path }), Some(1024 * 1024))
                    .await
                    .unwrap_err();
                assert!(matches!(err, ToolError::NotUtf8 { .. }), "got {err:?}");
            }

            #[tokio::test]
            async fn rejects_bad_args_no_path() {
                let err = run(&json!({}), Some(1024 * 1024)).await.unwrap_err();
                assert!(matches!(err, ToolError::BadArgs { .. }), "got {err:?}");
            }

            #[tokio::test]
            async fn rejects_bad_args_empty_path() {
                let err = run(&json!({ "path": "" }), Some(1024 * 1024))
                    .await
                    .unwrap_err();
                assert!(matches!(err, ToolError::BadArgs { .. }), "got {err:?}");
            }

            #[tokio::test]
            async fn rejects_bad_args_non_object() {
                let err = run(&json!("just a string"), Some(1024 * 1024))
                    .await
                    .unwrap_err();
                assert!(matches!(err, ToolError::BadArgs { .. }), "got {err:?}");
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
                assert!(err.to_string().contains(
                    "`max_bytes` must not exceed the configured maximum of 32768 bytes (requested 32769)"
                ), "got {err}");
            }
        }
    }

    pub(crate) mod read_image {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/tools/read_image.rs"
        ));

        #[cfg(test)]
        mod tests {
            use super::*;
            use image::ImageEncoder;
            use serde_json::json;
            use std::io::Write;
            use tempfile::NamedTempFile;

            #[cfg(unix)]
            use std::os::unix::net::UnixListener;
            #[cfg(unix)]
            use std::path::Path;
            #[cfg(unix)]
            use std::time::Duration;

            #[cfg(unix)]
            async fn assert_not_regular(path: &Path) {
                let result = tokio::time::timeout(
                    Duration::from_secs(2),
                    run(&json!({ "path": path.to_str().expect("utf8 path") })),
                )
                .await
                .expect("read_image must reject before a special file can block")
                .unwrap_err();
                assert!(
                    matches!(result, ToolError::NotRegularFile { .. }),
                    "got {result:?}"
                );
            }

            #[tokio::test]
            async fn reads_png_as_media_object() {
                let mut f = NamedTempFile::new().expect("tempfile");
                f.write_all(b"\x89PNG\r\n\x1a\nabc").expect("write");
                let path = f.path().to_str().expect("utf8 path").to_owned();
                let out = run(&json!({ "path": path })).await.expect("ok");
                assert_eq!(out.get("type").and_then(Value::as_str), Some("media"));
                assert_eq!(
                    out.get("media_type").and_then(Value::as_str),
                    Some("image/png")
                );
                assert_eq!(
                    out.get("data").and_then(Value::as_str),
                    Some("iVBORw0KGgphYmM=")
                );
            }

            #[cfg(unix)]
            #[tokio::test]
            async fn reads_symlink_to_regular_image() {
                let mut file = NamedTempFile::new().expect("tempfile");
                file.write_all(b"\x89PNG\r\n\x1a\nabc").expect("write");
                let dir = tempfile::tempdir().expect("tempdir");
                let link = dir.path().join("image-link");
                std::os::unix::fs::symlink(file.path(), &link).expect("symlink");

                let out = run(&json!({ "path": link.to_str().expect("utf8 path") }))
                    .await
                    .expect("symlink to regular image accepted");
                assert_eq!(
                    out.get("media_type").and_then(Value::as_str),
                    Some("image/png")
                );
            }

            #[cfg(unix)]
            #[tokio::test]
            async fn rejects_device_alias_and_socket() {
                assert_not_regular(Path::new("/dev/null")).await;

                let dir = tempfile::tempdir().expect("tempdir");
                let link = dir.path().join("device-link");
                std::os::unix::fs::symlink("/dev/null", &link).expect("symlink");
                assert_not_regular(&link).await;

                let socket = dir.path().join("socket");
                let _listener = UnixListener::bind(&socket).expect("bind unix socket");
                assert_not_regular(&socket).await;
            }

            #[tokio::test]
            async fn rejects_unsupported_image_format() {
                let mut f = NamedTempFile::new().expect("tempfile");
                f.write_all(b"not an image").expect("write");
                let path = f.path().to_str().expect("utf8 path").to_owned();
                let err = run(&json!({ "path": path })).await.unwrap_err();
                assert!(
                    matches!(err, ToolError::UnsupportedImage { .. }),
                    "got {err:?}"
                );
            }

            #[tokio::test]
            async fn resolves_relative_path_against_cwd() {
                let dir = tempfile::tempdir().expect("tempdir");
                let path = dir.path().join("image.gif");
                std::fs::write(&path, b"GIF89a").expect("write");
                let out = run(&json!({
                    "path": "image.gif",
                    "cwd": dir.path().to_str().expect("utf8 cwd")
                }))
                .await
                .expect("ok");
                assert_eq!(
                    out.get("media_type").and_then(Value::as_str),
                    Some("image/gif")
                );
            }

            #[test]
            fn large_png_is_reencoded_under_target_cap() {
                let width = 2048u32;
                let height = 2048u32;
                let mut rgba = Vec::with_capacity((width * height * 4) as usize);
                let mut seed = 0x1234_5678u32;
                for _ in 0..(width * height) {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    rgba.push((seed >> 24) as u8);
                    rgba.push((seed >> 16) as u8);
                    rgba.push((seed >> 8) as u8);
                    rgba.push(255);
                }

                let mut png = Vec::new();
                image::codecs::png::PngEncoder::new(&mut png)
                    .write_image(&rgba, width, height, image::ExtendedColorType::Rgba8)
                    .expect("encode png");
                assert!(
                    png.len() > TARGET_OUTPUT_BYTES,
                    "fixture should exceed target cap, got {}",
                    png.len()
                );

                let media = prepare_media_bytes(&png, "image/png").expect("prepare media");
                assert_eq!(media.media_type, "image/jpeg");
                assert!(
                    media.bytes.len() <= TARGET_OUTPUT_BYTES,
                    "re-encoded media should be under target cap, got {}",
                    media.bytes.len()
                );
                assert!(media.bytes.starts_with(&[0xff, 0xd8, 0xff]));
            }
        }
    }

    pub(crate) mod shell_script {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/tools/shell_script.rs"
        ));
    }

    pub(crate) mod write_file {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/tools/write_file.rs"
        ));

        #[cfg(test)]
        mod tests {
            use super::*;
            use serde_json::json;
            use tempfile::tempdir;

            #[tokio::test]
            async fn writes_text_and_reports_byte_count() {
                let dir = tempdir().unwrap();
                let path = dir.path().join("out.txt");
                let path_str = path.to_str().unwrap();
                let out = run(&json!({"path": path_str, "new_string": "hello"}))
                    .await
                    .unwrap();
                assert!(out.starts_with("wrote 5 bytes to"));
                let read_back = std::fs::read_to_string(&path).unwrap();
                assert_eq!(read_back, "hello");
            }

            #[tokio::test]
            async fn empty_content_truncates_to_zero() {
                let dir = tempdir().unwrap();
                let path = dir.path().join("empty.txt");
                std::fs::write(&path, "preexisting").unwrap();
                let path_str = path.to_str().unwrap();
                run(&json!({"path": path_str, "new_string": ""}))
                    .await
                    .unwrap();
                let read_back = std::fs::read_to_string(&path).unwrap();
                assert!(read_back.is_empty());
            }

            #[tokio::test]
            async fn creates_missing_parent_directories() {
                let dir = tempdir().unwrap();
                let path = dir.path().join("a/b/c/file.txt");
                let path_str = path.to_str().unwrap();
                run(&json!({"path": path_str, "new_string": "hi"}))
                    .await
                    .unwrap();
                let read_back = std::fs::read_to_string(&path).unwrap();
                assert_eq!(read_back, "hi");
            }

            #[tokio::test]
            async fn rejects_existing_directory_path() {
                let dir = tempdir().unwrap();
                let path_str = dir.path().to_str().unwrap();
                let err = run(&json!({"path": path_str, "new_string": "x"}))
                    .await
                    .unwrap_err();
                assert!(matches!(err, ToolError::IsDirectory { .. }));
            }

            #[tokio::test]
            async fn rejects_missing_path_field() {
                let err = run(&json!({"new_string": "x"})).await.unwrap_err();
                assert!(matches!(err, ToolError::BadArgs { .. }));
            }

            #[tokio::test]
            async fn rejects_missing_new_string_field() {
                let err = run(&json!({"path": "/tmp/out"})).await.unwrap_err();
                assert!(matches!(err, ToolError::BadArgs { .. }));
            }

            #[tokio::test]
            async fn rejects_empty_path() {
                let err = run(&json!({"path": "", "new_string": "x"}))
                    .await
                    .unwrap_err();
                assert!(matches!(err, ToolError::BadArgs { .. }));
            }

            #[tokio::test]
            async fn replaces_one_exact_match() {
                let dir = tempdir().unwrap();
                let path = dir.path().join("file.txt");
                std::fs::write(&path, "alpha\nbeta\ngamma\n").unwrap();
                let out = run(&json!({
                    "path": path.to_str().unwrap(),
                    "old_string": "beta",
                    "new_string": "BETA"
                }))
                .await
                .unwrap();
                assert!(out.contains("edited"));
                assert_eq!(
                    std::fs::read_to_string(path).unwrap(),
                    "alpha\nBETA\ngamma\n"
                );
            }

            #[tokio::test]
            async fn exact_edit_allows_empty_replacement() {
                let dir = tempdir().unwrap();
                let path = dir.path().join("file.txt");
                std::fs::write(&path, "keep remove keep").unwrap();
                run(&json!({
                    "path": path.to_str().unwrap(),
                    "old_string": " remove",
                    "new_string": ""
                }))
                .await
                .unwrap();
                assert_eq!(std::fs::read_to_string(path).unwrap(), "keep keep");
            }

            #[tokio::test]
            async fn exact_edit_rejects_missing_or_ambiguous_match() {
                let dir = tempdir().unwrap();
                let path = dir.path().join("file.txt");
                std::fs::write(&path, "x x").unwrap();
                for old_string in ["missing", "x"] {
                    let err = run(&json!({
                        "path": path.to_str().unwrap(),
                        "old_string": old_string,
                        "new_string": "y"
                    }))
                    .await
                    .unwrap_err();
                    assert!(matches!(err, ToolError::BadArgs { .. }));
                }
            }
        }
    }

    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/tools/runtime.rs"));

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn capability_inventory_is_the_shipped_set() {
            assert_eq!(
                CAPABILITIES,
                &[
                    read_file::NAME,
                    read_image::NAME,
                    write_file::NAME,
                    process_exec::NAME,
                    shell_script::NAME,
                ]
            );
        }
    }
}

include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/runtime.rs"));
include!("support/tool_invocation.rs");

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hello_body_advertises_plugin_version() {
        let b = hello_body();
        assert_eq!(
            b.get("kind").and_then(Value::as_str),
            Some("basic-tools.hello")
        );
        assert_eq!(
            b.get("version").and_then(Value::as_str),
            Some(PLUGIN_VERSION)
        );
    }

    #[test]
    fn result_ok_body_carries_id_and_output() {
        let b = result_ok_body("call-1", Value::String("hello".into()));
        assert_eq!(
            b.get("kind").and_then(Value::as_str),
            Some("capability.result")
        );
        assert_eq!(b.get("id").and_then(Value::as_str), Some("call-1"));
        assert_eq!(b.get("output").and_then(Value::as_str), Some("hello"));
        assert!(!b.contains_key("error"));
    }

    #[test]
    fn result_error_body_carries_id_and_error() {
        let b = result_error_body("call-2", "boom");
        assert_eq!(
            b.get("kind").and_then(Value::as_str),
            Some("capability.result")
        );
        assert_eq!(b.get("id").and_then(Value::as_str), Some("call-2"));
        assert_eq!(b.get("error").and_then(Value::as_str), Some("boom"));
        assert!(!b.contains_key("output"));
    }

    // End-to-end dispatch: feed a `basic-tools.capability.invoke` event into
    // `handle_invoke` and verify a matching `capability.result { output }`
    // emerges on the writer channel.
    #[tokio::test]
    async fn dispatch_invoke_read_file_emits_result() {
        use std::io::Write;
        use tempfile::NamedTempFile;

        crate::tools::read_file::configure_max_bytes(1024 * 1024).ok();
        let mut f = NamedTempFile::new().expect("tempfile");
        write!(f, "abc").expect("write");
        let path = f.path().to_str().expect("utf8 path").to_owned();

        let (tx, mut rx) = mpsc::channel::<PluginOutgoing>(8);
        let body = json!({
            "kind": "basic-tools.capability.invoke",
            "id": "call-7",
            "capability": "read_file",
            "args": { "path": path }
        })
        .as_object()
        .expect("obj")
        .clone();

        handle_invoke(&tx, &body, None).await.expect("dispatch ok");

        let msg = rx.recv().await.expect("got reply");
        let line = msg.to_line();
        let v: Value = serde_json::from_str(&line).expect("json");
        let body = v.get("body").expect("body");
        assert_eq!(
            body.get("kind").and_then(Value::as_str),
            Some("capability.result")
        );
        assert_eq!(body.get("id").and_then(Value::as_str), Some("call-7"));
        assert_eq!(body.get("output").and_then(Value::as_str), Some("abc"));
    }

    // Invoke with a non-existent path produces a `capability.result { error }`.
    #[tokio::test]
    async fn dispatch_invoke_missing_file_emits_error() {
        crate::tools::read_file::configure_max_bytes(1024 * 1024).ok();
        let (tx, mut rx) = mpsc::channel::<PluginOutgoing>(8);
        let body = json!({
            "kind": "basic-tools.capability.invoke",
            "id": "call-8",
            "capability": "read_file",
            "args": { "path": "/definitely/does/not/exist/qzx" }
        })
        .as_object()
        .expect("obj")
        .clone();

        handle_invoke(&tx, &body, None).await.expect("dispatch ok");

        let msg = rx.recv().await.expect("got reply");
        let line = msg.to_line();
        let v: Value = serde_json::from_str(&line).expect("json");
        let body = v.get("body").expect("body");
        assert_eq!(
            body.get("kind").and_then(Value::as_str),
            Some("capability.result")
        );
        assert_eq!(body.get("id").and_then(Value::as_str), Some("call-8"));
        let err = body.get("error").and_then(Value::as_str).expect("error");
        assert!(err.contains("file not found"), "got: {err}");
        assert!(body.get("output").is_none());
    }

    // Missing `id` is dropped silently (no caller to address) — verify no
    // reply is emitted.
    #[tokio::test]
    async fn dispatch_invoke_missing_id_is_dropped() {
        let (tx, mut rx) = mpsc::channel::<PluginOutgoing>(8);
        let body = json!({
            "kind": "basic-tools.capability.invoke",
            "capability": "read_file",
            "args": { "path": "/tmp/whatever" }
        })
        .as_object()
        .expect("obj")
        .clone();
        handle_invoke(&tx, &body, None).await.expect("dispatch ok");
        // Drop the sender so try_recv returns Disconnected (or Empty if
        // we got here too fast).
        drop(tx);
        match rx.recv().await {
            None => {}
            Some(unexpected) => panic!("expected no reply, got {}", unexpected.to_line()),
        }
    }

    // Missing `capability` — but with a valid `id` — produces a result with
    // an error so the caller can correlate.
    #[tokio::test]
    async fn dispatch_invoke_missing_capability_emits_error() {
        let (tx, mut rx) = mpsc::channel::<PluginOutgoing>(8);
        let body = json!({
            "kind": "basic-tools.capability.invoke",
            "id": "call-9"
        })
        .as_object()
        .expect("obj")
        .clone();
        handle_invoke(&tx, &body, None).await.expect("dispatch ok");
        let msg = rx.recv().await.expect("reply");
        let line = msg.to_line();
        let v: Value = serde_json::from_str(&line).expect("json");
        let body = v.get("body").expect("body");
        assert_eq!(body.get("id").and_then(Value::as_str), Some("call-9"));
        assert!(body.get("error").is_some());
    }

    // The plugin event loop must not let one long-running tool invocation
    // block later independent invocations. Graphs rely on this for async
    // branch execution: a fast node should not wait behind a slow sibling.
    #[tokio::test]
    async fn dispatch_ignores_unrelated_events() {
        let (tx, mut rx) = mpsc::channel::<PluginOutgoing>(8);
        let body = json!({ "kind": "ollama.stream.delta", "text": "hi" })
            .as_object()
            .expect("obj")
            .clone();
        handle_invoke(&tx, &body, None).await.expect("dispatch ok");
        drop(tx);
        assert!(rx.recv().await.is_none());
    }
}

#[cfg(test)]
mod admission_tests {
    use super::*;
    use serde_json::json;
    use tokio::time::{timeout, Duration};

    #[tokio::test]
    async fn minimal_fallback_failure_reaches_supervisor_and_releases_registration() {
        let (out, mut incoming) = mpsc::channel(4);
        let cancels: Cancels = Arc::new(Mutex::new(HashMap::new()));
        let body =
            json!({"kind": "basic-tools.capability.invoke", "id": "x".repeat(16 * 1024 * 1024),
            "capability": "process.exec", "args": {"argv": []}})
            .as_object()
            .unwrap()
            .clone();
        let task = spawn_tool_invoke(&out, &body, &cancels);
        assert!(matches!(
            task.await.unwrap(),
            Err(TransportError::FrameTooLarge { .. })
        ));
        assert!(cancels.lock().unwrap().is_empty());
        assert!(incoming.try_recv().is_err());
    }

    #[tokio::test]
    async fn idle_writer_closure_and_terminal_stdin_are_not_parse_noise() {
        for fault in [
            None,
            Some(TransportError::InvalidUtf8),
            Some(TransportError::FrameTooLarge {
                bytes: 99,
                limit_bytes: 1,
            }),
        ] {
            let (out, incoming) = mpsc::channel(4);
            let (input, mut envelopes) = mpsc::channel(4);
            if let Some(error) = fault {
                input.send(Err(error)).await.unwrap();
            } else {
                drop(incoming);
            }
            assert!(timeout(
                Duration::from_secs(2),
                run_dispatch_loop(&out, &mut envelopes, false)
            )
            .await
            .unwrap()
            .is_err());
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod prepared_write_wire {
    use super::*;
    use serde_json::json;
    use std::{fs, path::Path};

    use crate::tools::write_preparations::WritePreparations;
    use std::time::Duration;

    const TEST_WAIT: Duration = Duration::from_secs(3);

    // Dropping release also unblocks the worker on an assertion failure.
    fn pause_work(
        test_id: &'static str,
        skip: usize,
    ) -> (
        WritePreparations,
        oneshot::Receiver<()>,
        std::sync::mpsc::Sender<()>,
    ) {
        let (started, waiting) = oneshot::channel();
        let (release, paused) = std::sync::mpsc::channel();
        let gate = Mutex::new((skip, Some(started), paused));
        let mut writes = WritePreparations::default();
        writes.before_work = Some(Arc::new(move |id| {
            if id == test_id {
                let mut gate = gate.lock().unwrap();
                if gate.0 > 0 {
                    gate.0 -= 1;
                } else if let Some(started) = gate.1.take() {
                    started.send(()).unwrap();
                    let _ = gate.2.recv_timeout(Duration::from_secs(10));
                }
            }
        }));
        (writes, waiting, release)
    }

    struct Backend {
        input: mpsc::Sender<Result<Envelope, TransportError>>,
        output: mpsc::Receiver<PluginOutgoing>,
        task: tokio::task::JoinHandle<Result<(), TransportError>>,
    }

    impl Backend {
        fn new() -> Self {
            Self::with_writes(WritePreparations::default())
        }

        fn with_writes(writes: WritePreparations) -> Self {
            let (input, mut envelopes) = mpsc::channel(8);
            let (out, output) = mpsc::channel(8);
            let task =
                tokio::spawn(
                    async move { dispatch(&out, &mut envelopes, true, Some(writes)).await },
                );
            Self {
                input,
                output,
                task,
            }
        }

        async fn send(&self, body: Value) {
            let line =
                json!({"type":"event", "from":"engine", "ts":"2026-12-02T00:00:00Z", "body":body});
            self.input
                .send(Ok(Envelope::parse_line(&line.to_string()).unwrap()))
                .await
                .unwrap();
        }

        async fn request(&mut self, body: Value, response_kind: &str) -> Value {
            let id = body["id"].clone();
            self.send(body).await;
            self.receive(id, response_kind).await
        }

        async fn receive(&mut self, id: Value, kind: &str) -> Value {
            let message = tokio::time::timeout(TEST_WAIT, self.output.recv())
                .await
                .unwrap()
                .unwrap();
            let response: Value = serde_json::from_str(&message.to_line()).unwrap();
            assert_eq!(response["body"]["id"], id);
            assert_eq!(response["body"]["kind"], kind);
            response["body"].clone()
        }

        async fn ingress_barrier(&mut self) {
            let reply = self.request(json!({"kind":"basic-tools.capability.invoke", "id":"barrier", "capability":"write_file"}), "capability.result").await;
            assert!(reply["error"].is_string());
        }

        async fn prepare(&mut self, cwd: &Path, id: &str, args: Value) -> Value {
            self.request(
                json!({"kind":"basic-tools.write.prepare", "id":id, "cwd":cwd, "args":args}),
                "basic-tools.write.prepared",
            )
            .await
        }

        async fn execute(&mut self, id: &str, handle: Option<&Value>, args: Value) -> Value {
            let mut body = json!({"kind":"basic-tools.write.execute", "id":id, "args":args});
            if let Some(handle) = handle {
                body["handle"] = handle.clone();
            }
            self.request(body, "basic-tools.write.result").await
        }

        async fn finish(self) {
            drop(self.input);
            self.task.await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn discard_while_prepare_is_blocked_releases_late_pins() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let args = json!({"path":"leaf", "new_string":"untouched"});
        let (writes, waiting, release) = pause_work("late", 0);
        let mut backend = Backend::with_writes(writes);
        backend
            .send(json!({"kind":"basic-tools.write.prepare", "id":"late", "cwd":cwd, "args":args}))
            .await;
        tokio::time::timeout(TEST_WAIT, waiting)
            .await
            .unwrap()
            .unwrap();
        backend
            .send(json!({"kind":"basic-tools.write.discard", "id":"late"}))
            .await;
        backend.ingress_barrier().await;
        release.send(()).unwrap();
        // Observe the next prepare: the earlier completion must have been dropped.
        assert!(backend.prepare(cwd, "later", args.clone()).await["output"].is_object());
        assert!(backend.prepare(cwd, "late", args).await["output"].is_object());
        assert!(!cwd.join("leaf").exists());
        backend.finish().await;
    }

    #[tokio::test]
    async fn admitted_writes_stay_in_order_while_discard_and_control_progress() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let leaf = cwd.join("leaf");
        fs::write(&leaf, "start").unwrap();
        let first = json!({"path":"leaf", "old_string":"start", "new_string":"mid"});
        let second = json!({"path":"leaf", "old_string":"mid", "new_string":"done"});
        let (writes, waiting, release) = pause_work("first", 1);
        let mut backend = Backend::with_writes(writes);
        let a = backend.prepare(cwd, "first", first.clone()).await;
        let b = backend.prepare(cwd, "second", second.clone()).await;
        let a = json!({"kind":"basic-tools.write.execute", "id":"first", "handle":a["output"]["handle"], "args":first});
        backend.send(a.clone()).await;
        tokio::time::timeout(TEST_WAIT, waiting)
            .await
            .unwrap()
            .unwrap();
        backend.send(json!({"kind":"basic-tools.write.execute", "id":"second", "handle":b["output"]["handle"], "args":second})).await;
        backend.send(a).await;
        for id in ["first", "second"] {
            backend
                .send(json!({"kind":"basic-tools.write.discard", "id":id}))
                .await;
        }
        backend.ingress_barrier().await;
        assert_eq!(fs::read_to_string(&leaf).unwrap(), "start");
        release.send(()).unwrap();
        for id in ["first", "second"] {
            assert!(
                backend.receive(json!(id), "basic-tools.write.result").await["output"].is_string()
            );
        }
        assert_eq!(fs::read_to_string(&leaf).unwrap(), "done");
        backend.finish().await;
    }

    #[tokio::test]
    async fn writer_loss_does_not_wait_for_the_blocked_native_worker() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let (writes, waiting, release) = pause_work("slow", 0);
        let backend = Backend::with_writes(writes);
        backend.send(json!({"kind":"basic-tools.write.prepare", "id":"slow", "cwd":cwd, "args":{"path":"leaf","new_string":"unused"}})).await;
        tokio::time::timeout(TEST_WAIT, waiting)
            .await
            .unwrap()
            .unwrap();
        drop(backend.output);
        assert!(matches!(
            tokio::time::timeout(TEST_WAIT, backend.task)
                .await
                .unwrap()
                .unwrap(),
            Err(TransportError::WriterClosed)
        ));
        release.send(()).unwrap();
        assert!(!cwd.join("leaf").exists());
    }

    #[tokio::test]
    async fn stdin_eof_does_not_wait_for_a_blocked_prepare() {
        let dir = tempfile::tempdir().unwrap();
        let (writes, waiting, release) = pause_work("slow", 0);
        let backend = Backend::with_writes(writes);
        backend.send(json!({"kind":"basic-tools.write.prepare", "id":"slow", "cwd":dir.path(), "args":{"path":"leaf","new_string":"unused"}})).await;
        tokio::time::timeout(TEST_WAIT, waiting)
            .await
            .unwrap()
            .unwrap();
        drop(backend.input);
        tokio::time::timeout(TEST_WAIT, backend.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        release.send(()).unwrap();
        assert!(!dir.path().join("leaf").exists());
    }

    #[tokio::test]
    async fn stdin_eof_lets_a_started_write_finish() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let leaf = cwd.join("leaf");
        fs::write(&leaf, "start").unwrap();
        let args = json!({"path":"leaf", "old_string":"start", "new_string":"done"});
        // Skip the prepare; hold the execute once it has started.
        let (writes, waiting, release) = pause_work("slow", 1);
        let mut backend = Backend::with_writes(writes);
        let prepared = backend.prepare(cwd, "slow", args.clone()).await;
        backend.send(json!({"kind":"basic-tools.write.execute", "id":"slow", "handle":prepared["output"]["handle"], "args":args})).await;
        tokio::time::timeout(TEST_WAIT, waiting)
            .await
            .unwrap()
            .unwrap();
        let Backend {
            input,
            mut output,
            task,
        } = backend;
        drop(input);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!task.is_finished(), "quit must wait for the started write");
        release.send(()).unwrap();
        let message = tokio::time::timeout(TEST_WAIT, output.recv())
            .await
            .unwrap()
            .unwrap();
        let reply: Value = serde_json::from_str(&message.to_line()).unwrap();
        assert_eq!(reply["body"]["kind"], "basic-tools.write.result");
        assert!(reply["body"]["output"].is_string(), "{reply}");
        tokio::time::timeout(TEST_WAIT, task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(fs::read_to_string(&leaf).unwrap(), "done");
    }

    #[tokio::test]
    async fn private_prepare_edits_content_and_consumes_once_without_raw_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().canonicalize().unwrap();
        let mut backend = Backend::new();
        let leaf = cwd.join("leaf");
        let original = json!({"path":"leaf", "new_string":"original"});
        let edited = json!({"path":"leaf", "new_string":"edited"});
        let raw = backend.request(json!({"kind":"basic-tools.capability.invoke", "id":"raw", "capability":"write_file", "args":{"path":leaf, "new_string":"bypass"}}), "capability.result").await;
        assert!(raw["error"]
            .as_str()
            .unwrap()
            .contains("requires a prepared write"));
        let prepared = backend.prepare(&cwd, "assessment", original).await;
        assert_eq!(prepared["output"]["resolved"], json!(leaf));
        let handle = &prepared["output"]["handle"];
        assert!(handle.is_string());
        assert!(!leaf.exists());
        let reply = backend
            .execute("assessment", Some(handle), edited.clone())
            .await;
        assert_eq!(reply["output"], "wrote 6 bytes to leaf");
        assert_eq!(fs::read(&leaf).unwrap(), b"edited");
        fs::write(&leaf, "after").unwrap();
        assert!(backend.execute("assessment", Some(handle), edited).await["error"].is_string());
        assert_eq!(fs::read(&leaf).unwrap(), b"after");
        backend.finish().await;
    }

    #[tokio::test]
    async fn absent_wrong_discarded_and_previous_instance_handles_are_inert() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let mut backend = Backend::new();
        let args = json!({"path":"leaf", "new_string":"no"});
        let a = backend.prepare(cwd, "a", args.clone()).await;
        let b = backend.prepare(cwd, "b", args.clone()).await;
        let ah = &a["output"]["handle"];
        let bh = &b["output"]["handle"];
        assert!(ah.is_string() && bh.is_string());
        assert!(backend.prepare(cwd, "b", args.clone()).await["error"].is_string());
        assert!(backend.execute("outer-a", Some(ah), args.clone()).await["error"].is_string());
        assert!(backend.execute("a", Some(bh), args.clone()).await["error"].is_string());
        assert!(backend.execute("a", Some(ah), args.clone()).await["error"].is_string());
        assert!(backend.execute("b", None, args.clone()).await["error"].is_string());
        let c = backend.prepare(cwd, "c", args.clone()).await;
        assert!(c["output"]["handle"].is_string());
        for _ in 0..2 {
            backend
                .send(json!({"kind":"basic-tools.write.discard", "id":"c"}))
                .await;
        }
        assert!(backend
            .execute("c", Some(&c["output"]["handle"]), args.clone())
            .await["error"]
            .is_string());
        backend.finish().await;
        let mut successor = Backend::new();
        let next = successor.prepare(cwd, "a", args.clone()).await;
        assert!(next["output"]["handle"].is_string());
        assert!(successor.execute("a", Some(ah), args).await["error"].is_string());
        assert!(!cwd.join("leaf").exists());
        successor.finish().await;
    }

    #[tokio::test]
    async fn edited_destination_or_operation_and_retargeted_alias_do_not_write() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let mut backend = Backend::new();
        let args = json!({"path":"alias", "new_string":"replacement"});
        fs::write(cwd.join("leaf"), "first").unwrap();
        fs::write(cwd.join("other"), "second").unwrap();
        symlink("leaf", cwd.join("alias")).unwrap();
        for (case, edited, reason) in [
            (
                "path",
                json!({"path":"other","new_string":"bad"}),
                "destination",
            ),
            (
                "operation",
                json!({"path":"alias","old_string":"first","new_string":"bad"}),
                "operation",
            ),
        ] {
            let prepared = backend.prepare(cwd, case, args.clone()).await;
            let reply = backend
                .execute(case, Some(&prepared["output"]["handle"]), edited)
                .await;
            assert!(reply["error"].as_str().unwrap().contains(reason));
        }
        let prepared = backend.prepare(cwd, "retarget", args.clone()).await;
        fs::remove_file(cwd.join("alias")).unwrap();
        symlink("other", cwd.join("alias")).unwrap();
        assert!(backend
            .execute("retarget", Some(&prepared["output"]["handle"]), args)
            .await["error"]
            .is_string());
        assert_eq!(fs::read(cwd.join("leaf")).unwrap(), b"first");
        assert_eq!(fs::read(cwd.join("other")).unwrap(), b"second");
        backend.finish().await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn plugin_stdin_eof_reaps_shell_and_kills_its_child_without_sweeping_reaped_jobs() {
    use serde_json::{json, Value};
    use std::{process::Stdio, time::Duration};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::process::Command;

    struct KillGroupOnFailure(i32);
    impl Drop for KillGroupOnFailure {
        fn drop(&mut self) {
            // Process groups reported by the two fixture shells only.
            unsafe { libc::killpg(self.0, libc::SIGKILL) };
        }
    }

    let mut plugin = Command::new(env!("CARGO_BIN_EXE_basic-tools"))
        .args(["--read-file-max-bytes", "4096"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = plugin.stdin.take().unwrap();
    let mut output = BufReader::new(plugin.stdout.take().unwrap()).lines();
    let dir = tempfile::tempdir().unwrap();
    let ts = "2026-12-02T00:00:00Z";
    tokio::time::timeout(Duration::from_secs(5), async {
        let ready: Value =
            serde_json::from_str(&output.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(ready["body"]["kind"], "ready");
        input
            .write_all(
                format!(
                    "{}\n",
                    json!({
                        "type":"system", "from":"composition", "ts":ts, "body":{"kind":"ready_ok"}
                    })
                )
                .as_bytes(),
            )
            .await
            .unwrap();

        let mut jobs = Vec::new();
        for (id, script) in [
            (
                "background",
                "sleep 30 </dev/null >/dev/null 2>&1 & printf '%s %s\n' \"$$\" \"$!\"",
            ),
            ("active", "sleep 30 & printf '%s %s\n' \"$$\" \"$!\"; wait"),
        ] {
            input.write_all(format!("{}\n", json!({
                "type":"event", "from":"composition", "ts":ts, "body":{
                    "kind":"basic-tools.capability.invoke", "id":id, "capability":"process.exec",
                    "args":{"argv":["/bin/sh", "-c", script], "cwd":dir.path(),
                        "timeout":{"present":false,"milliseconds":0}}
                }
            })).as_bytes()).await.unwrap();
            loop {
                let line: Value =
                    serde_json::from_str(&output.next_line().await.unwrap().unwrap()).unwrap();
                let body = &line["body"];
                if body["id"] != id {
                    continue;
                }
                let row = if id == "active" && body["kind"] == "capability.stream" {
                    &body["text"]
                } else if id == "background" && body["kind"] == "capability.result" {
                    &body["output"]["stdout"]
                } else {
                    continue;
                };
                let pids: Vec<i32> = row
                    .as_str()
                    .unwrap()
                    .split_whitespace()
                    .map(|pid| pid.parse().unwrap())
                    .collect();
                assert_eq!(pids.len(), 2);
                jobs.push((KillGroupOnFailure(pids[0]), pids[1]));
                assert_eq!(unsafe { libc::getpgid(pids[1]) }, pids[0]);
                break;
            }
        }
        let [(background, background_child), (active, child)] = jobs.as_slice() else {
            unreachable!()
        };
        assert_eq!(unsafe { libc::getpgid(active.0) }, active.0);
        assert_ne!(active.0 as u32, plugin.id().unwrap());

        drop(input);
        assert!(plugin.wait().await.unwrap().success());
        assert_eq!(
            unsafe { libc::kill(active.0, 0) },
            -1,
            "leader must be reaped"
        );
        assert_eq!(unsafe { libc::getpgid(*background_child) }, background.0);
        loop {
            let status = Command::new("/bin/ps")
                .args(["-o", "stat=", "-p", &child.to_string()])
                .output()
                .await
                .unwrap();
            if !status.status.success() || status.stdout.trim_ascii_start().starts_with(b"Z") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("EOF must exit the plugin and terminate the active group");
}
