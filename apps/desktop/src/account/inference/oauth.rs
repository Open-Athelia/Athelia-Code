//! Browser redirect OAuth (authorization code + PKCE S256) over an exclusive IPv4 loopback
//! callback listener. No client secret and no user-code entry: the system browser handles normal
//! login/sign-up and the combined read + inference consent, then redirects once to loopback.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex};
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
const PAGE_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_HEAD_BYTES: usize = 8 * 1024;
const MAX_HEADERS: usize = 64;

/// Final browser-page state. Success is resolved only after the desktop has accepted the
/// credentials, the managed sidecar has reloaded, and the live provider/model catalogue is
/// confirmed ready. Failures never contain credentials or deep-link data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum BrowserPageResult {
    Success,
    Failure { message: String, retry_apply: bool },
}

#[derive(Debug)]
pub(super) struct BrowserCompletion {
    state: Mutex<Option<BrowserPageResult>>,
    signal: Condvar,
}

impl BrowserCompletion {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self { state: Mutex::new(None), signal: Condvar::new() })
    }

    pub(super) fn success(&self) {
        self.resolve(BrowserPageResult::Success);
    }

    pub(super) fn failure(&self, message: impl Into<String>, retry_apply: bool) {
        self.resolve(BrowserPageResult::Failure { message: message.into(), retry_apply });
    }

    fn resolve(&self, result: BrowserPageResult) {
        let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_none() {
            *guard = Some(result);
            self.signal.notify_all();
        }
    }

    fn wait(&self, timeout: Duration) -> Option<BrowserPageResult> {
        let deadline = Instant::now() + timeout;
        let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some(result) = guard.clone() {
                return Some(result);
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (next, _) = self
                .signal
                .wait_timeout(guard, deadline.saturating_duration_since(now))
                .unwrap_or_else(|error| error.into_inner());
            guard = next;
        }
    }
}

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
    pub(super) completion: Arc<BrowserCompletion>,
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
    let completion = BrowserCompletion::new();
    let thread_completion = Arc::clone(&completion);
    thread::Builder::new()
        .name("athelia-oauth-loopback".into())
        .spawn(move || listen(listener, port, expected_state, deadline, thread_stop, thread_completion, deliver))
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
            completion,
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

const PAGE_STYLE: &str = r#":root{color-scheme:light dark;--bg:#f5f5f2;--card:#fff;--ink:#171717;--muted:#666;--line:#ddd;--accent:#111}@media (prefers-color-scheme:dark){:root{--bg:#0b0b0c;--card:#141416;--ink:#f2f2ef;--muted:#a3a3a3;--line:#2a2a2d;--accent:#f2f2ef}}*{box-sizing:border-box}body{margin:0;min-height:100vh;display:grid;place-items:center;background:var(--bg);color:var(--ink);font:15px/1.5 ui-sans-serif,system-ui,-apple-system,Segoe UI,sans-serif}.wrap{width:min(520px,calc(100% - 32px));padding:32px 0}.card{background:var(--card);border:1px solid var(--line);border-radius:16px;padding:30px}.brand{display:flex;align-items:center;gap:10px;font-weight:650;letter-spacing:-.02em;font-size:17px}.mark{width:24px;height:24px;border:1px solid var(--ink);border-radius:50%;display:grid;place-items:center;font-size:12px;font-weight:700}h1{font-size:24px;letter-spacing:-.03em;margin:22px 0 8px}p{margin:0 0 12px;color:var(--muted)}.muted{font-size:13px}.actions{display:flex;gap:10px;margin-top:22px}a.button{display:inline-flex;align-items:center;justify-content:center;height:38px;padding:0 16px;border-radius:9px;background:var(--accent);color:var(--card);font-weight:600;text-decoration:none}.dot{display:inline-block;width:8px;height:8px;border-radius:50%;background:currentColor;margin-right:8px;animation:pulse 1.4s ease-in-out infinite}@keyframes pulse{0%,100%{opacity:.25}50%{opacity:1}}@media (prefers-reduced-motion:reduce){.dot{animation:none}}"#;

fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 16);
    for ch in raw.chars().take(500) {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\n' | '\r' | '\t' => out.push(' '),
            ch if ch.is_control() => {}
            ch => out.push(ch),
        }
    }
    out
}

fn brand_html() -> &'static str {
    r#"<div class="brand"><span class="mark">A</span><span>Athelia</span></div>"#
}

fn page_open(title: &str) -> String {
    format!("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{title}</title><style>{PAGE_STYLE}</style></head><body><main class=\"wrap\">")
}

fn final_html(result: &BrowserPageResult) -> String {
    match result {
        BrowserPageResult::Success => format!(
            "<style>#connecting{{display:none}}</style><section id=\"final\" class=\"card\" role=\"status\">{brand}<h1>Athelia is ready</h1><p>The Athelia desktop app is signed in and the local workspace provider is ready. You can send messages now.</p><div class=\"actions\"><a class=\"button\" href=\"athelia://connect\" rel=\"noreferrer\">Open Athelia</a></div><p class=\"muted\">Your browser may ask permission to open Athelia. This link contains no account data, code or key.</p><p class=\"muted\">If nothing opens, switch back to the Athelia window.</p></section></main></body></html>",
            brand = brand_html()
        ),
        BrowserPageResult::Failure { message, retry_apply } => {
            let retry = if *retry_apply {
                "Return to the Athelia window and choose Retry setup. You do not need to sign in again."
            } else {
                "Return to the Athelia window and choose Sign in with Athelia to try again."
            };
            format!(
                "<style>#connecting{{display:none}}</style><section id=\"final\" class=\"card\" role=\"alert\">{brand}<h1>Connection not completed</h1><p>{message}</p><p class=\"muted\">{retry}</p><p class=\"muted\">This page contains no credentials. Keep this tab open only until you return to Athelia.</p></section></main></body></html>",
                brand = brand_html(),
                message = escape_html(message),
            )
        }
    }
}

fn response_headers(status: u16, reason: &str, body_headers: &str) -> String {
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'\r\nConnection: close\r\n{body_headers}\r\n"
    )
}

