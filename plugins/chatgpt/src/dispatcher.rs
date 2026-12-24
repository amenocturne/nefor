//! The provider while it serves: what it reads, and who takes care of it.
//!
//! ```text
//! completion.request ─▶ [completion]    models.list ─▶ [models]
//! compaction.request ─▶ [compaction]    limits.read, sign_in, sign_out, token.set ─▶ [account]
//! web.request ────────▶ [web]           image.request ─▶ [images]
//! ```
//!
//! A request has a `request_id`. What comes of it is written with that ID, and
//! its last message is one of `completed`, `failed` and `cancelled`. Requests
//! run side by side as tasks, so reading never waits for the service. The
//! process keeps no conversation: a request brings all of it.
//!
//! Without being asked it writes `account`, when the sign-in changes, and
//! `limits`, when an answer says what is left of the plan.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::{mpsc, Mutex, Notify};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::auth::AuthStore;
use crate::error::Stop;
use crate::models::Models;
use crate::responses::ResponsesClient;
use crate::transport::{send_line, Incoming, Line, TransportError};
use crate::web::WebClient;
use crate::{account, compaction, completion, images, models, web};

/// Fails only when nobody reads the output any more, which ends the process.
pub type Sent = Result<(), TransportError>;

pub struct Provider {
    /// Kept with what a model returns, so that only it gets that back.
    pub(crate) name: String,
    /// For web requests that name no conversation.
    pub(crate) id: String,
    pub(crate) auth: Arc<AuthStore>,
    pub(crate) models: Models,
    pub(crate) client: ResponsesClient,
    pub(crate) web: WebClient,
    pub(crate) signed_out: Notify,
    running: Requests,
    out: mpsc::Sender<Line>,
    stopping: CancellationToken,
    tasks: TaskTracker,
}

impl Provider {
    pub fn new(
        name: impl Into<String>,
        auth: AuthStore,
        client: ResponsesClient,
        out: mpsc::Sender<Line>,
    ) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            id: uuid::Uuid::new_v4().to_string(),
            auth: Arc::new(auth),
            models: Models::default(),
            web: WebClient::with_http(
                client.http_client(),
                client.base_url().to_owned(),
                client.installation_id().to_owned(),
                client.originator().to_owned(),
            ),
            client,
            signed_out: Notify::new(),
            running: Requests::default(),
            out,
            stopping: CancellationToken::new(),
            tasks: TaskTracker::new(),
        })
    }

    /// Said once, before anything is read.
    pub async fn announce(&self) -> Sent {
        account::report(self).await
    }

    /// Reads until the input closes or the output is gone, then stops what
    /// still runs.
    pub async fn serve(
        self: Arc<Self>,
        input: mpsc::Receiver<std::io::Result<Incoming>>,
    ) -> Result<(), TransportError> {
        let result = self.read(input).await;
        self.stopping.cancel();
        self.auth.stop_refreshing();
        self.tasks.close();
        self.tasks.wait().await;
        result
    }

    async fn read(
        self: &Arc<Self>,
        mut input: mpsc::Receiver<std::io::Result<Incoming>>,
    ) -> Result<(), TransportError> {
        loop {
            tokio::select! {
                _ = self.out.closed() => return Err(TransportError::WriterClosed),
                next = input.recv() => match next {
                    Some(Ok(Incoming { body, .. })) => self.receive(Value::Object(body)).await?,
                    Some(Err(error)) => return Err(error.into()),
                    None => return Ok(()),
                },
            }
        }
    }

    async fn receive(self: &Arc<Self>, body: Value) -> Sent {
        match body["kind"].as_str().unwrap_or_default() {
            "completion.request" => self.answer(body, completion::answer).await,
            "compaction.request" => self.answer(body, compaction::answer).await,
            "web.request" => self.answer(body, web::answer).await,
            "image.request" => self.answer(body, images::answer).await,
            "models.list" => self.answer(body, models::answer).await,
            "limits.read" => self.answer(body, account::limits).await,
            "cancel" => self.running.cancel(field(&body, "request_id")).await,
            "sign_in" => return account::sign_in(self).await,
            "sign_out" => return account::sign_out(self).await,
            "token.set" => return account::set_token(self, &body).await,
            kind => tracing::warn!(kind, "ignoring an unknown message"),
        }
        Ok(())
    }

    /// Runs a request beside the reading, up to its last message.
    async fn answer<Work>(self: &Arc<Self>, body: Value, work: fn(Events, Value) -> Work)
    where
        Work: Future<Output = Result<Value, Stop>> + Send + 'static,
    {
        let Some(id) = field(&body, "request_id").map(str::to_owned) else {
            return tracing::warn!("ignoring a request without a request_id");
        };
        let Some(cancelled) = self.running.open(&id).await else {
            return tracing::warn!(%id, "ignoring a request whose request_id is in use");
        };
        let events = Events {
            provider: self.clone(),
            id,
        };
        self.spawn(async move {
            let answer = tokio::select! {
                biased;
                _ = cancelled.cancelled() => None,
                answer = work(events.clone(), body) => Some(answer),
            };
            let (kind, fields) = match answer {
                None => ("cancelled", json!({})),
                Some(Ok(fields)) => ("completed", fields),
                Some(Err(Stop::Failed(fields))) => ("failed", fields),
                Some(Err(Stop::Unheard(error))) => return Err(error),
            };
            events.provider.running.close(&events.id).await;
            events.send(kind, fields).await
        });
    }

    pub(crate) async fn send(&self, kind: &str, fields: Value) -> Sent {
        let mut line = match fields {
            Value::Object(fields) => fields,
            _ => Line::new(),
        };
        line.insert("kind".into(), kind.into());
        send_line(&self.out, line).await
    }

    /// Runs `work` beside the reading. It ends early when the process stops,
    /// and when its output is gone, which the reading notices too.
    pub(crate) fn spawn(&self, work: impl Future<Output = Sent> + Send + 'static) {
        let stopping = self.stopping.clone();
        self.tasks.spawn(async move {
            let _ = stopping.run_until_cancelled(work).await;
        });
    }

    /// Runs `work` to its end, also when whoever waits for it gives up or the
    /// process stops.
    pub(crate) fn finish<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
    ) -> JoinHandle<T> {
        self.tasks.spawn(work)
    }
}

