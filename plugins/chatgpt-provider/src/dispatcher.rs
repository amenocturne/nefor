//! The provider while it serves: what it reads, and who takes care of it.
//!
//! ```text
//! completion.request ─▶ [completion] ─▶ completion.event …, last `completed` or `error`
//! compaction.request ─▶ [compaction] ─▶ compaction.retry …, compaction.result
//! web.request ────────▶ [web] ────────▶ web.result
//! login, logout, auth.set, usage.requested ─▶ [account] ─▶ auth.status, usage.updated
//! models.list_requested, model.set ─────────▶ [models] ──▶ models.listed, model.set_ack
//! tool.register ─▶ the tools a request can name
//! ```
//!
//! Every message carries the provider's name as a prefix, except
//! `tool.register`. The process keeps no conversation: a request brings all of
//! it. Requests run side by side as tasks, so reading never waits for the
//! service, and each can be cancelled by its ID.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{mpsc, Mutex};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::auth::AuthStore;
use crate::catalog::ToolCatalog;
use crate::models::Models;
use crate::responses::ResponsesClient;
use crate::transport::{send_line, Incoming, Line, TransportError};
use crate::web::WebClient;
use crate::{account, compaction, completion, models, web};

const USAGE_POLL_INTERVAL: Duration = Duration::from_secs(5 * 60);

/// Fails only when nobody reads the output any more, which ends the process.
pub type Sent = Result<(), TransportError>;

pub struct Provider {
    pub(crate) name: String,
    pub(crate) auth: Arc<AuthStore>,
    pub(crate) tools: ToolCatalog,
    pub(crate) models: Models,
    pub(crate) client: ResponsesClient,
    pub(crate) web: WebClient,
    pub(crate) completions: Requests,
    pub(crate) compactions: Requests,
    pub(crate) web_calls: Requests,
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
            auth: Arc::new(auth),
            tools: ToolCatalog::new(),
            models: Models::default(),
            web: WebClient::with_http(
                client.http_client(),
                client.base_url().to_owned(),
                client.installation_id().to_owned(),
                client.originator().to_owned(),
            ),
            client,
            completions: Requests::default(),
            compactions: Requests::default(),
            web_calls: Requests::default(),
            out,
            stopping: CancellationToken::new(),
            tasks: TaskTracker::new(),
        })
    }

    /// Said once, before anything is read.
    pub async fn announce(self: &Arc<Self>) -> Sent {
        let version = env!("CARGO_PKG_VERSION");
        self.send("hello", json!({ "name": self.name, "version": version }))
            .await?;
        self.send("ready", json!({})).await?;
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
        let first = tokio::time::Instant::now() + USAGE_POLL_INTERVAL;
        let mut usage_poll = tokio::time::interval_at(first, USAGE_POLL_INTERVAL);
        usage_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = self.out.closed() => return Err(TransportError::WriterClosed),
                _ = usage_poll.tick() => account::fetch_usage(self, false),
                next = input.recv() => match next {
                    Some(Ok(Incoming { from, body })) => {
                        self.receive(&from, &Value::Object(body)).await?;
                    }
                    Some(Err(error)) => return Err(error.into()),
                    None => return Ok(()),
                },
            }
        }
    }

    async fn receive(self: &Arc<Self>, from: &str, body: &Value) -> Sent {
        let kind = body["kind"].as_str().unwrap_or_default();
        if kind == "tool.register" {
            let tools = ToolCatalog::parse_tools(&body["tools"]);
            tracing::info!(plugin = %from, count = tools.len(), "tool.register");
            self.tools.register_from(from, tools).await;
            return Ok(());
        }
        let own = kind
            .strip_prefix(&self.name)
            .and_then(|kind| kind.strip_prefix('.'));
        match own.unwrap_or_default() {
            "completion.request" => completion::start(self, body).await,
            "completion.cancel" => self.completions.cancel(field(body, "request_id")).await,
            "compaction.request" => compaction::start(self, body).await,
            "compaction.cancel" => self.compactions.cancel(field(body, "request_id")).await,
            "web.request" => web::start(self, body).await,
            "web.cancel" => web::cancel(self, body).await,
            "auth.set" => account::set_token(self, body).await,
            "login_requested" => account::log_in(self).await,
            "logout_requested" => account::log_out(self).await,
            "usage.requested" => {
                account::fetch_usage(self, true);
                Ok(())
            }
            "models.list_requested" => {
                models::fetch(self, true);
                Ok(())
            }
            "model.set" => models::select(self, body).await,
            "reasoning.set" => models::set_reasoning(self, body).await,
            _ => Ok(()),
        }
    }

    /// Writes one message under the provider's name.
    pub(crate) async fn send(&self, kind: &str, fields: Value) -> Sent {
        let mut line = match fields {
            Value::Object(fields) => fields,
            _ => Line::new(),
        };
        line.insert("kind".into(), format!("{}.{kind}", self.name).into());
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

/// The requests of one kind that are being answered, by ID.
#[derive(Default)]
pub(crate) struct Requests(Mutex<HashMap<String, CancellationToken>>);

impl Requests {
    /// `None` when a request with this ID already runs.
    pub(crate) async fn open(&self, id: &str) -> Option<CancellationToken> {
        let mut running = self.0.lock().await;
        if running.contains_key(id) {
            return None;
        }
        let cancelled = CancellationToken::new();
        running.insert(id.to_owned(), cancelled.clone());
        Some(cancelled)
    }

    /// Ends a request that has its answer. False when it was cancelled first:
    /// nobody waits for the answer then.
    pub(crate) async fn close(&self, id: &str, cancelled: &CancellationToken) -> bool {
        let mut running = self.0.lock().await;
        // A cancelled request is gone already, and its ID may be in use again.
        !cancelled.is_cancelled() && running.remove(id).is_some()
    }

    pub(crate) async fn take(&self, id: Option<&str>) -> bool {
        let taken = match id {
            Some(id) => self.0.lock().await.remove(id),
            None => None,
        };
        taken.inspect(CancellationToken::cancel).is_some()
    }

    /// Whoever cancels has settled the request on its side, so it gets no
    /// answer.
    async fn cancel(&self, id: Option<&str>) -> Sent {
        self.take(id).await;
        Ok(())
    }

    pub(crate) async fn take_all(&self) -> Vec<String> {
        let running = std::mem::take(&mut *self.0.lock().await);
        running.values().for_each(CancellationToken::cancel);
        running.into_keys().collect()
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

    #[tokio::test]
    async fn an_id_can_be_used_again_once_its_request_ended() {
        let requests = Requests::default();
        let first = requests.open("a").await.unwrap();
        assert!(requests.open("a").await.is_none(), "still running");
        assert!(requests.take(Some("a")).await && first.is_cancelled());
        let second = requests.open("a").await.unwrap();
        assert!(
            !requests.close("a", &first).await,
            "the first one is not the second"
        );
        assert!(requests.close("a", &second).await);
        assert!(!requests.take(Some("a")).await && !requests.take(None).await);
        let last = requests.open("b").await.unwrap();
        assert_eq!(requests.take_all().await, ["b"]);
        assert!(last.is_cancelled());
    }
}
