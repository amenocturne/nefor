//! Signs in at auth.openai.com the way Codex does, and renews and revokes the tokens.
//!
//! A person signs in on a page in the browser. The page sends the browser back to a port of
//! this machine with a code, and the service gives the tokens for that code.

use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use nefor_provider_toolkit::refusal::is_transient_status;
use rand::RngCore;
use reqwest::header::CONTENT_TYPE;
use reqwest::RequestBuilder;
use serde_json::json;
use sha2::{Digest, Sha256};
use tiny_http::Server;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use urlencoding::encode;

use crate::login::{account_id, Tokens};
use crate::retry::Retries;
use crate::service::{self, Failure};

const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const SCOPE: &str = "openid profile email offline_access api.connectors.read api.connectors.invoke";
/// The service tells the programs that ask apart by it. Codex says `codex_cli_rs`.
pub(crate) const ORIGINATOR: &str = "nefor_cli_rs";

const PERSON: Duration = Duration::from_secs(10 * 60);
const TOKENS: Duration = Duration::from_secs(30);
const REVOCATION: Duration = Duration::from_secs(10);

pub(crate) struct OAuth {
    http: reqwest::Client,
    issuer: String,
    /// The service sends the browser back only to these.
    ports: &'static [u16],
    /// Shows a page to the person. False if that isn't possible.
    open: fn(&str) -> bool,
}

impl OAuth {
    pub(crate) fn new(http: reqwest::Client, of_a_test: Option<String>) -> Self {
        match of_a_test {
            None => Self {
                http,
                issuer: "https://auth.openai.com".into(),
                ports: &[1455, 1457],
                open: |page| webbrowser::open(page).is_ok(),
            },
            Some(issuer) => Self {
                http,
                issuer,
                ports: &[0],
                open: |_| false,
            },
        }
    }

    pub(crate) async fn sign_in(&self) -> Result<Tokens, String> {
        let listening = |port: &u16| Server::http(("127.0.0.1", *port)).ok();
        let server = self.ports.iter().find_map(listening);
        let server = server.ok_or_else(|| format!("the ports {:?} are taken", self.ports))?;
        let port = server
            .server_addr()
            .to_ip()
            .map_or(0, |address| address.port());
        let back = format!("http://localhost:{port}/auth/callback");

        let (verifier, state) = (secret::<64>(), secret::<32>());
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier));
        let query = [
            ("response_type", "code"),
            ("client_id", CLIENT_ID),
            ("redirect_uri", &back),
            ("scope", SCOPE),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("id_token_add_organizations", "true"),
            ("codex_cli_simplified_flow", "true"),
            ("state", &state),
            ("originator", ORIGINATOR),
        ];
        let page = format!("{}/oauth/authorize?{}", self.issuer, form(&query));
        if !(self.open)(&page) {
            eprintln!("Open this URL to continue login:\n{page}");
        }

        let (tell, told) = oneshot::channel();
        // Its own thread, because the server blocks.
        std::thread::spawn(move || {
            let code = wait_for_code(&server, &state, &tell);
            let _ = tell.send(code);
        });
        let code = told.await.map_err(|error| error.to_string())??;

        let query = [
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &back),
            ("client_id", CLIENT_ID),
            ("code_verifier", &verifier),
        ];
        let request = self
            .post("token")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(form(&query));
        let given = service::json(request, TOKENS).await;
        let given = given.map_err(|failure| failure.message)?;
        let token = |name: &str| {
            let token = given[name].as_str().map(str::to_owned);
            token.ok_or_else(|| format!("the service gave no {name}"))
        };
        let id_token = token("id_token")?;
        Ok(Tokens {
            account_id: account_id(&id_token),
            id_token,
            access_token: token("access_token")?,
            refresh_token: token("refresh_token")?,
        })
    }

    /// Fresh tokens. The refresh token can be used up then. No attempt starts once
    /// `stopping` is set.
    pub(crate) async fn renew(
        &self,
        old: &Tokens,
        stopping: &CancellationToken,
    ) -> Result<Tokens, Failure> {
        let body = json!({"client_id": CLIENT_ID, "grant_type": "refresh_token", "refresh_token": old.refresh_token});
        let mut retries = Retries::for_one_minute();
        let given = loop {
            if stopping.is_cancelled() {
                return Err("the program ends".to_owned().into());
            }
            let request = self.post("token").json(&body);
            let failure = match service::json(request, TOKENS).await {
                Ok(given) => break given,
                Err(failure) => failure,
            };
            let Some(delay) = retries.delay(&failure) else {
                return Err(failure);
            };
            tracing::warn!(
                error = failure.summary,
                "the login was not renewed; asking again"
            );
            let wait = tokio::time::sleep(delay);
            stopping.run_until_cancelled(wait).await;
        };
        let token = |name: &str| given[name].as_str().map(str::to_owned);
        let id_token = token("id_token");
        Ok(Tokens {
            // A new ID token can name another workspace, or none.
            account_id: match &id_token {
                Some(id_token) => account_id(id_token),
                None => old.account_id.clone(),
            },
            id_token: id_token.unwrap_or_else(|| old.id_token.clone()),
            access_token: token("access_token").unwrap_or_else(|| old.access_token.clone()),
            refresh_token: token("refresh_token").unwrap_or_else(|| old.refresh_token.clone()),
        })
    }

    /// Ends all tokens that were made from this one.
    pub(crate) async fn revoke(&self, refresh_token: &str) -> Result<(), Failure> {
        let body = json!({"token": refresh_token, "token_type_hint": "refresh_token", "client_id": CLIENT_ID});
        let request = self.post("revoke").json(&body);
        service::send(request, REVOCATION).await.map(drop)
    }

    fn post(&self, page: &str) -> RequestBuilder {
        self.http.post(format!("{}/oauth/{page}", self.issuer))
    }
}

