//! The person's ChatGPT account: signing in and out, credentials for each
//! request, and what is left of the plan.

use std::sync::Arc;

use serde_json::{json, Value};

use crate::auth::store::AccessToken;
use crate::auth::{refresh, AuthSnapshot, AuthState, LoginStartOutcome};
use crate::dispatcher::{field, Events, Provider, Sent};
use crate::error::{ChatgptError, Stop};
use crate::responses::UsageSnapshot;

/// Says how the sign-in stands.
pub(crate) async fn report(provider: &Provider) -> Sent {
    let auth = provider.auth.snapshot().await;
    let mut body = json!({ "state": auth.state.wire_str() });
    if let AuthState::Error(message) = &auth.state {
        body["message"] = message.as_str().into();
    }
    if let Some(source) = auth.source {
        body["source"] = source.wire_str().into();
    }
    provider.send("account", body).await
}

pub(crate) async fn set_token(provider: &Arc<Provider>, body: &Value) -> Sent {
    let Some(token) = field(body, "token") else {
        tracing::warn!("token.set without a token; ignoring");
        return Ok(());
    };
    provider.auth.apply_auth_set(token.to_owned()).await;
    report(provider).await
}

pub(crate) async fn sign_in(provider: &Arc<Provider>) -> Sent {
    let started = provider.auth.begin_login().await;
    report(provider).await?;
    let LoginStartOutcome::Started(lease) = started else {
        return Ok(());
    };
    let provider = provider.clone();
    provider.clone().spawn(async move {
        let failure = match provider.auth.oauth.sign_in().await {
            Ok(tokens) => match provider.auth.apply_login_result(lease, tokens).await {
                Ok(true) => return report(&provider).await,
                // A logout or another login came first.
                Ok(false) => return Ok(()),
                Err(error) => format!("apply login: {error}"),
            },
            Err(error) => format!("login: {error}"),
        };
        match provider.auth.apply_login_error(lease, failure).await {
            Some(_) => report(&provider).await,
            None => Ok(()),
        }
    });
    Ok(())
}

pub(crate) async fn sign_out(provider: &Arc<Provider>) -> Sent {
    provider.signed_out.notify_waiters();
    let tokens = provider.auth.snapshot().await.tokens;
    provider.auth.apply_logout().await;
    // The service is told in the background, and need not agree: this side
    // has forgotten the login. A token from `token.set` has no refresh token.
    if let Some(tokens) = tokens.filter(|tokens| !tokens.refresh_token.0.is_empty()) {
        let url = provider.auth.oauth.url("revoke");
        provider.spawn(async move {
            if let Err(error) = refresh::revoke_tokens(&tokens.refresh_token, &url).await {
                tracing::warn!(%error, "logout: the refresh token was not revoked");
            }
            Ok(())
        });
    }
    report(provider).await
}

/// Valid credentials, refreshed when they are about to expire.
pub(crate) async fn credentials(provider: &Provider) -> Result<AuthSnapshot, ChatgptError> {
    if provider.auth.snapshot().await.state != AuthState::Connected {
        return Err(ChatgptError::NotConnected);
    }
    let auth = provider.auth.clone();
    finish_refresh(provider, async move { auth.current_access_token().await }).await?;
    Ok(provider.auth.snapshot().await)
}

/// A refresh can use up the refresh token, so once it has started its answer
/// has to be saved, even when the request that needed it is cancelled or the
/// process stops.
async fn finish_refresh(
    provider: &Provider,
    refresh: impl std::future::Future<Output = Result<AccessToken, ChatgptError>> + Send + 'static,
) -> Result<(), ChatgptError> {
    match provider.finish(refresh).await {
        Ok(token) => token.map(drop),
        Err(stopped) => Err(ChatgptError::RefreshTransient(stopped.to_string())),
    }
}

/// [`credentials`] for a request someone waits for: when there are none, the
/// person is shown why, and the request fails with the text in `Err`.
pub(crate) async fn credentials_for(
    provider: &Provider,
    purpose: &str,
) -> Result<AuthSnapshot, Stop> {
    match credentials(provider).await {
        Ok(auth) => Ok(auth),
        Err(ChatgptError::NotConnected) => {
            report(provider).await?;
            Err(format!("auth not connected; cannot {purpose}").into())
        }
        Err(error) => Err(refresh_failed(provider, error).await),
    }
}

async fn refresh_failed(provider: &Provider, error: ChatgptError) -> Stop {
    if matches!(error, ChatgptError::RefreshFailed(_)) {
        provider.auth.apply_error(format!("refresh: {error}")).await;
    }
    match report(provider).await {
        Ok(()) => format!("token refresh failed: {error}").into(),
        Err(error) => Stop::Unheard(error),
    }
}

/// The service refused `refused` with a 401. Credentials another login left on
/// the disk may do, or else a refresh; when a refresh did not help either, the
/// person has to log in. Returns whether the request can be sent again.
pub(crate) async fn recover(
    provider: &Provider,
    refused: &AuthSnapshot,
    refreshed: &mut bool,
) -> Result<bool, Stop> {
    if let (false, Some(tokens)) = (*refreshed, &refused.tokens) {
        match provider.auth.adopt_disk_credentials().await {
            Ok(true) => return Ok(true),
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "could not reload auth file after 401"),
        }
        *refreshed = true;
        let (auth, token) = (provider.auth.clone(), tokens.access_token.clone());
        return match finish_refresh(
            provider,
            async move { auth.force_refresh_after(&token).await },
        )
        .await
        {
            Ok(()) => Ok(true),
            Err(error) => Err(refresh_failed(provider, error).await),
        };
    }
    let message = "auth failed (HTTP 401) — re-login via chatgpt-provider login";
    provider.auth.apply_error(message.into()).await;
    report(provider).await?;
    Ok(false)
}

/// What is left of the plan.
pub(crate) async fn limits(events: Events, _body: Value) -> Result<Value, Stop> {
    let provider = &events.provider;
    let read = async {
        let auth = credentials(provider).await?;
        provider.client.usage(&auth).await
    };
    match read.await {
        Ok(usage) => Ok(limits_from(&usage)),
        Err(ChatgptError::NotConnected) => Err("ChatGPT login required".to_owned().into()),
        Err(error) => Err(error.to_string().into()),
    }
}

pub(crate) fn limits_from(usage: &UsageSnapshot) -> Value {
    let limit = usage.rate_limit.as_ref();
    let mut windows = Vec::new();
    for (id, window) in [
        (
            "primary",
            limit.and_then(|limit| limit.primary_window.as_ref()),
        ),
        (
            "secondary",
            limit.and_then(|limit| limit.secondary_window.as_ref()),
        ),
    ] {
        let Some(window) = window else { continue };
        let mut told = json!({ "id": id, "used_percent": window.used_percent });
        if let Some(seconds) = window.limit_window_seconds {
            told["window_seconds"] = seconds.into();
        }
        if let Some(at) = window.reset_at {
            told["reset_at"] = at.into();
        }
        windows.push(told);
    }
    let mut limits = json!({ "windows": windows });
    if let Some(plan) = &usage.plan_type {
        limits["plan"] = plan.as_str().into();
    }
    if let Some(credits) = &usage.credits {
        limits["credits"] = json!(credits);
    }
    limits
}
