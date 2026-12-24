// One process serves one ChatGPT login. Its only caller is lua/chatgpt/init.lua, which
// starts it.
//
// It reads `{ from, body }` lines, and the README has the kinds of the body. What it writes
// about a request has its `request_id`, and the last thing about it is `completed`, `failed`
// or `cancelled`. Without being asked it writes `account`, when the sign-in changes, and
// `limits`, when an answer says what is left of the plan.

mod account;
mod answer;
mod billing;
mod compaction;
mod config;
mod conversation;
mod images;
mod limits;
mod login;
mod models;
mod oauth;
mod reasoning;
mod request;
mod response;
mod retry;
mod service;
mod tools;
mod web;

use std::collections::HashMap;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use nefor_provider_toolkit::transport::{
    ready_line, send_line, spawn_stdin_reader, spawn_stdout_writer, Incoming, Line, TransportError,
};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

use account::Account;
use config::{Command, Config};
use login::Login;
use models::Models;
use oauth::OAuth;
use service::Service;

/// How many lines wait for the reader before the answers do.
const LINES_AHEAD: usize = 256;

/// Writes what comes of one request, or of none.
#[derive(Clone)]
pub(crate) struct Events {
    request_id: Option<String>,
    lines: mpsc::Sender<Line>,
}

impl Events {
    /// `fields` is an object; those that are null are left out. Nothing is reported when
    /// the output has closed, because `serve` ends the program then.
    pub(crate) async fn send(&self, kind: &str, mut fields: Value) {
        fields["kind"] = kind.into();
        fields["request_id"] = json!(self.request_id);
        if let Value::Object(line) = known(fields) {
            let _ = send_line(&self.lines, line).await;
        }
    }
}

/// What all requests share.
pub(crate) struct Provider {
    name: String,
    /// For searches that name no conversation.
    conversation: String,
    account: Arc<Account>,
    service: Service,
    models: Models,
    events: Events,
}

/// An object without its fields that are null.
pub(crate) fn known(mut object: Value) -> Value {
    if let Value::Object(fields) = &mut object {
        fields.retain(|_, value| !value.is_null());
    }
    object
}

/// What a field says, without the space around it. Nothing if it isn't text.
pub(crate) fn text<'a>(object: &'a Value, name: &str) -> &'a str {
    object[name].as_str().unwrap_or_default().trim()
}

#[tokio::main]
async fn main() {
    // Silent while all is well.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();

    let config = Config::parse();
    let result = match config.command {
        Some(Command::Login) => login(config.issuer).await,
        None => run(config).await,
    };
    if let Err(error) = result {
        eprintln!("chatgpt-provider: {error}");
        std::process::exit(1);
    }
    // A DNS lookup can still block one of the runtime's threads; don't wait.
    std::process::exit(0);
}

async fn login(issuer: Option<String>) -> Result<(), Box<dyn Error>> {
    let file = login::folder()?.join(login::FILE);
    let http = nefor_provider_toolkit::http::client()?;
    let tokens = OAuth::new(http, issuer).sign_in().await?;
    Login::new(tokens).save(&file)?;
    eprintln!("login complete; it is saved in {}", file.display());
    Ok(())
}

async fn run(config: Config) -> Result<(), Box<dyn Error>> {
    let (lines, writer) = spawn_stdout_writer(LINES_AHEAD);
    send_line(&lines, ready_line()).await?;

    let folder = login::folder()?;
    let http = nefor_provider_toolkit::http::client()?;
    let events = Events {
        request_id: None,
        lines: lines.clone(),
    };
    let oauth = OAuth::new(http.clone(), config.issuer.clone());
    let provider = Arc::new(Provider {
        account: Account::new(oauth, folder.join(login::FILE), events.clone())?,
        service: Service::new(http, &config, &folder)?,
        name: config.name,
        conversation: uuid::Uuid::new_v4().to_string(),
        models: Models::default(),
        events,
    });
    provider.account.report().await;

    let mut requests = JoinSet::new();
    let result = serve(&provider, &lines, &mut requests).await;
    requests.shutdown().await;
    provider.account.stop().await;
    drop((provider, lines));
    // What has been said still goes out, if somebody reads it.
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    result
}

/// Until the input ends.
async fn serve(
    provider: &Arc<Provider>,
    lines: &mpsc::Sender<Line>,
    requests: &mut JoinSet<()>,
) -> Result<(), Box<dyn Error>> {
    let (input, mut incoming) = mpsc::channel(LINES_AHEAD);
    spawn_stdin_reader(input);

    // By request ID. Only a message cancels a request: these are also dropped when the
    // program ends, and then nobody has cancelled anything.
    let mut running: HashMap<String, oneshot::Sender<()>> = HashMap::new();
    loop {
        let body = tokio::select! {
            () = lines.closed() => return Err(TransportError::WriterClosed.into()),
            // Nobody would hear the end of a request that panicked. When the program dies,
            // the library ends all of them.
            Some(ended) = requests.join_next() => {
                ended?;
                continue;
            }
            line = incoming.recv() => match line {
                Some(line) => { let Incoming { body, .. } = line?; Value::Object(body) }
                None => return Ok(()),
            },
        };
        let request_id = text(&body, "request_id").to_owned();
        match text(&body, "kind") {
            "cancel" => {
                if let Some(cancel) = running.remove(&request_id) {
                    let _ = cancel.send(());
                }
            }
            "sign_in" => {
                if let Some(signing_in) = provider.account.sign_in().await {
                    requests.spawn(signing_in);
                }
            }
            "sign_out" => {
                if let Some(revoking) = provider.account.sign_out().await {
                    requests.spawn(revoking);
                }
            }
            // Not an argument of the program, where everybody on the machine could read it.
            "token.set" => provider.account.take_token(text(&body, "token")).await,
            _ => {
                let (cancel, cancelled) = oneshot::channel();
                running.retain(|_, cancel| !cancel.is_closed());
                running.insert(request_id.clone(), cancel);
                let events = Events {
                    request_id: Some(request_id),
                    lines: lines.clone(),
                };
                requests.spawn(reply(provider.clone(), body, events, cancelled));
            }
        }
    }
}

async fn reply(
    provider: Arc<Provider>,
    asked: Value,
    events: Events,
    cancelled: oneshot::Receiver<()>,
) {
    let work = async {
        match text(&asked, "kind") {
            "completion.request" => answer::reply(&provider, &asked, &events).await,
            "compaction.request" => compaction::reply(&provider, &asked, &events).await,
            "web.request" => web::reply(&provider, &asked).await,
            "image.request" => images::reply(&provider, &asked).await,
            "models.list" => models::reply(&provider).await,
            "limits.read" => limits::reply(&provider).await,
            other => Err(format!("there is no request `{other}`").into()),
        }
    };
    let (kind, fields) = tokio::select! {
        biased;
        Ok(()) = cancelled => ("cancelled", json!({})),
        result = work => match result {
            Ok(fields) => ("completed", fields),
            Err(failure) => ("failed", failure.fields()),
        },
    };
    events.send(kind, fields).await;
}