fn write_html(stream: &mut TcpStream, status: u16, reason: &str, body: String) {
    let headers = response_headers(status, reason, &format!("Content-Length: {}\r\n", body.len()));
    let _ = stream.write_all(headers.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

fn write_simple_page(stream: &mut TcpStream, status: u16, reason: &str, title: &str, message: &str) {
    let body = format!(
        "{}<section class=\"card\">{brand}<h1>{title}</h1><p>{message}</p></section></main></body></html>",
        page_open(&escape_html(title)),
        brand = brand_html(),
        title = escape_html(title),
        message = escape_html(message),
    );
    write_html(stream, status, reason, body);
}

fn write_connecting_page(stream: &mut TcpStream) -> std::io::Result<()> {
    let headers = response_headers(200, "OK", "Transfer-Encoding: chunked\r\n");
    stream.write_all(headers.as_bytes())?;
    let opening = format!(
        "{}<section id=\"connecting\" class=\"card\">{brand}<h1>Connecting Athelia</h1><p><span class=\"dot\"></span>Finishing setup with the Athelia desktop app.</p><p class=\"muted\">Keep this tab open. Success is shown only after the desktop confirms the local workspace provider is ready.</p></section>",
        page_open("Connecting Athelia"),
        brand = brand_html(),
    );
    write_chunk(stream, opening.as_bytes())?;
    stream.flush()
}

fn finish_connecting_page(stream: &mut TcpStream, result: BrowserPageResult) {
    let _ = write_chunk(stream, final_html(&result).as_bytes());
    let _ = stream.write_all(b"0\r\n\r\n");
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

fn write_chunk(stream: &mut TcpStream, bytes: &[u8]) -> std::io::Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    stream.write_all(format!("{:x}\r\n", bytes.len()).as_bytes())?;
    stream.write_all(bytes)?;
    stream.write_all(b"\r\n")
}

fn callback_failure(code: &str) -> BrowserPageResult {
    BrowserPageResult::Failure {
        message: match code {
            "access_denied" => "The Athelia connection was declined in the browser.".to_owned(),
            "state_mismatch" | "invalid_callback" | "invalid_method" => "The browser callback could not be verified.".to_owned(),
            "invalid_request" | "server_error" | "temporarily_unavailable" | "authorization_failed" => {
                "The Athelia authorization was not completed.".to_owned()
            }
            _ => "The Athelia connection could not be completed.".to_owned(),
        },
        retry_apply: false,
    }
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

fn listen(
    listener: TcpListener,
    port: u16,
    expected_state: String,
    deadline: Instant,
    stop: Arc<AtomicBool>,
    completion: Arc<BrowserCompletion>,
    deliver: impl FnOnce(CallbackOutcome) + Send + 'static,
) {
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
                    write_simple_page(&mut stream, 400, "Bad Request", "Invalid request", "This callback request could not be read.");
                    continue;
                };
                let mut lines = head.split("\r\n");
                let request = lines.next().unwrap_or("");
                let mut parts = request.split(' ');
                let method = parts.next().unwrap_or("");
                let target = parts.next().unwrap_or("");
                let version = parts.next().unwrap_or("");
                if version != "HTTP/1.1" || parts.next().is_some() {
                    write_simple_page(&mut stream, 400, "Bad Request", "Invalid request", "This callback request is not valid.");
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
                    write_simple_page(&mut stream, 403, "Forbidden", "Request refused", "This callback request came from an unexpected address.");
                    continue;
                }
                let path = target.split('?').next().unwrap_or("");
                if path != CALLBACK_PATH {
                    write_simple_page(&mut stream, 404, "Not Found", "Not found", "This page is not available.");
                    continue;
                }
                if method != "GET" {
                    write_simple_page(&mut stream, 405, "Method Not Allowed", "Request refused", "This callback requires a normal browser navigation.");
                    finish(CallbackOutcome::Invalid("invalid_method".to_owned()));
                    break;
                }
                let Ok(query) = parse_query(target) else {
                    write_simple_page(&mut stream, 400, "Bad Request", "Connection not completed", "The browser callback could not be verified.");
                    finish(CallbackOutcome::Invalid("invalid_callback".to_owned()));
                    break;
                };
                if query.state.as_deref().is_none_or(|s| !ct_eq(s, &expected_state)) {
                    write_simple_page(&mut stream, 400, "Bad Request", "Connection not completed", "The browser callback could not be verified. Return to Athelia and start again.");
                    finish(CallbackOutcome::Invalid("state_mismatch".to_owned()));
                    break;
                }
                if let Some(error) = query.error {
                    let allowed = matches!(error.as_str(), "access_denied" | "invalid_request" | "server_error" | "temporarily_unavailable");
                    let code = if allowed { error } else { "authorization_failed".to_owned() };
                    let failure = callback_failure(&code);
                    let body = format!("{}{}", page_open("Connection not completed"), final_html(&failure));
                    write_html(&mut stream, 200, "OK", body);
                    finish(CallbackOutcome::Denied(code));
                    break;
                }
                let Some(code) = query.code.filter(|c| valid_code(c)) else {
                    write_simple_page(&mut stream, 400, "Bad Request", "Connection not completed", "The browser callback could not be verified. Return to Athelia and start again.");
                    finish(CallbackOutcome::Invalid("invalid_callback".to_owned()));
                    break;
                };
                // Keep this browser response open with a branded connecting page until the desktop
                // has accepted the grant, reloaded the managed sidecar, and verified readiness.
                let _ = write_connecting_page(&mut stream);
                finish(CallbackOutcome::Code(code));
                let wait = deadline.saturating_duration_since(Instant::now()).min(PAGE_TIMEOUT);
                let result = completion.wait(wait).unwrap_or(BrowserPageResult::Failure {
                    message: "Timed out waiting for the Athelia desktop app to finish setup.".to_owned(),
                    retry_apply: true,
                });
                finish_connecting_page(&mut stream, result);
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
