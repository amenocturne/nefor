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

use std::error::Error;
use std::sync::Arc;

use clap::Parser;
use nefor_provider_toolkit::program::{exit, known, start_logging, Events, Program, ProgramError};
use serde_json::{json, Value};
use tokio::sync::oneshot;

use account::Account;
use config::{Command, Config};
use login::Login;
use models::Models;
use oauth::OAuth;
use service::Service;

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

/// What a field says, without the space around it. Nothing if it isn't text.
pub(crate) fn text<'a>(object: &'a Value, name: &str) -> &'a str {
    object[name].as_str().unwrap_or_default().trim()
}

#[tokio::main]
async fn main() {
    start_logging();
    let config = Config::parse();
    let result = match config.command {
        Some(Command::Login) => login(config).await,
        None => run(config).await,
    };
    exit("chatgpt-provider", result);
}

async fn login(config: Config) -> Result<(), Box<dyn Error>> {
    let file = login::folder()?.join(login::FILE);
    let http = nefor_provider_toolkit::http::client(config.connect_timeout_ms)?;
    let tokens = OAuth::new(http, config.issuer).sign_in().await?;
    Login::new(tokens).save(&file)?;
    eprintln!("login complete; it is saved in {}", file.display());
    Ok(())
}

async fn run(config: Config) -> Result<(), Box<dyn Error>> {
    let mut program = Program::start().await?;

    let folder = login::folder()?;
    let http = nefor_provider_toolkit::http::client(config.connect_timeout_ms)?;
    let events = program.events();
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

    let result = serve(&provider, &mut program).await;
    program.stop_requests().await;
    provider.account.stop().await;
    drop(provider);
    program.finish().await;
    Ok(result?)
}

/// Until the input ends.
async fn serve(provider: &Arc<Provider>, program: &mut Program) -> Result<(), ProgramError> {
    while let Some(body) = program.next().await? {
        let body = Value::Object(body);
        let request_id = text(&body, "request_id").to_owned();
        match text(&body, "kind") {
            "cancel" => program.cancel(&request_id),
            "sign_in" => {
                if let Some(signing_in) = provider.account.sign_in().await {
                    program.spawn(signing_in);
                }
            }
            "sign_out" => {
                if let Some(revoking) = provider.account.sign_out().await {
                    program.spawn(revoking);
                }
            }
            // Not an argument of the program, where everybody on the machine could read it.
            "token.set" => provider.account.take_token(text(&body, "token")).await,
            _ => {
                let provider = provider.clone();
                program.answer(request_id, |events, cancelled| {
                    reply(provider, body, events, cancelled)
                });
            }
        }
    }
    Ok(())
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
