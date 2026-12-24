//! `read_image`: a picture as a model gets it, in base64 and not too large.

use std::fs;
use std::path::Path;

use base64::prelude::{Engine, BASE64_STANDARD};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageFormat, ImageResult, Rgb, RgbImage};
use serde_json::{json, Value};

use crate::error::{object, ToolError};
use crate::read::{path_to_read, regular_file};

const NAME: &str = "read_image";

/// A larger one is hardly a screenshot, and would have to be held in memory.
const MOST_READ_BYTES: u64 = 50 * 1024 * 1024;
/// A larger one is made smaller for the provider.
const MOST_SENT_BYTES: usize = 5 * 1024 * 1024;

/// Tried in this order. The last one is the answer if none fits.
const LONGEST_EDGES: [u32; 7] = [2048, 1600, 1280, 1024, 768, 512, 384];
const JPEG_QUALITIES: [u8; 6] = [85, 75, 65, 55, 45, 35];

pub(crate) fn read_image(args: &Value) -> Result<Value, ToolError> {
    let path = &path_to_read(NAME, object(NAME, args)?)?;
    let size = regular_file(path)?.len();
    if size > MOST_READ_BYTES {
        return Err(ToolError::ImageTooLarge {
            size,
            cap: MOST_READ_BYTES,
            path: path.clone(),
        });
    }
    let unsupported = || ToolError::UnsupportedImage { path: path.clone() };
    let mut bytes = fs::read(path).map_err(ToolError::at(path))?;
    let mut format = match image::guess_format(&bytes) {
        Ok(
            format @ (ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP),
        ) => format,
        _ => return Err(unsupported()),
    };
    if bytes.len() > MOST_SENT_BYTES {
        bytes = smaller_jpeg(&bytes).map_err(|_| unsupported())?;
        format = ImageFormat::Jpeg;
    }
    let filename = Path::new(path).file_name().and_then(|name| name.to_str());
    Ok(json!({
        "type": "media",
        "media_type": format.to_mime_type(),
        "filename": filename.unwrap_or(path),
        "data": BASE64_STANDARD.encode(bytes),
    }))
}

fn smaller_jpeg(bytes: &[u8]) -> ImageResult<Vec<u8>> {
    let image = image::load_from_memory(bytes)?;
    let mut jpeg = Vec::new();
    for longest_edge in LONGEST_EDGES {
        let pixels = on_white(&shrink(&image, longest_edge));
        for quality in JPEG_QUALITIES {
            jpeg.clear();
            JpegEncoder::new_with_quality(&mut jpeg, quality).encode_image(&pixels)?;
            if jpeg.len() <= MOST_SENT_BYTES {
                return Ok(jpeg);
            }
        }
    }
    Ok(jpeg)
}

fn shrink(image: &DynamicImage, longest_edge: u32) -> DynamicImage {
    let (width, height) = image.dimensions();
    let longest = width.max(height);
    if longest <= longest_edge {
        return image.clone();
    }
    let ratio = longest_edge as f32 / longest as f32;
    let scaled = |edge: u32| ((edge as f32 * ratio).round() as u32).max(1);
    image.resize(scaled(width), scaled(height), FilterType::Triangle)
}

/// JPEG has no transparency.
fn on_white(image: &DynamicImage) -> RgbImage {
    let image = image.to_rgba8();
    RgbImage::from_fn(image.width(), image.height(), |x, y| {
        let [red, green, blue, alpha] = image.get_pixel(x, y).0.map(u16::from);
        let blend = |color| ((color * alpha + 255 * (255 - alpha)) / 255) as u8;
        Rgb([red, green, blue].map(blend))
    })
}
