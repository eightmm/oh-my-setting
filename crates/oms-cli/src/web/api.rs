//! What is answered under `/api/v1`, as JSON: readings of the core, and a login.
use super::{
    Server,
    http::{self, Refusal, Reply, told},
    login::{Door, SESSION_SECS},
};
use http_body_util::{BodyExt, LengthLimitError, Limited};
use hyper::{
    Method, Request, StatusCode,
    body::Incoming,
    header::{self, HeaderValue},
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::time::timeout;

const V1: &str = "/api/v1/";
/// A login is all that is ever sent here.
const BODY: usize = 1024;
const BODY_WAIT: Duration = Duration::from_secs(5);

/// The two that are sent and not read.
pub fn posts(path: &str) -> bool {
    matches!(path.strip_prefix(V1), Some("login" | "logout"))
}

pub async fn route(
    server: &Arc<Server>,
    door: Door,
    session: Option<String>,
    request: Request<Incoming>,
) -> Result<Reply, Refusal> {
    let (method, uri) = (request.method().clone(), request.uri().clone());
    let Some(path) = uri.path().strip_prefix(V1) else {
        return http::file(&method, uri.path());
    };
    if posts(uri.path()) {
        if method != Method::POST {
            return Err(Refusal::method("this is only sent"));
        }
        if path == "login" {
            return login(server, door, request).await;
        }
    } else {
        http::reads(&method)?;
    }
    let Some(session) = session else {
        return Err(Refusal::new(
            StatusCode::UNAUTHORIZED,
            "login_required",
            "log in with a code from `oms web link`",
        ));
    };
    if path == "logout" {
        server.logins.end(&session)?;
        let mut reply = told(StatusCode::OK, json!({}));
        cookie(&mut reply, "", door, 0);
        return Ok(reply);
    }
    Err(Refusal::missing("there is nothing here"))
}

async fn login(server: &Server, door: Door, request: Request<Incoming>) -> Result<Reply, Refusal> {
    let kind = request.headers().get(header::CONTENT_TYPE);
    let kind = kind.and_then(|k| k.to_str().ok()?.split(';').next());
    // A form of another page cannot send this one.
    if !kind.is_some_and(|k| k.trim().eq_ignore_ascii_case("application/json")) {
        return Err(Refusal::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "not_json",
            "send application/json",
        ));
    }
    let body = Limited::new(request.into_body(), BODY).collect();
    let body = timeout(BODY_WAIT, body).await.map_err(|_| {
        let late = "the login did not come in 5 s";
        Refusal::new(StatusCode::REQUEST_TIMEOUT, "timeout", late)
    })?;
    let body = body.map_err(|e| match e.is::<LengthLimitError>() {
        true => Refusal::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            "a login is at most 1 KiB",
        ),
        false => Refusal::bad(e.to_string()),
    })?;
    let body: Option<Value> = serde_json::from_slice(&body.to_bytes()).ok();
    let code = body.as_ref().and_then(|b| b["code"].as_str());
    let code = code.ok_or_else(|| Refusal::bad("expected {\"code\": \"...\"}"))?;
    let token = server.logins.claim(code, door, oms_core::now())?;
    let token = token.ok_or_else(|| {
        let why = "the code is wrong, used or too old; `oms web link` prints a new one";
        Refusal::new(StatusCode::UNAUTHORIZED, "wrong_code", why)
    })?;
    let mut reply = told(StatusCode::OK, json!({}));
    cookie(&mut reply, &token, door, SESSION_SECS);
    Ok(reply)
}

fn cookie(reply: &mut Reply, token: &str, door: Door, secs: i64) {
    // The browser talks HTTPS to Tailscale Serve and plain HTTP to this computer.
    let secure = match door {
        Door::Local => "",
        Door::Tailnet => "; Secure",
    };
    let text =
        format!("oms_web={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={secs}{secure}");
    if let Ok(value) = HeaderValue::from_str(&text) {
        reply.headers_mut().insert(header::SET_COOKIE, value);
    }
}