/// Whether the service says that the login is over, and not just that it can't renew it now.
pub(crate) fn is_over(failure: &Failure) -> bool {
    let said = failure.body.to_ascii_lowercase();
    let signs = [
        "invalid_grant",
        "refresh token is expired",
        "refresh token expired",
        "refresh token was revoked",
        "refresh token revoked",
        "refresh token reused",
        "refresh token was already used",
        "refresh token invalidated",
    ];
    failure.status.is_some_and(|status| {
        status == 401
            || !is_transient_status(status) && signs.iter().any(|sign| said.contains(sign))
    })
}

fn secret<const LENGTH: usize>() -> String {
    let mut bytes = [0; LENGTH];
    rand::thread_rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn form(fields: &[(&str, &str)]) -> String {
    let field = |(name, value): &(&str, &str)| format!("{name}={}", encode(value));
    fields.iter().map(field).collect::<Vec<_>>().join("&")
}

/// Answers the browser until it comes with the code.
fn wait_for_code(
    server: &Server,
    state: &str,
    waiting: &oneshot::Sender<Result<String, String>>,
) -> Result<String, String> {
    let started = Instant::now();
    while started.elapsed() < PERSON && !waiting.is_closed() {
        let request = server.recv_timeout(Duration::from_secs(1));
        let Some(request) = request.map_err(|error| error.to_string())? else {
            continue;
        };
        let url = reqwest::Url::parse(&format!("http://localhost{}", request.url()));
        let Some(url) = url.ok().filter(|url| url.path() == "/auth/callback") else {
            let nothing = tiny_http::Response::from_string("not found").with_status_code(404);
            let _ = request.respond(nothing);
            continue;
        };
        let code = code(&url, state);
        let said = match code {
            Ok(_) => "Login complete. You can close this tab.",
            Err(_) => "Login failed. nefor says why.",
        };
        let _ = request.respond(tiny_http::Response::from_string(said));
        return code;
    }
    Err("nobody signed in".into())
}

fn code(url: &reqwest::Url, state: &str) -> Result<String, String> {
    let field = |name: &str| {
        let mut fields = url.query_pairs();
        let found = fields.find(|(field, _)| field == name);
        found.map(|(_, value)| value.into_owned())
    };
    if let Some(error) = field("error") {
        let description = field("error_description").unwrap_or_default();
        return Err(format!("the service refused: {error}: {description}"));
    }
    // Somebody else could have sent the browser here with their code.
    if field("state").as_deref() != Some(state) {
        return Err("the browser came back from another login".into());
    }
    let code = field("code").filter(|code| !code.is_empty());
    code.ok_or_else(|| "the browser came back without a code".into())
}
