//! The person's account at ChatGPT: signing in and out, and a login for each request.

use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::login::{Login, Tokens};
use crate::oauth::{self, OAuth};
use crate::service::Failure;
use crate::Events;

pub(crate) struct Account {
    state: Mutex<State>,
    /// One at a time renews the login: it can use up the refresh token.
    renewing: tokio::sync::Mutex<()>,
    stopping: CancellationToken,
    oauth: OAuth,
    file: PathBuf,
    events: Events,
}

struct State {
    login: Option<Login>,
    standing: Standing,
    /// Grows with whatever makes a login that is still in progress too late.
    changes: u64,
}

#[derive(Clone)]
enum Standing {
    Connected,
    LoginRequired,
    LoginInProgress,
    Error(String),
}

fn not_connected() -> String {
    "auth not connected; sign in to ChatGPT first".into()
}

impl Account {
    pub(crate) fn new(oauth: OAuth, file: PathBuf, events: Events) -> Result<Arc<Self>, String> {
        let login = Login::load(&file)?;
        let standing = match login {
            Some(_) => Standing::Connected,
            None => Standing::LoginRequired,
        };
        Ok(Arc::new(Self {
            state: Mutex::new(State {
                login,
                standing,
                changes: 0,
            }),
            renewing: tokio::sync::Mutex::default(),
            stopping: CancellationToken::new(),
            oauth,
            file,
            events,
        }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn is_connected(&self) -> bool {
        matches!(self.state().standing, Standing::Connected)
    }

    /// Says how the sign-in stands.
    pub(crate) async fn report(&self) {
        let account = {
            let state = self.state();
            let (standing, message) = match &state.standing {
                Standing::Connected => ("connected", None),
                Standing::LoginRequired => ("login_required", None),
                Standing::LoginInProgress => ("login_in_progress", None),
                Standing::Error(message) => ("error", Some(message)),
            };
            let source = state.login.as_ref().map(|login| match login.is_given() {
                true => "auth_set",
                false => "oauth",
            });
            json!({"state": standing, "message": message, "source": source})
        };
        self.events.send("account", account).await;
    }

    async fn fail(&self, message: String) {
        self.state().standing = Standing::Error(message);
        self.report().await;
    }

    pub(crate) async fn take_token(&self, token: &str) {
        let tokens = Tokens {
            id_token: String::new(),
            access_token: token.to_owned(),
            refresh_token: String::new(),
            account_id: None,
        };
        {
            let mut state = self.state();
            state.changes += 1;
            state.login = Some(Login::new(tokens));
            state.standing = Standing::Connected;
        }
        self.report().await;
    }

    /// Returns what waits for the person, unless somebody has signed in already or is about
    /// to.
    pub(crate) async fn sign_in(
        self: &Arc<Self>,
    ) -> Option<impl Future<Output = ()> + Send + 'static> {
        let begun = {
            let mut state = self.state();
            let free = matches!(state.standing, Standing::LoginRequired | Standing::Error(_));
            free.then(|| {
                state.standing = Standing::LoginInProgress;
                state.changes += 1;
                state.changes
            })
        };
        self.report().await;
        let begun = begun?;
        let account = self.clone();
        Some(async move {
            let tokens = account.oauth.sign_in().await;
            {
                let mut state = account.state();
                // Somebody has signed out since, or given a token.
                if state.changes != begun {
                    return;
                }
                let saved = tokens.and_then(|tokens| {
                    let login = Login::new(tokens);
                    let saved = login.save(&account.file);
                    saved.map(|()| login).map_err(|error| error.to_string())
                });
                match saved {
                    Ok(login) => {
                        state.login = Some(login);
                        state.standing = Standing::Connected;
                    }
                    Err(error) => state.standing = Standing::Error(format!("login: {error}")),
                }
            }
            account.report().await;
        })
    }

    /// Forgets the login. Returns what tells the service, which need not agree.
    pub(crate) async fn sign_out(
        self: &Arc<Self>,
    ) -> Option<impl Future<Output = ()> + Send + 'static> {
        let saved = {
            let mut state = self.state();
            state.changes += 1;
            state.standing = Standing::LoginRequired;
            let saved = state.login.take().filter(|login| !login.is_given());
            if saved.is_some() {
                if let Err(error) = std::fs::remove_file(&self.file) {
                    tracing::warn!(%error, "the file of the login is still there");
                }
            }
            saved
        };
        self.report().await;
        let account = self.clone();
        saved.map(|login| async move {
            let revoked = account.oauth.revoke(&login.tokens.refresh_token).await;
            if let Err(failure) = revoked {
                tracing::warn!(error = failure.message, "the login was not revoked");
            }
        })
    }

    /// The login for a request, renewed if it is about to end.
    pub(crate) async fn login(self: &Arc<Self>) -> Result<Tokens, Failure> {
        let login = self.state().login.clone();
        match login.filter(|_| self.is_connected()) {
            None => {
                self.report().await;
                Err(not_connected().into())
            }
            Some(login) if login.ends_soon() => self.renew(login.tokens.access_token).await,
            Some(login) => Ok(login.tokens),
        }
    }

    /// The service has refused this token. Says whether to ask again, with another one.
    /// `renewed` says whether that has already been tried.
    pub(crate) async fn refused(
        self: &Arc<Self>,
        token: &str,
        renewed: &mut bool,
    ) -> Result<bool, Failure> {
        if *renewed {
            let message = "auth failed (HTTP 401) — re-login via chatgpt-provider login";
            self.fail(message.into()).await;
            return Ok(false);
        }
        let newer = self.newer_than(&mut self.state(), token)?;
        if newer.is_none() {
            *renewed = true;
            self.renew(token.to_owned()).await?;
        }
        Ok(true)
    }

    async fn renew(self: &Arc<Self>, old: String) -> Result<Tokens, Failure> {
        // A task of its own, which goes on when the request is cancelled: the answer of the
        // service has to be saved, because the refresh token can be used up.
        let account = self.clone();
        let renewing = tokio::spawn(async move { account.renew_now(&old).await });
        let failure = match renewing.await {
            Ok(Ok(tokens)) => return Ok(tokens),
            Ok(Err(failure)) => failure,
            Err(panic) => std::panic::resume_unwind(panic.into_panic()),
        };
        // Somebody has signed out meanwhile.
        if self.state().login.is_none() {
            return Err(not_connected().into());
        }
        let message = if oauth::is_over(&failure) {
            self.fail(format!("refresh: {}", failure.message)).await;
            format!("token refresh failed: {}", failure.message)
        } else {
            format!("token refresh temporarily unavailable: {}", failure.message)
        };
        Err(message.into())
    }

    async fn renew_now(&self, old: &str) -> Result<Tokens, Failure> {
        let _one = self.renewing.lock().await;
        let current = {
            let mut state = self.state();
            if let Some(newer) = self.newer_than(&mut state, old)? {
                return Ok(newer);
            }
            state.login.clone().ok_or_else(not_connected)?
        };
        if current.is_given() {
            return Ok(current.tokens);
        }
        let renewed = self.oauth.renew(&current.tokens, &self.stopping).await;
        let mut state = self.state();
        // Meanwhile somebody can have signed out, or in again, here or in another program.
        if let Some(newer) = self.newer_than(&mut state, old)? {
            return Ok(newer);
        }
        let login = Login::new(renewed?);
        let saved = login.save(&self.file);
        saved.map_err(|error| format!("{}: {error}", self.file.display()))?;
        state.standing = Standing::Connected;
        Ok(state.login.insert(login).tokens.clone())
    }

    /// The login, if it is no longer the one with this token. Another program can have saved
    /// a new one for the same account.
    fn newer_than(&self, state: &mut State, old: &str) -> Result<Option<Tokens>, String> {
        let Some(login) = &state.login else {
            return Err(not_connected());
        };
        if login.tokens.access_token != old {
            return Ok(Some(login.tokens.clone()));
        }
        if login.is_given() {
            return Ok(None);
        }
        let Some(saved) = Login::load(&self.file)? else {
            return Ok(None);
        };
        if saved.tokens.access_token == old {
            return Ok(None);
        }
        let account = &login.tokens.account_id;
        if account.is_none() || *account != saved.tokens.account_id {
            tracing::warn!("the saved login is one of another account");
            return Ok(None);
        }
        state.standing = Standing::Connected;
        Ok(Some(state.login.insert(saved).tokens.clone()))
    }

    /// Waits for a renewal that has begun, and lets no other begin.
    pub(crate) async fn stop(&self) {
        self.stopping.cancel();
        let _ = self.renewing.lock().await;
    }
}
