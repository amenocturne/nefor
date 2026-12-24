//! Making an image: one request to the service's images endpoint, as Codex makes it.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};

use crate::service::Failure;
use crate::{text, Provider};

pub(crate) async fn reply(provider: &Provider, asked: &Value) -> Result<Value, Failure> {
    let option = |name, usual| match text(asked, name) {
        "" => usual,
        given => given,
    };
    let body = json!({
        "prompt": text(asked, "prompt"),
        "background": option("background", "auto"),
        // The one Codex asks for.
        "model": option("model", "gpt-image-2"),
        "quality": option("quality", "auto"),
        "size": option("size", "auto"),
    });
    let login = provider.account.login().await?;
    // Nothing arrives before the image is done, which takes as long as a silent answer may.
    let limit = provider.service.event_within;
    let made = provider
        .service
        .post("images/generations", &login, &body, limit)
        .await?;
    let Some(image) = made["data"][0]["b64_json"].as_str() else {
        return Err("the service returned no image".to_owned().into());
    };
    let file = text(asked, "file");
    if file.is_empty() {
        return Ok(json!({"base64": image}));
    }
    let image = STANDARD.decode(image);
    let image = image.map_err(|error| format!("the image cannot be read: {error}"))?;
    let written = tokio::fs::write(file, image).await;
    written.map_err(|error| format!("{file}: {error}"))?;
    Ok(json!({"file": file}))
}
