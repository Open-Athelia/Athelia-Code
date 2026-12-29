//! Browser redirect OAuth (authorization code + PKCE S256) over an exclusive IPv4 loopback
//! callback listener. No client secret and no user-code entry: the system browser handles normal
//! login/sign-up and the combined read + inference consent, then redirects once to loopback.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use opencode_plugin_runtime::secrets::SecretValue;
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

use crate::account::http::{self, Endpoint};
use crate::account::model::CredentialIdentity;

use super::contract::{CLIENT_ID, COMBINED_SCOPE, DESKTOP_AUTHORIZE_PATH};

pub(super) const CALLBACK_PATH: &str = "/athelia/desktop/callback";
pub(super) const FLOW_TIMEOUT_MS: i64 = 600_000;
const ACCEPT_POLL: Duration = Duration::from_millis(20);
const IO_TIMEOUT: Duration = Duration::from_millis(800);
const MAX_HEAD_BYTES: usize = 8 * 1024;
const MAX_HEADERS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ConnectMode {
    /// No signed-in account: the browser grant creates the read device credential and the
    /// separately device-bound inference key together.
    Combined,
    /// Already signed in: the token exchange authenticates the existing read credential and
    /// binds the new inference key to it.
    BindExisting,
}

impl ConnectMode {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Combined => "combined",
            Self::BindExisting => "inference_only",
        }
    }
}

#[derive(Debug)]
pub(super) struct BrowserFlow {
    pub(super) origin: String,
    pub(super) web_origin: String,
    pub(super) identity: Option<CredentialIdentity>,
    pub(super) mode: ConnectMode,
    pub(super) state: String,
    pub(super) verifier: SecretValue,
    pub(super) redirect_uri: String,
    pub(super) authorize_url: String,
    pub(super) expires_at_ms: i64,
}

pub(super) struct BrowserStart {
    pub(super) flow: BrowserFlow,
    pub(super) stop: Arc<AtomicBool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CallbackOutcome {
    Code(String),
    Denied(String),
    Invalid(String),
    TimedOut,
    Cancelled,
}

fn random_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "random_unavailable".to_owned())?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

fn challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub(super) fn flow_timeout() -> Duration {
    Duration::from_millis(FLOW_TIMEOUT_MS as u64)
}

