//! Signing in and out, and the renewal of a login. A mistake here costs a person their login.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::program::{
    command, folder, gives, http, kind, kinds, said, says, spawn, stream, Answer, Asked, Program,
    Service, WAIT,
};

const CLIENT: &str = "app_EMoamEEZ73f0CkXaXp7hrann";

fn jwt(claims: &Value) -> String {
    let parts = ["{}", &claims.to_string(), "signature"];
    parts.map(|part| URL_SAFE_NO_PAD.encode(part)).join(".")
}

/// An ID token that names this workspace, or none.
fn id_token(account: Option<&str>) -> String {
    match account {
        Some(account) => {
            jwt(&json!({"https://api.openai.com/auth": {"chatgpt_account_id": account}}))
        }
        None => jwt(&json!({})),
    }
}

fn ago(seconds: i64) -> chrono::DateTime<chrono::Utc> {
    chrono::Utc::now() - chrono::TimeDelta::seconds(seconds)
}

/// A login with this access token, made so many seconds ago.
fn login(access_token: &str, seconds: i64) -> Value {
    let tokens = json!({"id_token": id_token(Some("acct")), "access_token": access_token,
        "refresh_token": "refresh", "account_id": "acct"});
    json!({"tokens": tokens, "last_refresh": ago(seconds)})
}

const DAY: i64 = 24 * 60 * 60;

/// A login that has to be renewed before the next request.
fn old() -> Value {
    login("old", 9 * DAY)
}

/// The login that comes after `old`.
fn fresh() -> Answer {
    gives(
        json!({"id_token": id_token(Some("acct")), "access_token": "fresh", "refresh_token": "rotated"}),
    )
}

fn bearer(asked: &Asked) -> &str {
    let bearer = asked.header("authorization").expect("a login");
    bearer.strip_prefix("Bearer ").expect("a token")
}

fn is_renewal(asked: &Asked) -> bool {
    asked.line() == "POST /oauth/token"
}

fn account(state: &str) -> Value {
    json!({"kind": "account", "state": state})
}

fn signed_in() -> Value {
    json!({"kind": "account", "state": "connected", "source": "oauth"})
}

/// Goes to a page like a browser, and says what it shows.
async fn visit(url: &str) -> String {
    let rest = url.strip_prefix("http://localhost:").expect("this machine");
    let (port, page) = rest.split_once('/').expect("a page");
    let port: u16 = port.parse().expect("a port");
    let mut socket = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("somebody listens");
    let request = format!("GET /{page} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    socket.write_all(request.as_bytes()).await.expect("written");
    let mut shown = String::new();
    let read = timeout(WAIT, socket.read_to_string(&mut shown)).await;
    read.expect("a page in time").expect("a page");
    shown
}

/// The page where a person signs in, taken apart.
struct Page {
    fields: HashMap<String, String>,
}

impl Page {
    /// What the program tells the person to open.
    async fn shown(
        lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStderr>>,
        service: &Service,
    ) -> Self {
        let mut line = async || {
            let line = timeout(WAIT, lines.next_line())
                .await
                .expect("a line in time");
            line.unwrap().expect("a line")
        };
        assert_eq!(line().await, "Open this URL to continue login:");
        let page = line().await;
        let start = service.address() + "/oauth/authorize?";
        let query = page.strip_prefix(&start).expect("the page of the service");
        let field = |field: &str| {
            let (name, value) = field.split_once('=').expect("a value");
            let value = urlencoding::decode(value).expect("text").into_owned();
            (name.to_owned(), value)
        };
        Self {
            fields: query.split('&').map(field).collect(),
        }
    }

    /// The service sends the browser back like this.
    async fn back(&self, query: &str) -> String {
        visit(&format!("{}?{query}", self.fields["redirect_uri"])).await
    }

    async fn agree(&self) -> String {
        self.back(&format!("code=a%2Fb&state={}", self.fields["state"]))
            .await
    }

    /// The program gives the code for the tokens, and proves that it is the one that asked.
    fn assert_exchanges(&self, asked: &Asked) {
        assert!(is_renewal(asked));
        let kind = asked.header("content-type");
        assert_eq!(kind, Some("application/x-www-form-urlencoded"));
        let (before, verifier) = asked
            .body
            .split_once("&code_verifier=")
            .expect("a verifier");
        let back = urlencoding::encode(&self.fields["redirect_uri"]);
        let expected = format!(
            "grant_type=authorization_code&code=a%2Fb&redirect_uri={back}&client_id={CLIENT}"
        );
        assert_eq!(before, expected);
        assert!(verifier.len() >= 43, "OAuth wants a long one");
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier));
        assert_eq!(self.fields["code_challenge"], challenge);
    }
}

