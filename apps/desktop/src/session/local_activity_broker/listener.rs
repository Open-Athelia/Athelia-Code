//! Minimal loopback HTTP/1.1 listener for the native read-only local activity broker (H009).
//!
//! The listener binds strictly to `127.0.0.1:0`, accepts one bounded request per connection, and
//! requires an exact `Host: 127.0.0.1:<port>` plus an explicit loopback `Origin` header. Only
//! `POST /athelia/activity/exchange` (one-time link -> short-lived scoped token) and
//! `GET /athelia/activity` (token -> sanitized `athelia.work-activity.v1`) exist. No CORS
//! headers, action routes, raw payloads, request logging, service password or session listing are
//! present. Every request and expiry decision goes through the pure state machine in
//! [`super::protocol`].

#![forbid(unsafe_code)]

use std::io::{BufReader, ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::Shared;
use super::protocol::{
    ACTIVITY_PATH, ActivityAttempt, ErrorEnvelope, EXCHANGE_PATH, ExchangeAttempt,
    ExchangeRequest, MAX_REQUEST_BODY, Refusal, canonical_loopback_origin, is_bearer_token,
    random_token, unix_now_ms,
};

const MAX_HEAD_BYTES: usize = 8 * 1024;
const MAX_HEADERS: usize = 64;
const HEAD_TIMEOUT: Duration = Duration::from_millis(800);
const IO_TIMEOUT: Duration = Duration::from_millis(800);
const ACCEPT_POLL: Duration = Duration::from_millis(20);

pub(super) struct ListenerHandle {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ListenerHandle {
    pub(super) fn bind() -> std::io::Result<(TcpListener, u16)> {
        // Reuse the existing browser-tunnel loopback bind: strict 127.0.0.1:0 with
        // SO_EXCLUSIVEADDRUSE on Windows, so no same-user process can co-bind the port.
        let listener = opencode_kit::client::browser_rpc::tunnel_proxy::bind_exclusive_loopback()?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        Ok((listener, port))
    }

    pub(super) fn spawn(listener: TcpListener, port: u16, shared: Arc<Shared>) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("athelia-activity-broker".into())
            .spawn(move || accept_loop(listener, port, shared, thread_stop))?;
        Ok(Self { stop, thread: Some(thread) })
    }

    pub(super) fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // The accept loop polls `stop` every 20 ms and every connection I/O has a bounded timeout,
        // so the handle is detached instead of blocking the UI thread on join.
        self.thread.take();
    }
}

impl Drop for ListenerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn accept_loop(listener: TcpListener, port: u16, shared: Arc<Shared>, stop: Arc<AtomicBool>) {
    let host = format!("127.0.0.1:{port}");
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                stream.set_nonblocking(false).ok();
                stream.set_read_timeout(Some(IO_TIMEOUT)).ok();
                stream.set_write_timeout(Some(IO_TIMEOUT)).ok();
                serve(stream, &host, &shared, &stop);
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => thread::sleep(ACCEPT_POLL),
            Err(_) => {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(ACCEPT_POLL);
            }
        }
    }
}

struct Head {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
}

impl Head {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }

    fn has_header(&self, name: &str) -> bool {
        self.headers.iter().any(|(key, _)| key.eq_ignore_ascii_case(name))
    }
}

enum HeadError {
    Closed,
    Bad,
    TooLarge,
    Timeout,
}