/// Where the messages about one request go.
#[derive(Clone)]
pub(crate) struct Events {
    pub(crate) provider: Arc<Provider>,
    id: String,
}

impl Events {
    pub(crate) async fn send(&self, kind: &str, mut fields: Value) -> Sent {
        fields["request_id"] = self.id.as_str().into();
        self.provider.send(kind, fields).await
    }
}

/// The requests that are being answered, by ID.
#[derive(Default)]
struct Requests(Mutex<HashMap<String, CancellationToken>>);

impl Requests {
    /// `None` when a request with this ID already runs.
    async fn open(&self, id: &str) -> Option<CancellationToken> {
        let mut running = self.0.lock().await;
        if running.contains_key(id) {
            return None;
        }
        let cancelled = CancellationToken::new();
        running.insert(id.to_owned(), cancelled.clone());
        Some(cancelled)
    }

    async fn close(&self, id: &str) {
        self.0.lock().await.remove(id);
    }

    async fn cancel(&self, id: Option<&str>) {
        if let Some(cancelled) = self.0.lock().await.get(id.unwrap_or_default()) {
            cancelled.cancel();
        }
    }
}

/// A string field that says something.
pub(crate) fn field<'a>(body: &'a Value, name: &str) -> Option<&'a str> {
    let value = body.get(name)?.as_str()?.trim();
    (!value.is_empty()).then_some(value)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A provider nobody signed in to, with no service behind it.
    pub(crate) async fn provider(out: mpsc::Sender<Line>) -> Arc<Provider> {
        let nowhere = std::path::Path::new("/nonexistent/auth.json");
        let auth = AuthStore::load_from_disk(nowhere).await.unwrap();
        let client = ResponsesClient::with_http(
            reqwest::Client::new(),
            "http://127.0.0.1:1".into(),
            "installation".into(),
            "test".into(),
        );
        Provider::new("chatgpt", auth, client, out)
    }
}
