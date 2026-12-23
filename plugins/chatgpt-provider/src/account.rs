//! The person's ChatGPT account: signing in and out, credentials for each
//! request, and what is left of the plan.

use std::sync::Arc;

use serde_json::{json, Value};

use crate::auth::store::AccessToken;
use crate::auth::{oauth, refresh, AuthSnapshot, AuthState, LoginStartOutcome};
use crate::dispatcher::{field, Provider, Sent};
use crate::error::{ChatgptError, Stop};
use crate::models;

/// Says how the sign-in stands and, once there is one, what it gives.
pub(crate) async fn report(provider: &Arc<Provider>) -> Sent {
    say_status(provider).await?;
    if provider.auth.snapshot().await.state == AuthState::Connected {
        models::fetch(provider, false);
        fetch_usage(provider, false);
    }
    Ok(())
}

async fn say_status(provider: &Provider) -> Sent {
    let auth = provider.auth.snapshot().await;
    let mut body = json!({ "state": auth.state.wire_str() });
    if let AuthState::Error(message) = &auth.state {
        body["message"] = message.as_str().into();
    }
    if let Some(source) = auth.source {
        body["source"] = source.wire_str().into();
    }
    // Screens offer `/login` only for a provider that has one.
    body["supports_login"] = true.into();
    provider.send("auth.status", body).await
}

pub(crate) async fn set_token(provider: &Arc<Provider>, body: &Value) -> Sent {
    let Some(token) = field(body, "token") else {
        tracing::warn!("auth.set without a token; ignoring");
        return Ok(());
    };
    provider.auth.apply_auth_set(token.to_owned()).await;
    report(provider).await
}

pub(crate) async fn log_in(provider: &Arc<Provider>) -> Sent {
    let started = provider.auth.begin_login().await;
    say_status(provider).await?;
    let LoginStartOutcome::Started(lease) = started else {
        return Ok(());
    };
    let provider = provider.clone();
    provider.clone().spawn(async move {
        let failure = match oauth::run_login_without_persisting(true).await {
            Ok(tokens) => match provider.auth.apply_login_result(lease, tokens).await {
                Ok(true) => return report(&provider).await,
                // A logout or another login came first.
                Ok(false) => return Ok(()),
                Err(error) => format!("apply login: {error}"),
            },
            Err(error) => format!("login: {error}"),
        };
        match provider.auth.apply_login_error(lease, failure).await {
            Some(_) => say_status(&provider).await,
            None => Ok(()),
        }
    });
    Ok(())
}

pub(crate) async fn log_out(provider: &Arc<Provider>) -> Sent {
    for id in provider.compactions.take_all().await {
        let error = json!({ "code": "compaction_interrupted", "message": "interrupted" });
        provider
            .send(
                "compaction.result",
                json!({ "request_id": id, "error": error }),
            )
            .await?;
    }
    let tokens = provider.auth.snapshot().await.tokens;
    provider.auth.apply_logout().await;
    // The service is told in the background, and need not agree: this side
    // has forgotten the login. A token from `auth.set` has no refresh token.
    if let Some(tokens) = tokens.filter(|tokens| !tokens.refresh_token.0.is_empty()) {
        provider.spawn(async move {
            if let Err(error) = refresh::revoke_tokens(&tokens.refresh_token).await {
                tracing::warn!(%error, "logout: the refresh token was not revoked");
            }
            Ok(())
        });
    }
    say_status(provider).await
}

/// Valid credentials, refreshed when they are about to expire.
pub(crate) async fn credentials(provider: &Provider) -> Result<AuthSnapshot, ChatgptError> {
    if provider.auth.snapshot().await.state != AuthState::Connected {
        return Err(ChatgptError::NotConnected);
    }
    let auth = provider.auth.clone();
    finish(async move { auth.current_access_token().await }).await?;
    Ok(provider.auth.snapshot().await)
}

/// A refresh can use up the refresh token, so once it has started its answer
/// has to be saved, even when the request that needed it is cancelled.
async fn finish(
    refresh: impl std::future::Future<Output = Result<AccessToken, ChatgptError>> + Send + 'static,
) -> Result<(), ChatgptError> {
    match tokio::spawn(refresh).await {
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
            say_status(provider).await?;
            Err(Stop::Failed(format!(
                "auth not connected; cannot {purpose}"
            )))
        }
        Err(error) => Err(refresh_failed(provider, error).await),
    }
}

async fn refresh_failed(provider: &Provider, error: ChatgptError) -> Stop {
    if matches!(error, ChatgptError::RefreshFailed(_)) {
        provider.auth.apply_error(format!("refresh: {error}")).await;
    }
    match say_status(provider).await {
        Ok(()) => Stop::Failed(format!("token refresh failed: {error}")),
        Err(error) => Stop::Unheard(error),
    }
}

/// What was tried since the service last accepted the credentials.
#[derive(Default)]
pub(crate) enum Recovery {
    #[default]
    Nothing,
    Reloaded,
    Refreshed,
}

/// The service refused `refused` with a 401. First another login's credentials
/// from the disk may do, then a refresh; after that the person has to log in.
/// Returns whether the request can be sent again.
pub(crate) async fn recover(
    provider: &Provider,
    refused: &AuthSnapshot,
    tried: &mut Recovery,
) -> Result<bool, Stop> {
    if matches!(tried, Recovery::Nothing) {
        match provider.auth.adopt_disk_credentials().await {
            Ok(true) => {
                *tried = Recovery::Reloaded;
                return Ok(true);
            }
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "could not reload auth file after 401"),
        }
    }
    if let (Recovery::Nothing | Recovery::Reloaded, Some(tokens)) = (&tried, &refused.tokens) {
        let (auth, token) = (provider.auth.clone(), tokens.access_token.clone());
        return match finish(async move { auth.force_refresh_after(&token).await }).await {
            Ok(()) => {
                *tried = Recovery::Refreshed;
                Ok(true)
            }
            Err(error) => Err(refresh_failed(provider, error).await),
        };
    }
    let message = "auth failed (HTTP 401) — re-login via chatgpt-provider login";
    provider.auth.apply_error(message.into()).await;
    say_status(provider).await?;
    Ok(false)
}

/// Reads what is left of the plan. A failure is news only to someone who
/// asked.
pub(crate) fn fetch_usage(provider: &Arc<Provider>, asked: bool) {
    let provider = provider.clone();
    provider.clone().spawn(async move {
        let read = async {
            let auth = credentials(&provider).await?;
            let usage = provider.client.usage(&auth).await?;
            Ok::<_, ChatgptError>(serde_json::to_value(usage)?)
        };
        let message = match read.await {
            Ok(usage) => return provider.send("usage.updated", usage).await,
            Err(ChatgptError::NotConnected) => "ChatGPT login required".to_owned(),
            Err(error) => error.to_string(),
        };
        tracing::debug!(%message, "usage fetch failed");
        if asked {
            provider
                .send("usage.error", json!({ "message": message }))
                .await?;
        }
        Ok(())
    });
}
