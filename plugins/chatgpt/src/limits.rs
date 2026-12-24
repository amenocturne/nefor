//! What is left of the plan.

use reqwest::header::HeaderMap;
use serde_json::{json, Value};

use crate::service::Failure;
use crate::{known, Provider};

pub(crate) async fn reply(provider: &Provider) -> Result<Value, Failure> {
    let login = provider.account.login().await?;
    let base = &provider.service.base_url;
    let url = match base.strip_suffix("/codex") {
        Some(backend) => format!("{backend}/wham/usage"),
        None => format!("{base}/usage"),
    };
    let usage = provider
        .service
        .get(url, &login, "application/json")
        .await?;
    let credits = &usage["credits"];
    let credits = credits.is_object().then(|| {
        known(json!({
            "has_credits": credits["has_credits"], "unlimited": credits["unlimited"], "balance": credits["balance"],
        }))
    });
    let windows = ["primary", "secondary"].map(|id| {
        let window = &usage["rate_limit"][format!("{id}_window")];
        let (used, seconds) = (&window["used_percent"], &window["limit_window_seconds"]);
        of_window(
            id,
            used.as_f64(),
            seconds.as_u64(),
            window["reset_at"].as_i64(),
        )
    });
    Ok(json!({"windows": told(windows), "plan": usage["plan_type"], "credits": credits}))
}

/// What the headers of an answer say, if they do.
pub(crate) fn of_headers(headers: &HeaderMap) -> Option<Value> {
    let windows = ["primary", "secondary"].map(|id| {
        let header = |name| headers.get(format!("x-codex-{id}-{name}"))?.to_str().ok();
        let minutes: Option<u64> = header("window-minutes").and_then(|text| text.parse().ok());
        let used = header("used-percent").and_then(|text| text.parse().ok());
        let reset_at = header("reset-at").and_then(|text| text.parse().ok());
        of_window(id, used, minutes.map(|minutes| minutes * 60), reset_at)
    });
    let windows = told(windows);
    (!windows.is_empty()).then(|| json!({"windows": windows}))
}

fn told(windows: [Option<Value>; 2]) -> Vec<Value> {
    windows.into_iter().flatten().collect()
}

fn of_window(
    id: &str,
    used: Option<f64>,
    seconds: Option<u64>,
    reset_at: Option<i64>,
) -> Option<Value> {
    Some(known(json!({
        "id": id, "used_percent": used?, "window_seconds": seconds, "reset_at": reset_at,
    })))
}
