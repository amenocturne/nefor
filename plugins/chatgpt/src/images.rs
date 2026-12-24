//! Making an image: one request to the service's images endpoint, as Codex
//! makes it.

use std::path::Path;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::account;
use crate::dispatcher::{field, Events};
use crate::error::{ChatgptError, Stop};

/// The one Codex asks for.
const MODEL: &str = "gpt-image-2";

#[derive(Serialize)]
struct ImageRequest<'a> {
    prompt: &'a str,
    background: &'a str,
    model: &'a str,
    quality: &'a str,
    size: &'a str,
}

#[derive(Deserialize)]
struct ImageResponse {
    data: Vec<Image>,
}

#[derive(Deserialize)]
struct Image {
    b64_json: String,
}

pub(crate) async fn answer(events: Events, body: Value) -> Result<Value, Stop> {
    let provider = &events.provider;
    let request = ImageRequest {
        prompt: field(&body, "prompt")
            .ok_or_else(|| "the request says nothing about the image: no `prompt`".to_owned())?,
        background: field(&body, "background").unwrap_or("auto"),
        model: field(&body, "model").unwrap_or(MODEL),
        quality: field(&body, "quality").unwrap_or("auto"),
        size: field(&body, "size").unwrap_or("auto"),
    };
    let auth = account::credentials(provider)
        .await
        .map_err(|error| match error {
            ChatgptError::NotConnected => "auth not connected; cannot make an image".to_owned(),
            error => error.to_string(),
        })?;
    // Nothing arrives before the image is done, which takes as long as a
    // silent stream may.
    let limit = provider.client.limits().idle;
    let response: ImageResponse = provider
        .web
        .post("images/generations", &request, &auth, limit)
        .await
        .map_err(|error| error.to_string())?;
    let image = response
        .data
        .into_iter()
        .next()
        .ok_or_else(|| "the service returned no image".to_owned())?
        .b64_json;
    match field(&body, "file") {
        None => Ok(json!({ "base64": image })),
        Some(file) => {
            save(Path::new(file), &image).await?;
            Ok(json!({ "file": file }))
        }
    }
}

async fn save(file: &Path, image: &str) -> Result<(), String> {
    let bytes = STANDARD
        .decode(image)
        .map_err(|error| format!("the image cannot be read: {error}"))?;
    tokio::fs::write(file, bytes)
        .await
        .map_err(|error| format!("{}: {error}", file.display()))
}