/// Starts the listener thread and builds the code-free browser authorize URL. `deliver` is
/// invoked once with the terminal callback outcome (code, denial, invalid state, or timeout).
pub(super) fn begin_flow(
    endpoint: &Endpoint,
    web_origin: &str,
    identity: Option<&CredentialIdentity>,
    deliver: impl FnOnce(CallbackOutcome) + Send + 'static,
) -> Result<BrowserStart, String> {
    if !http::endpoint_is_current(endpoint) || http::configured_web_origin_for(endpoint).as_deref() != Some(web_origin) {
        return Err("origin_changed".to_owned());
    }
    let mode = if identity.is_some() { ConnectMode::BindExisting } else { ConnectMode::Combined };
    let listener = opencode_kit::client::browser_rpc::tunnel_proxy::bind_exclusive_loopback().map_err(|_| "local_listener_unavailable".to_owned())?;
    let port = listener.local_addr().map_err(|_| "local_listener_unavailable".to_owned())?.port();
    listener.set_nonblocking(true).map_err(|_| "local_listener_unavailable".to_owned())?;
    let verifier = random_token()?;
    let state = random_token()?;
    let pkce_challenge = challenge(&verifier);
    let redirect_uri = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
    let mut url = Url::parse(&format!("{web_origin}{DESKTOP_AUTHORIZE_PATH}")).map_err(|_| "origin_unconfigured".to_owned())?;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", CLIENT_ID)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("state", &state)
        .append_pair("code_challenge", &pkce_challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("scope", COMBINED_SCOPE);
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let expected_state = state.clone();
    let deadline = Instant::now() + flow_timeout();
    thread::Builder::new()
        .name("athelia-oauth-loopback".into())
        .spawn(move || listen(listener, port, expected_state, deadline, thread_stop, deliver))
        .map_err(|_| "local_listener_unavailable".to_owned())?;
    let expires_at_ms = http::now_ms().saturating_add(FLOW_TIMEOUT_MS);
    Ok(BrowserStart {
        flow: BrowserFlow {
            origin: endpoint.origin.clone(),
            web_origin: web_origin.to_owned(),
            identity: identity.cloned(),
            mode,
            state,
            verifier: SecretValue::new(verifier),
            redirect_uri,
            authorize_url: url.to_string(),
            expires_at_ms,
        },
        stop,
    })
}

fn ct_eq(left: &str, right: &str) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.bytes().zip(right.bytes()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn valid_code(code: &str) -> bool {
    (16..=256).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

struct CallbackQuery {
    code: Option<String>,
    error: Option<String>,
    state: Option<String>,
}

fn parse_query(target: &str) -> Result<CallbackQuery, String> {
    let Some((path, query)) = target.split_once('?') else {
        return Err("invalid_callback".to_owned());
    };
    if path != CALLBACK_PATH || query.is_empty() {
        return Err("invalid_callback".to_owned());
    }
    let mut code = None;
    let mut error = None;
    let mut state = None;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        let slot = match key.as_ref() {
            "code" => &mut code,
            "error" => &mut error,
            "state" => &mut state,
            _ => return Err("invalid_callback".to_owned()),
        };
        if slot.is_some() || value.len() > 512 || value.chars().any(char::is_control) {
            return Err("invalid_callback".to_owned());
        }
        *slot = Some(value.into_owned());
    }
    Ok(CallbackQuery { code, error, state })
}

fn write_response(stream: &mut TcpStream, status: u16, reason: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

fn read_head(stream: &mut TcpStream) -> Result<String, ()> {
    let deadline = Instant::now() + IO_TIMEOUT;
    let mut raw = Vec::with_capacity(512);
    let mut byte = [0u8; 1];
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(());
        }
        stream.set_read_timeout(Some(deadline.saturating_duration_since(now).max(Duration::from_millis(1)))).ok();
        match stream.read(&mut byte) {
            Ok(0) => return Err(()),
            Ok(_) => raw.push(byte[0]),
            Err(_) => return Err(()),
        }
        if raw.len() > MAX_HEAD_BYTES {
            return Err(());
        }
        if raw.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    String::from_utf8(raw[..raw.len() - 4].to_vec()).map_err(|_| ())
}

fn listen(listener: TcpListener, port: u16, expected_state: String, deadline: Instant, stop: Arc<AtomicBool>, deliver: impl FnOnce(CallbackOutcome) + Send + 'static) {
    let host = format!("127.0.0.1:{port}");
    let mut delivered = false;
    let mut deliver = Some(deliver);
    let mut finish = |outcome: CallbackOutcome| {
        if !delivered {
            delivered = true;
            if let Some(deliver) = deliver.take() {
                deliver(outcome);
            }
        }
    };
    while !stop.load(Ordering::SeqCst) {
        if Instant::now() >= deadline {
            finish(CallbackOutcome::TimedOut);
            break;
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                stream.set_nonblocking(false).ok();
                stream.set_read_timeout(Some(IO_TIMEOUT)).ok();
                stream.set_write_timeout(Some(IO_TIMEOUT)).ok();
                let Ok(head) = read_head(&mut stream) else {
                    write_response(&mut stream, 400, "Bad Request", "Invalid request.");
                    continue;
                };
                let mut lines = head.split("\r\n");
                let request = lines.next().unwrap_or("");
                let mut parts = request.split(' ');
                let method = parts.next().unwrap_or("");
                let target = parts.next().unwrap_or("");
                let version = parts.next().unwrap_or("");
                if version != "HTTP/1.1" || parts.next().is_some() {
                    write_response(&mut stream, 400, "Bad Request", "Invalid request.");
                    continue;
                }
                let mut host_ok = false;
                let mut header_count = 0usize;
                for line in lines {
                    if line.is_empty() {
                        continue;
                    }
                    header_count += 1;
                    if header_count > MAX_HEADERS || line.starts_with([' ', '\t']) {
                        host_ok = false;
                        break;
                    }
                    let Some((key, value)) = line.split_once(':') else {
                        host_ok = false;
                        break;
                    };
                    if key.eq_ignore_ascii_case("host") {
                        host_ok = value.trim() == host;
                    }
                }
                if !host_ok {
                    write_response(&mut stream, 403, "Forbidden", "Request host is not allowed.");
                    continue;
                }
                let path = target.split('?').next().unwrap_or("");
                if path != CALLBACK_PATH {
                    write_response(&mut stream, 404, "Not Found", "Not found.");
                    continue;
                }
                if method != "GET" {
                    write_response(&mut stream, 405, "Method Not Allowed", "Method not allowed.");
                    finish(CallbackOutcome::Invalid("invalid_method".to_owned()));
                    break;
                }
                let Ok(query) = parse_query(target) else {
                    write_response(&mut stream, 400, "Bad Request", "Invalid callback.");
                    finish(CallbackOutcome::Invalid("invalid_callback".to_owned()));
                    break;
                };
                if query.state.as_deref().is_none_or(|s| !ct_eq(s, &expected_state)) {
                    write_response(&mut stream, 400, "Bad Request", "Invalid callback state.");
                    finish(CallbackOutcome::Invalid("state_mismatch".to_owned()));
                    break;
                }
                if let Some(error) = query.error {
                    let allowed = matches!(error.as_str(), "access_denied" | "invalid_request" | "server_error" | "temporarily_unavailable");
                    let code = if allowed { error } else { "authorization_failed".to_owned() };
                    write_response(&mut stream, 200, "OK", "Athelia connection was not completed. You can return to the app.");
                    finish(CallbackOutcome::Denied(code));
                    break;
                }
                let Some(code) = query.code.filter(|c| valid_code(c)) else {
                    write_response(&mut stream, 400, "Bad Request", "Invalid callback.");
                    finish(CallbackOutcome::Invalid("invalid_callback".to_owned()));
                    break;
                };
                write_response(&mut stream, 200, "OK", "Athelia connection complete. You can return to the app.");
                finish(CallbackOutcome::Code(code));
                break;
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => thread::sleep(ACCEPT_POLL),
            Err(_) => {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(ACCEPT_POLL);
            }
        }
    }
    if stop.load(Ordering::SeqCst) {
        finish(CallbackOutcome::Cancelled);
    }
}

/// Parses the desktop token exchange response for the expected mode. Returns the inference key
/// object and optional combined read credential object.
pub(super) fn parse_token_response(value: &Value, mode: ConnectMode) -> Result<(Value, Option<Value>), String> {
    let obj = value.as_object().ok_or_else(|| "invalid_grant_response".to_owned())?;
    if obj.get("object").and_then(Value::as_str) != Some("athelia.desktop-grant")
        || obj.get("schema").and_then(Value::as_str) != Some("athelia.desktop-grant.v1")
        || obj.get("tokenType").and_then(Value::as_str) != Some("Bearer")
    {
        return Err("invalid_grant_response".to_owned());
    }
    let scope = obj.get("scope").and_then(Value::as_str).unwrap_or("");
    let read = obj.get("readCredential");
    match mode {
        ConnectMode::Combined => {
            if scope != "athelia.device.read athelia.device.inference" {
                return Err("invalid_grant_response".to_owned());
            }
            let read = read.filter(|v| v.is_object()).ok_or_else(|| "invalid_grant_response".to_owned())?;
            let inference = obj.get("inference").filter(|v| v.is_object()).ok_or_else(|| "invalid_grant_response".to_owned())?;
            Ok((inference.clone(), Some(read.clone())))
        }
        ConnectMode::BindExisting => {
            if !scope.split_whitespace().any(|s| s == "athelia.device.inference") || read.is_some_and(|v| !v.is_null()) {
                return Err("invalid_grant_response".to_owned());
            }
            let inference = obj.get("inference").filter(|v| v.is_object()).ok_or_else(|| "invalid_grant_response".to_owned())?;
            Ok((inference.clone(), None))
        }
    }
}
