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
        Duration::from_secs(20),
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
    let width = 2200u32;
    let height = 1000u32;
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
    let reencoded = image::load_from_memory(&media.bytes).expect("decode media");
    assert_eq!(reencoded.width(), 2048, "the largest variant that fits");
}