fn read_head(reader: &mut BufReader<TcpStream>) -> Result<Head, HeadError> {
    let deadline = Instant::now() + HEAD_TIMEOUT;
    let mut raw = Vec::with_capacity(512);
    let mut byte = [0u8; 1];
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(if raw.is_empty() { HeadError::Closed } else { HeadError::Timeout });
        }
        reader.get_mut().set_read_timeout(Some(deadline.saturating_duration_since(now).max(Duration::from_millis(1)))).ok();
        match reader.read(&mut byte) {
            Ok(0) => return Err(if raw.is_empty() { HeadError::Closed } else { HeadError::Bad }),
            Ok(_) => raw.push(byte[0]),
            Err(error) if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) || Instant::now() >= deadline => {
                return Err(HeadError::Timeout);
            }
            Err(_) => return Err(HeadError::Bad),
        }
        if raw.len() > MAX_HEAD_BYTES {
            return Err(HeadError::TooLarge);
        }
        if byte[0] == b'\n' && (raw.len() < 2 || raw[raw.len() - 2] != b'\r') {
            return Err(HeadError::Bad);
        }
        if raw.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let head = std::str::from_utf8(&raw[..raw.len() - 4]).map_err(|_| HeadError::Bad)?;
    let mut lines = head.split("\r\n");
    let first = lines.next().ok_or(HeadError::Bad)?;
    if first.is_empty() || first.bytes().any(|byte| byte < 0x20 || byte == 0x7f) {
        return Err(HeadError::Bad);
    }
    let mut parts = first.split(' ');
    let method = parts.next().filter(|value| is_http_token(value)).ok_or(HeadError::Bad)?;
    let target = parts.next().filter(|value| !value.is_empty() && value.len() <= 256).ok_or(HeadError::Bad)?;
    let version = parts.next().ok_or(HeadError::Bad)?;
    if parts.next().is_some() || version != "HTTP/1.1" {
        return Err(HeadError::Bad);
    }
    if target.bytes().any(|byte| byte <= 0x20 || byte == 0x7f) {
        return Err(HeadError::Bad);
    }
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        if line.is_empty()
            || headers.len() >= MAX_HEADERS
            || line.starts_with([' ', '\t'])
            || line.contains('\r')
            || line.contains('\n')
        {
            return Err(HeadError::Bad);
        }
        let (key, value) = line.split_once(':').ok_or(HeadError::Bad)?;
        if !is_http_token(key) {
            return Err(HeadError::Bad);
        }
        let value = value.trim();
        if value.bytes().any(|byte| byte == 0x7f || (byte < 0x20 && byte != b'\t')) {
            return Err(HeadError::Bad);
        }
        if headers.iter().any(|(seen, _)| seen.eq_ignore_ascii_case(key)) {
            return Err(HeadError::Bad);
        }
        headers.push((key.to_owned(), value.to_owned()));
    }
    Ok(Head { method: method.to_owned(), target: target.to_owned(), headers })
}

fn is_http_token(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
                )
        })
}

fn serve(stream: TcpStream, host: &str, shared: &Arc<Shared>, stop: &AtomicBool) {
    let mut reader = BufReader::new(stream);
    let head = match read_head(&mut reader) {
        Ok(head) => head,
        Err(HeadError::Closed) => return,
        Err(HeadError::Timeout) => return write_status(&mut reader, 408, "Request Timeout", "request_timeout"),
        Err(HeadError::TooLarge) => return write_status(&mut reader, 431, "Request Header Fields Too Large", "headers_too_large"),
        Err(HeadError::Bad) => return write_status(&mut reader, 400, "Bad Request", "invalid_request"),
    };
    if head.header("host") != Some(host) {
        return write_status(&mut reader, 403, "Forbidden", "host_not_allowed");
    }
    let Some(origin) = head.header("origin").and_then(canonical_loopback_origin) else {
        return write_status(&mut reader, 403, "Forbidden", "origin_not_allowed");
    };
    if head.target == EXCHANGE_PATH {
        if head.method != "POST" {
            return write_status(&mut reader, 405, "Method Not Allowed", "method_not_allowed");
        }
        handle_exchange(&mut reader, &head, &origin, shared, stop);
    } else if head.target == ACTIVITY_PATH {
        if head.method != "GET" {
            return write_status(&mut reader, 405, "Method Not Allowed", "method_not_allowed");
        }
        handle_activity(&mut reader, &head, &origin, shared, stop);
    } else {
        write_status(&mut reader, 404, "Not Found", "not_found");
    }
}

fn bearer(head: &Head) -> Option<&str> {
    let value = head.header("authorization")?;
    let token = value.strip_prefix("Bearer ")?;
    is_bearer_token(token).then_some(token)
}

fn content_length(head: &Head) -> Result<usize, ()> {
    let raw = head.header("content-length").ok_or(())?;
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(());
    }
    let value: usize = raw.parse().map_err(|_| ())?;
    if value > MAX_REQUEST_BODY {
        return Err(());
    }
    Ok(value)
}

fn read_body(reader: &mut BufReader<TcpStream>, length: usize) -> Option<Vec<u8>> {
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).ok()?;
    Some(body)
}