async fn signed_out() -> Program {
    let mut program = Program::start_in(folder(None), &[]).await;
    assert_eq!(program.account().await, account("login_required"));
    program
}

impl Program {
    async fn sign_in(&mut self) -> Page {
        self.say(json!({"kind": "sign_in"})).await;
        assert_eq!(self.account().await, account("login_in_progress"));
        Page::shown(&mut self.stderr, &self.service).await
    }

    async fn is_silent(&mut self) {
        let quiet = Duration::from_millis(200);
        let line = timeout(quiet, self.stdout.next_line()).await;
        assert!(line.is_err(), "{line:?}");
        let line = timeout(quiet, self.stderr.next_line()).await;
        assert!(line.is_err(), "{line:?}");
    }

    /// The program asks for fresh tokens, and gets this answer.
    async fn renews(&mut self, answer: Answer) {
        let asked = self.service.answer(&[answer]).await;
        assert!(is_renewal(&asked[0]), "{}", asked[0].head);
    }

    /// The next request is for the model, with this token.
    async fn answers_with(&mut self, token: &str) -> Asked {
        let asked = self.service.answer(&[says("ok")]).await.remove(0);
        assert_eq!(asked.line(), "POST /responses");
        assert_eq!(bearer(&asked), token);
        assert_eq!(self.last().await["text"], "ok");
        asked
    }

    /// Whether the login still works.
    async fn works_with(&mut self, token: &str) {
        self.ask("works", json!({})).await;
        self.answers_with(token).await;
    }
}

