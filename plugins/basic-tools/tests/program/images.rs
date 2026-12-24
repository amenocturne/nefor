//! `read_image`.

use base64::prelude::{Engine, BASE64_STANDARD};
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};
use serde_json::json;

use crate::program::Program;

/// A strip at the left is black and transparent. The rest is noise, which makes the file large.
fn noise(width: u32, height: u32) -> Vec<u8> {
    let mut seed = 0x1234_5678_u32;
    let mut pixels = Vec::new();
    for position in 0..width * height {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let [red, green, blue, _] = seed.to_be_bytes();
        pixels.extend(match position % width < width / 8 {
            true => [0; 4],
            false => [red, green, blue, 255],
        });
    }
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(&pixels, width, height, ExtendedColorType::Rgba8)
        .unwrap();
    png
}

#[test]
fn a_picture_is_recognised_by_its_bytes_and_given_as_it_is() {
    let mut program = Program::start();
    let cwd = program.folder.path("home");
    for (bytes, media_type, data) in [
        (
            &b"\x89PNG\r\n\x1a\nabc"[..],
            "image/png",
            "iVBORw0KGgphYmM=",
        ),
        (b"\x89PNG\r\n\x1a\nabcd", "image/png", "iVBORw0KGgphYmNk"),
        (b"\xff\xd8\xff\xe0", "image/jpeg", "/9j/4A=="),
        (b"GIF87a", "image/gif", "R0lGODdh"),
        (b"GIF89a", "image/gif", "R0lGODlh"),
        (b"RIFF1234WEBP", "image/webp", "UklGRjEyMzRXRUJQ"),
    ] {
        program.folder.put("home/picture.txt", bytes);
        let read = program.ask("read_image", json!({"path": "picture.txt", "cwd": cwd}));
        assert_eq!(
            read.unwrap(),
            json!({"type": "media", "media_type": media_type, "filename": "picture.txt", "data": data})
        );
    }
}

#[test]
fn a_large_picture_becomes_a_smaller_one_on_white() {
    let mut program = Program::start();
    let png = noise(2200, 1000);
    assert!(png.len() > 5 * 1024 * 1024, "{}", png.len());
    program.folder.put("large.png", &png);
    let media = program.ask("read_image", json!({"path": "large.png"}));
    let media = media.unwrap();
    assert_eq!(media["media_type"], "image/jpeg");
    assert_eq!(media["filename"], "large.png");
    let jpeg = BASE64_STANDARD.decode(media["data"].as_str().unwrap());
    let jpeg = jpeg.unwrap();
    assert!(jpeg.len() <= 5 * 1024 * 1024, "{}", jpeg.len());
    let picture = image::load_from_memory(&jpeg).unwrap().to_rgb8();
    assert_eq!(picture.dimensions(), (2048, 931));
    let transparent = picture.get_pixel(100, 100);
    assert!(transparent.0.iter().all(|&color| color > 250));
}

#[test]
fn what_is_no_picture_is_refused() {
    let mut program = Program::start();
    // It is too large to be given as it is.
    let mut broken = b"\x89PNG\r\n\x1a\n".to_vec();
    broken.resize(5 * 1024 * 1024 + 1, 0);
    let fakes = [
        &b""[..],
        b"text",
        b"RIFF1234WAVE",
        b"\xff\xd8",
        b"BM123456",
        &broken,
    ];
    for bytes in fakes {
        program.folder.put("file.png", bytes);
        let refused = program.ask("read_image", json!({"path": "file.png"}));
        assert_eq!(refused.unwrap_err(), "unsupported image format: file.png");
    }
    let huge = program.folder.put("huge.png", b"\x89PNG\r\n\x1a\n");
    let huge = std::fs::File::options().write(true).open(huge).unwrap();
    huge.set_len(50 * 1024 * 1024 + 1).unwrap();
    let refused = program.ask("read_image", json!({"path": "huge.png"}));
    assert_eq!(
        refused.unwrap_err(),
        "image file too large (52428801 bytes; cap is 52428800 bytes): huge.png"
    );
}