fn handle_exchange(
    reader: &mut BufReader<TcpStream>,
    head: &Head,
    origin: &str,
    shared: &Arc<Shared>,
    stop: &AtomicBool,
) {
    if head.has_header("transfer-encoding") {
        return write_status(reader, 400, "Bad Request", "invalid_request");
    }
    if head.header("content-type") != Some("application/json") {
        return write_status(reader, 415, "Unsupported Media Type", "invalid_request");
    }
    let Ok(length) = content_length(head) else {
        let status: (u16, &str, &'static str) = if head.header("content-length").is_some_and(|raw| raw.parse::<usize>().is_ok_and(|value| value > MAX_REQUEST_BODY)) {
            (413, "Payload Too Large", "payload_too_large")
        } else {
            (400, "Bad Request", "invalid_request")
        };
        return write_status(reader, status.0, status.1, status.2);
    };
    if length == 0 {
        return write_status(reader, 400, "Bad Request", "invalid_request");
    }
    let Some(body) = read_body(reader, length) else {
        return write_status(reader, 400, "Bad Request", "invalid_request");
    };
    let Ok(request) = serde_json::from_slice::<ExchangeRequest>(&body) else {
        return write_status(reader, 400, "Bad Request", "invalid_request");
    };
    if !request.validate() {
        return write_status(reader, 400, "Bad Request", "invalid_request");
    }
    let Some(code) = bearer(head) else {
        return write_status(reader, 403, "Forbidden", Refusal::InvalidLink.code());
    };
    let Some(candidate_token) = random_token() else {
        return write_status(reader, 503, "Service Unavailable", "unavailable");
    };
    let effect = shared.step(super::protocol::Event::Exchange(Box::new(ExchangeAttempt {
        code: code.to_owned(),
        origin: origin.to_owned(),
        request,
        candidate_token,
        now_ms: unix_now_ms(),
    })));
    if stop.load(Ordering::SeqCst) {
        return write_status(reader, 410, "Gone", Refusal::SharingStopped.code());
    }
    match effect {
        super::protocol::Effect::ExchangeGranted(grant) => {
            if shared.is_closed() {
                stop.store(true, Ordering::SeqCst);
                return write_status(reader, 410, "Gone", Refusal::SharingStopped.code());
            }
            write_json(reader, 200, "OK", &grant);
        }
        super::protocol::Effect::ExchangeRefused(refusal) => {
            if shared.is_closed() {
                stop.store(true, Ordering::SeqCst);
            }
            write_refusal(reader, refusal);
        }
        _ => write_status(reader, 503, "Service Unavailable", "unavailable"),
    }
}

fn handle_activity(
    reader: &mut BufReader<TcpStream>,
    head: &Head,
    origin: &str,
    shared: &Arc<Shared>,
    stop: &AtomicBool,
) {
    if head.has_header("content-length") || head.has_header("transfer-encoding") {
        return write_status(reader, 400, "Bad Request", "invalid_request");
    }
    let Some(token) = bearer(head) else {
        return write_status(reader, 401, "Unauthorized", Refusal::InvalidToken.code());
    };
    let effect = shared.step(super::protocol::Event::Activity(ActivityAttempt {
        token: token.to_owned(),
        origin: origin.to_owned(),
        now_ms: unix_now_ms(),
    }));
    if stop.load(Ordering::SeqCst) {
        return write_status(reader, 410, "Gone", Refusal::SharingStopped.code());
    }
    match effect {
        super::protocol::Effect::ActivityProjection { projection: Some(projection) } => {
            if shared.is_closed() {
                stop.store(true, Ordering::SeqCst);
                return write_status(reader, 410, "Gone", Refusal::SharingStopped.code());
            }
            write_json(reader, 200, "OK", &projection);
        }
        super::protocol::Effect::ActivityProjection { projection: None } => {
            write_status(reader, 404, "Not Found", Refusal::NoActivity.code());
        }
        super::protocol::Effect::ActivityRefused(refusal) => {
            if shared.is_closed() {
                stop.store(true, Ordering::SeqCst);
            }
            write_refusal(reader, refusal);
        }
        _ => write_status(reader, 503, "Service Unavailable", "unavailable"),
    }
}

fn write_refusal(reader: &mut BufReader<TcpStream>, refusal: Refusal) {
    let status: (u16, &str) = match refusal {
        Refusal::InvalidRequest => (400, "Bad Request"),
        Refusal::InvalidLink | Refusal::OriginNotAllowed => (403, "Forbidden"),
        Refusal::InvalidToken => (401, "Unauthorized"),
        Refusal::LinkExpired | Refusal::TokenExpired | Refusal::SharingStopped => (410, "Gone"),
        Refusal::NoActivity => (404, "Not Found"),
    };
    write_status(reader, status.0, status.1, refusal.code());
}

fn write_status(reader: &mut BufReader<TcpStream>, status: u16, reason: &str, code: &'static str) {
    let body = serde_json::to_vec(&ErrorEnvelope::new(code)).unwrap_or_default();
    write_bytes(reader, status, reason, &body);
}

fn write_json<T: serde::Serialize>(reader: &mut BufReader<TcpStream>, status: u16, reason: &str, value: &T) {
    let body = serde_json::to_vec(value).unwrap_or_default();
    write_bytes(reader, status, reason, &body);
}

fn write_bytes(reader: &mut BufReader<TcpStream>, status: u16, reason: &str, body: &[u8]) {
    let stream = reader.get_mut();
    stream.set_write_timeout(Some(IO_TIMEOUT)).ok();
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nPragma: no-cache\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Both);
}