/// Only its owner can read the file.
fn assert_private(file: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

fn assert_recent(login: &Value) {
    let renewed: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(login["last_refresh"].clone()).unwrap();
    assert!(renewed > ago(60), "{renewed}");
}

/// What `fresh` leaves in the file.
fn assert_fresh(saved: &Value) {
    let tokens = json!({"id_token": id_token(Some("acct")), "access_token": "fresh",
        "refresh_token": "rotated", "account_id": "acct"});
    assert_eq!(saved["tokens"], tokens);
    assert_recent(saved);
}

#[tokio::test]
async fn a_person_signs_in() {
    let mut program = signed_out().await;
    let page = program.sign_in().await;
    let mut fields = page.fields.clone();
    let secrets = ["state", "code_challenge"].map(|name| fields.remove(name).unwrap());
    assert!(
        secrets.iter().all(|secret| secret.len() == 43),
        "{secrets:?}"
    );
    let back = fields.remove("redirect_uri").unwrap();
    assert!(
        back.starts_with("http://localhost:") && back.ends_with("/auth/callback"),
        "{back}"
    );
    let scope = "openid profile email offline_access api.connectors.read api.connectors.invoke";
    let expected = [
        ("response_type", "code"),
        ("client_id", CLIENT),
        ("scope", scope),
        ("code_challenge_method", "S256"),
        ("id_token_add_organizations", "true"),
        ("codex_cli_simplified_flow", "true"),
        ("originator", "nefor_cli_rs"),
    ];
    let expected = expected.map(|(name, value)| (name.to_owned(), value.to_owned()));
    assert_eq!(fields, HashMap::from(expected));

    // A browser asks for more than the page.
    let icon = visit(&back.replace("/auth/callback", "/favicon.ico")).await;
    assert!(icon.starts_with("HTTP/1.1 404"), "{icon}");
    let shown = page.agree().await;
    assert!(
        shown.starts_with("HTTP/1.1 200") && shown.contains("Login complete."),
        "{shown}"
    );
    let asked = program.service.answer(&[fresh()]).await;
    page.assert_exchanges(&asked[0]);
    assert_eq!(program.account().await, signed_in());
    assert_fresh(&program.saved());
    assert_private(&program.login_file());

    program.ask("1", json!({})).await;
    let asked = program.answers_with("fresh").await;
    assert_eq!(asked.header("chatgpt-account-id"), Some("acct"));

    // Another start finds it, and nobody has to sign in twice.
    program.say(json!({"kind": "sign_in"})).await;
    assert_eq!(program.account().await, signed_in());
    program.end().await;
    let mut program = Program::start_in(program.folder, &[]).await;
    assert_eq!(program.account().await, signed_in());
    program.works_with("fresh").await;
}

/// For who has only a terminal.
#[tokio::test]
async fn a_person_signs_in_in_a_terminal() {
    for agrees in [true, false] {
        let service = Service::start().await;
        let home = tempfile::tempdir().unwrap();
        let mut command = command(&service.address(), &home);
        let data = home.path().join("not/there/yet");
        command.arg("login");
        command.envs([("NEFOR_DATA_DIR", &data)]);
        let mut child = spawn(&mut command);
        let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
        let page = Page::shown(&mut lines, &service).await;
        if agrees {
            page.agree().await;
            page.assert_exchanges(&service.answer(&[fresh()]).await[0]);
        } else {
            page.back("error=access_denied").await;
        }
        let status = timeout(WAIT, child.wait()).await.unwrap().unwrap();
        assert_eq!(status.success(), agrees);
        let said = lines.next_line().await.unwrap().unwrap();
        let file = data.join("chatgpt-auth.json");
        if agrees {
            assert_eq!(
                said,
                format!("login complete; it is saved in {}", file.display())
            );
            assert_fresh(&serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap());
            assert_private(&file);
        } else {
            assert_eq!(
                said,
                "chatgpt-provider: the service refused: access_denied: "
            );
            assert!(!file.exists());
        }
    }
}

#[tokio::test]
async fn a_sign_in_that_fails_says_why_and_can_begin_again() {
    let mut program = signed_out().await;
    for (back, message) in [
        (
            "error=access_denied&error_description=No%20way&state=STATE",
            "login: the service refused: access_denied: No way",
        ),
        // Somebody lures the browser here, to get this program into their own account.
        (
            "code=theirs&state=other",
            "login: the browser came back from another login",
        ),
        (
            "code=theirs",
            "login: the browser came back from another login",
        ),
        ("state=STATE", "login: the browser came back without a code"),
        (
            "code=&state=STATE",
            "login: the browser came back without a code",
        ),
    ] {
        let page = program.sign_in().await;
        let shown = page
            .back(&back.replace("STATE", &page.fields["state"]))
            .await;
        assert!(shown.contains("Login failed."), "{shown}");
        let expected = json!({"kind": "account", "state": "error", "message": message});
        assert_eq!(program.account().await, expected);
        program.service.is_quiet().await;
    }
    for (answer, message) in [
        (
            http("400 Bad Request", "bad code"),
            "login: HTTP 400 Bad Request: bad code",
        ),
        (
            gives(json!({"id_token": "x", "access_token": "x"})),
            "login: the service gave no refresh_token",
        ),
    ] {
        let page = program.sign_in().await;
        page.agree().await;
        program.service.answer(&[answer]).await;
        assert_eq!(program.account().await["message"], message);
    }
    assert!(!program.login_file().exists());

    let page = program.sign_in().await;
    page.agree().await;
    program.service.answer(&[fresh()]).await;
    assert_eq!(program.account().await, signed_in());
}

/// The person can do something else while the page is open.
#[tokio::test]
async fn a_sign_in_that_comes_too_late_changes_nothing() {
    let mut program = signed_out().await;
    let first = program.sign_in().await;
    // There is one already, so no second page opens.
    program.say(json!({"kind": "sign_in"})).await;
    assert_eq!(program.account().await, account("login_in_progress"));
    program.is_silent().await;

    let sign_out = json!({"kind": "sign_out"});
    program.say(sign_out.clone()).await;
    assert_eq!(program.account().await, account("login_required"));
    first.agree().await;
    first.assert_exchanges(&program.service.answer(&[fresh()]).await[0]);
    program.is_silent().await;
    assert!(!program.login_file().exists());

    let second = program.sign_in().await;
    program.say(sign_out).await;
    assert_eq!(program.account().await, account("login_required"));
    let third = program.sign_in().await;
    second.agree().await;
    second.assert_exchanges(&program.service.answer(&[fresh()]).await[0]);
    program.is_silent().await;
    assert!(!program.login_file().exists());

    program.give("given").await;
    third.agree().await;
    third.assert_exchanges(&program.service.answer(&[fresh()]).await[0]);
    program.is_silent().await;
    assert!(!program.login_file().exists());
    program.works_with("given").await;
}

#[tokio::test]
async fn a_person_signs_out() {
    for revoked in [gives(json!({})), http("500 Internal Server Error", "no")] {
        let mut program = Program::start_signed_in(&login("token", 0)).await;
        program.say(json!({"kind": "sign_out"})).await;
        assert_eq!(program.account().await, account("login_required"));
        assert!(!program.login_file().exists());
        let asked = program.service.answer(&[revoked]).await;
        assert_eq!(asked[0].line(), "POST /oauth/revoke");
        let expected =
            json!({"token": "refresh", "token_type_hint": "refresh_token", "client_id": CLIENT});
        assert_eq!(asked[0].json(), expected);

        for request in [
            "completion.request",
            "compaction.request",
            "web.request",
            "image.request",
            "limits.read",
        ] {
            program
                .request(request, "1", json!({"model": "small"}))
                .await;
            assert_eq!(program.account().await, account("login_required"));
            let message = "auth not connected; sign in to ChatGPT first";
            assert_eq!(program.last().await["message"], message, "{request}");
        }
        program.request("models.list", "1", json!({})).await;
        assert_eq!(program.last().await["models"], json!([]));
        program.service.is_quiet().await;
    }
}

/// The saved login is not the one that a config gives, and stays for the others.
#[tokio::test]
async fn a_given_token_is_neither_saved_nor_revoked() {
    let saved = login("token", 0);
    let mut program = Program::start_signed_in(&saved).await;
    program.give("given").await;
    program.works_with("given").await;
    program.say(json!({"kind": "sign_out"})).await;
    assert_eq!(program.account().await, account("login_required"));
    program.service.is_quiet().await;
    assert_eq!(program.saved(), saved);
}

#[tokio::test]
async fn a_login_is_renewed_before_it_ends() {
    let ends_in = |seconds: i64| jwt(&json!({"exp": chrono::Utc::now().timestamp() + seconds}));
    for (login, renewed) in [
        (login(&ends_in(4 * 60), 0), true),
        (login(&ends_in(6 * 60), 30 * DAY), false),
        (login(&ends_in(-60), 0), true),
        // One that doesn't say when it ends.
        (login("opaque", 8 * DAY), true),
        (login("opaque", 8 * DAY - 600), false),
    ] {
        let mut program = Program::start_signed_in(&login).await;
        program.ask("1", json!({})).await;
        if !renewed {
            program
                .answers_with(login["tokens"]["access_token"].as_str().unwrap())
                .await;
            assert_eq!(program.saved(), login);
            continue;
        }
        let asked = program.service.answer(&[fresh()]).await;
        assert!(is_renewal(&asked[0]));
        let expected =
            json!({"client_id": CLIENT, "grant_type": "refresh_token", "refresh_token": "refresh"});
        assert_eq!(asked[0].json(), expected);
        assert_eq!(asked[0].header("content-type"), Some("application/json"));
        program.answers_with("fresh").await;
        assert_fresh(&program.saved());
        assert_private(&program.login_file());
        program.works_with("fresh").await;
    }
}

/// All kinds of requests, at once: the refresh token works only once.
#[tokio::test]
async fn requests_that_come_together_renew_the_login_once() {
    let mut program = Program::start_signed_in(&old()).await;
    let request = json!({"model": "small", "messages": []});
    let requests = [
        "completion.request",
        "compaction.request",
        "web.request",
        "image.request",
        "models.list",
        "limits.read",
    ];
    for kind in requests {
        program.request(kind, kind, request.clone()).await;
    }
    program.renews(fresh()).await;
    let mut asked = Vec::new();
    for _ in requests {
        let one = program.service.asked().await;
        assert_eq!(bearer(&one), "fresh");
        assert_eq!(one.header("chatgpt-account-id"), Some("acct"));
        asked.push(one);
    }
    program.service.is_quiet().await;
}

/// The service leaves out what stays the same.
#[tokio::test]
async fn a_renewal_can_give_less_or_another_workspace() {
    for (given, id, refresh_token, workspace) in [
        (
            json!({"access_token": "fresh"}),
            id_token(Some("acct")),
            "refresh",
            Some("acct"),
        ),
        (
            json!({"access_token": "fresh", "refresh_token": "rotated"}),
            id_token(Some("acct")),
            "rotated",
            Some("acct"),
        ),
        (
            json!({"access_token": "fresh", "id_token": id_token(Some("other"))}),
            id_token(Some("other")),
            "refresh",
            Some("other"),
        ),
        (
            json!({"access_token": "fresh", "id_token": id_token(None)}),
            id_token(None),
            "refresh",
            None,
        ),
    ] {
        let mut program = Program::start_signed_in(&old()).await;
        program.ask("1", json!({})).await;
        program.renews(gives(given)).await;
        let asked = program.answers_with("fresh").await;
        assert_eq!(asked.header("chatgpt-account-id"), workspace);
        let mut tokens =
            json!({"id_token": id, "access_token": "fresh", "refresh_token": refresh_token});
        if let Some(workspace) = workspace {
            tokens["account_id"] = workspace.into();
        }
        assert_eq!(program.saved()["tokens"], tokens);
    }
}

/// The ways that the service says it.
#[tokio::test]
async fn a_login_that_is_over_needs_a_new_one() {
    let bad = "400 Bad Request";
    for (status, body) in [
        ("401 Unauthorized", "anything"),
        (bad, r#"{"error": "invalid_grant"}"#),
        (bad, "Your refresh token is expired."),
        (bad, "refresh token expired"),
        (bad, "The refresh token was revoked."),
        (bad, "refresh token revoked"),
        (bad, "refresh token reused"),
        (
            bad,
            "Your refresh token was already used to generate a new access token.",
        ),
        (bad, "refresh token invalidated"),
        ("403 Forbidden", "invalid_grant"),
    ] {
        let mut program = Program::start_signed_in(&old()).await;
        program.ask("1", json!({})).await;
        program.renews(http(status, body)).await;
        let expected = json!({"kind": "account", "state": "error", "source": "oauth",
            "message": format!("refresh: HTTP {status}: {body}")});
        assert_eq!(program.account().await, expected);
        let message = format!("token refresh failed: HTTP {status}: {body}");
        let failed = json!({"kind": "failed", "model": "small", "attempt": 1, "message": message});
        assert_eq!(program.hear_all().await, [failed]);

        // It isn't tried again, and the person can sign in.
        program.ask("2", json!({})).await;
        assert_eq!(program.account().await, expected);
        assert_eq!(kinds(&program.hear_all().await), ["failed"]);
        program.service.is_quiet().await;
        program.sign_in_again().await;
    }
}

impl Program {
    /// After an error, which has a source.
    async fn sign_in_again(&mut self) {
        self.say(json!({"kind": "sign_in"})).await;
        assert_eq!(self.account().await["state"], "login_in_progress");
        let page = Page::shown(&mut self.stderr, &self.service).await;
        page.agree().await;
        self.renews(fresh()).await;
        assert_eq!(self.account().await, signed_in());
        assert_fresh(&self.saved());
    }
}

/// Nobody has to sign in again because the service has a bad minute.
#[tokio::test]
async fn a_login_outlives_the_troubles_of_the_service() {
    let mut program = Program::start_signed_in(&old()).await;
    program.ask("1", json!({})).await;
    let started = Instant::now();
    let busy = "429 Too Many Requests\r\nRetry-After: 1";
    program.renews(http(busy, "invalid_grant")).await;
    program.renews(Answer::Whole(String::new())).await;
    assert!(started.elapsed() >= Duration::from_secs(1));
    program.renews(fresh()).await;
    program.answers_with("fresh").await;

    // An answer that nobody knows is no reason to ask again, and none to sign out.
    for (answer, message) in [
        (http("400 Bad Request", "odd"), "HTTP 400 Bad Request: odd"),
        (http("200 OK", "<html>"), "could not read the answer: "),
    ] {
        let mut program = Program::start_signed_in(&old()).await;
        program.ask("1", json!({})).await;
        program.renews(answer).await;
        let said = program.last().await["message"].take();
        let expected = format!("token refresh temporarily unavailable: {message}");
        assert!(said.as_str().unwrap().starts_with(&expected), "{said}");
        program.ask("2", json!({})).await;
        program.renews(fresh()).await;
        program.answers_with("fresh").await;
    }
}

#[tokio::test]
async fn a_refused_login_is_renewed_once() {
    let refused = || http("401 Unauthorized", "no");
    let over = |source: &str| {
        json!({"kind": "account", "state": "error", "source": source,
            "message": "auth failed (HTTP 401) — re-login via chatgpt-provider login"})
    };
    let mut program = Program::start_signed_in(&login("token", 0)).await;
    program.ask("1", json!({})).await;
    assert_eq!(
        bearer(&program.service.answer(&[refused()]).await[0]),
        "token"
    );
    program.renews(fresh()).await;
    program.answers_with("fresh").await;

    program.ask("2", json!({})).await;
    program.service.answer(&[refused()]).await;
    program
        .renews(gives(json!({"access_token": "fresher"})))
        .await;
    let asked = program.service.answer(&[refused()]).await;
    assert_eq!(bearer(&asked[0]), "fresher");
    assert_eq!(program.account().await, over("oauth"));
    let expected = json!({"kind": "failed", "model": "small", "attempt": 1, "category": "endpoint", "status": 401,
        "message": "HTTP 401 Unauthorized: no", "failure_message": "HTTP 401 Unauthorized"});
    assert_eq!(program.hear_all().await, [expected]);
    program.service.is_quiet().await;
    program.sign_in_again().await;

    // Nothing can renew a token that was given.
    program.give("given").await;
    program.ask("3", json!({})).await;
    let asked = program.service.answer(&[refused(), refused()]).await;
    assert!(asked.iter().all(|asked| bearer(asked) == "given"));
    assert_eq!(program.account().await, over("auth_set"));
    assert_eq!(kind(&program.last().await), "failed");
}

/// Two programs share the file, and each renewal ends the refresh token of the other.
#[tokio::test]
async fn a_login_that_another_program_has_renewed_is_taken_over() {
    let mut program = Program::start_signed_in(&login("token", 0)).await;
    program.ask("1", json!({})).await;
    let mut asked = program.service.asked().await;
    std::fs::write(program.login_file(), login("theirs", 0).to_string()).unwrap();
    asked.answer(&http("401 Unauthorized", "no")).await;
    program.answers_with("theirs").await;

    // Also when the program is just about to renew it itself.
    let mut program = Program::start_signed_in(&old()).await;
    std::fs::write(program.login_file(), login("theirs", 0).to_string()).unwrap();
    program.works_with("theirs").await;

    // Or when the other one was faster.
    let mut program = Program::start_signed_in(&old()).await;
    program.ask("1", json!({})).await;
    let mut asked = program.service.asked().await;
    std::fs::write(program.login_file(), login("theirs", 0).to_string()).unwrap();
    asked
        .answer(&http("400 Bad Request", "refresh token was already used"))
        .await;
    program.answers_with("theirs").await;
}

/// Not the one of somebody else: the conversation would go on in their account.
#[tokio::test]
async fn a_login_of_another_account_is_not_taken_over() {
    let with_account = |mut login: Value, account: Option<&str>| {
        let tokens = login["tokens"].as_object_mut().unwrap();
        tokens.remove("account_id");
        if let Some(account) = account {
            tokens.insert("account_id".into(), account.into());
        }
        login
    };
    for (mine, theirs) in [
        (Some("acct"), Some("other")),
        (Some("acct"), None),
        (None, None),
    ] {
        let mut program = Program::start_signed_in(&with_account(old(), mine)).await;
        let foreign = with_account(login("theirs", 0), theirs);
        std::fs::write(program.login_file(), foreign.to_string()).unwrap();
        program.ask("1", json!({})).await;
        program.renews(fresh()).await;
        program.answers_with("fresh").await;
    }
}

/// The service has already ended the old refresh token then.
#[tokio::test]
async fn a_renewal_that_has_begun_is_saved_whatever_happens_to_the_request() {
    let mut program = Program::start_signed_in(&old()).await;
    program.ask("1", json!({})).await;
    let mut asked = program.service.asked().await;
    program.cancel("1").await;
    assert_eq!(program.hear_all().await, [json!({"kind": "cancelled"})]);
    // The next request waits for it instead of beginning another one.
    program.ask("2", json!({})).await;
    program.service.is_quiet().await;
    asked.answer(&fresh()).await;
    program.answers_with("fresh").await;
    assert_fresh(&program.saved());

    let mut program = Program::start_signed_in(&old()).await;
    program.ask("1", json!({})).await;
    let mut asked = program.service.asked().await;
    program.stdin = None;
    // Longer than the program waits for its last lines to be read.
    tokio::time::sleep(Duration::from_secs(3)).await;
    asked.answer(&fresh()).await;
    assert!(program.end().await.success());
    assert_fresh(&program.saved());
}

#[tokio::test]
async fn a_program_that_ends_does_not_ask_for_a_renewal_again() {
    let mut program = Program::start_signed_in(&old()).await;
    program.ask("1", json!({})).await;
    program.renews(http("503 Busy\r\nRetry-After: 8", "")).await;
    let started = Instant::now();
    assert!(program.end().await.success());
    assert!(started.elapsed() < Duration::from_secs(4));
    program.service.is_quiet().await;
    assert_eq!(program.saved()["tokens"], old()["tokens"]);
}

#[tokio::test]
async fn a_person_who_signs_out_stays_signed_out() {
    let mut program = Program::start_signed_in(&old()).await;
    program.ask("1", json!({})).await;
    let mut asked = program.service.asked().await;
    program.say(json!({"kind": "sign_out"})).await;
    assert_eq!(program.account().await, account("login_required"));
    let revoked = program.service.answer(&[gives(json!({}))]).await;
    assert_eq!(revoked[0].line(), "POST /oauth/revoke");
    asked.answer(&fresh()).await;
    let message = "auth not connected; sign in to ChatGPT first";
    assert_eq!(program.last().await["message"], message);
    assert!(!program.login_file().exists());
    program.service.is_quiet().await;
}

/// Some people keep the file elsewhere, and link to it.
#[tokio::test]
async fn a_link_to_the_file_stays_a_link() {
    let elsewhere = tempfile::tempdir().unwrap();
    let real = elsewhere.path().join("login.json");
    std::fs::write(&real, old().to_string()).unwrap();
    let data = folder(None);
    let link = data.path().join("chatgpt-auth.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let mut program = Program::start_in(data, &[]).await;
    assert_eq!(program.account().await, signed_in());
    program.ask("1", json!({})).await;
    program.renews(fresh()).await;
    program.answers_with("fresh").await;
    assert!(link.is_symlink());
    assert_fresh(&serde_json::from_slice(&std::fs::read(&real).unwrap()).unwrap());
    assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 1);

    // If what it links to is gone, the place of the login is not ours to choose.
    std::fs::remove_file(&real).unwrap();
    program.end().await;
    let mut program = Program::start_in(program.folder, &[]).await;
    assert_eq!(program.account().await, account("login_required"));
    let page = program.sign_in().await;
    page.agree().await;
    program.renews(fresh()).await;
    let failed = program.account().await;
    assert_eq!(failed["state"], "error");
    assert!(link.is_symlink() && !link.exists());
}

/// It could be a login that only a newer version can read, so it isn't replaced.
#[tokio::test]
async fn a_file_that_makes_no_sense_is_named_and_left_alone() {
    let service = Service::start().await;
    let folder = folder(Some(&json!("nonsense")));
    let mut child = spawn(&mut command(&service.address(), &folder));
    let status = timeout(WAIT, child.wait()).await.unwrap().unwrap();
    assert_eq!(status.code(), Some(1));
    let mut said = String::new();
    let mut stderr = child.stderr.take().unwrap();
    stderr.read_to_string(&mut said).await.unwrap();
    let file = folder.path().join("chatgpt-auth.json");
    let start = format!("chatgpt-provider: {}: ", file.display());
    assert!(said.starts_with(&start), "{said}");
    assert_eq!(std::fs::read(file).unwrap(), b"\"nonsense\"");
}

/// The login is asked for before each attempt, not once for all.
#[tokio::test]
async fn a_login_can_end_between_two_attempts() {
    let mut program = Program::start_signed_in(&login("token", 0)).await;
    program.ask("1", json!({})).await;
    let refused = || http("401 Unauthorized", "no");
    program.service.answer(&[refused()]).await;
    program.renews(fresh()).await;
    let half = Answer::Whole(stream(&[said("half")]));
    program.service.answer(&[half, refused()]).await;
    program
        .renews(gives(json!({"access_token": "fresher"})))
        .await;
    program.answers_with("fresher").await;
}
