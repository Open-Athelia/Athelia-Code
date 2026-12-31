//! Native HTTP transport for marketplace reads/downloads: ureq with net-trust OS roots,
//! redirects disabled, bounded body reads with cancellation checks between chunks.
//! Wasm builds get an explicit offline stub (the preview does not browse the marketplace).

use super::api::{HttpError, HttpRequest, HttpResponse, HttpTransport};
use super::api::CancelToken;

#[cfg(not(target_arch = "wasm32"))]
pub struct NativeTransport;

#[cfg(not(target_arch = "wasm32"))]
impl HttpTransport for NativeTransport {
    fn get(&self, request: &HttpRequest, cancel: &CancelToken) -> Result<HttpResponse, HttpError> {
        use std::io::Read;
        use std::time::Duration;

        if cancel.is_cancelled() {
            return Err(HttpError::Cancelled);
        }
        let parsed = url::Url::parse(&request.url).map_err(|_| HttpError::Other("invalid marketplace URL".to_owned()))?;
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(HttpError::Other("marketplace URL must not carry credentials".to_owned()));
        }
        let host = parsed.host_str().ok_or_else(|| HttpError::Other("marketplace URL has no host".to_owned()))?;
        let loopback_http = parsed.scheme() == "http" && super::descriptor::is_loopback_host(host);
        if parsed.scheme() != "https" && !loopback_http {
            return Err(HttpError::Other("refusing non-https marketplace URL".to_owned()));
        }
        let timeout = Duration::from_secs(request.timeout_secs.clamp(1, 120));
        let mut cfg = net_trust::with_external_buffers(net_trust::agent_config())
            .http_status_as_error(false)
            .https_only(!loopback_http)
            .max_redirects(0)
            .timeout_global(Some(timeout))
            .max_idle_connections(0)
            .max_idle_connections_per_host(0);
        // Loopback verification origins must never be routed through an inherited/system proxy,
        // matching the account HTTP client's loopback behavior.
        if loopback_http {
            cfg = cfg.proxy(None);
        }
        let agent = net_trust::build_agent(cfg.build());
        let mut response = agent
            .get(&request.url)
            .header("Accept", request.accept)
            .header("User-Agent", "Athelia-Desktop-Marketplace/1")
            .call()
            .map_err(map_ureq_error)?;
        let status = response.status().as_u16();
        if (300..400).contains(&status) {
            return Err(HttpError::Redirect);
        }
        let content_type = response.headers().get("content-type").and_then(|v| v.to_str().ok()).map(str::to_owned);
        if let Some(length) = response.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok()) {
            if length > request.max_bytes as u64 {
                return Err(HttpError::TooLarge);
            }
        }
        let mut body: Vec<u8> = Vec::new();
        let mut reader = response.body_mut().as_reader();
        let mut buffer = [0u8; 16 * 1024];
        loop {
            if cancel.is_cancelled() {
                return Err(HttpError::Cancelled);
            }
            let read = reader.read(&mut buffer).map_err(map_io_error)?;
            if read == 0 {
                break;
            }
            if body.len().saturating_add(read) > request.max_bytes {
                return Err(HttpError::TooLarge);
            }
            body.extend_from_slice(&buffer[..read]);
        }
        if cancel.is_cancelled() {
            return Err(HttpError::Cancelled);
        }
        Ok(HttpResponse { status, body, content_type })
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn map_ureq_error(error: ureq::Error) -> HttpError {
    match error {
        ureq::Error::Timeout(_) => HttpError::Timeout,
        ureq::Error::HostNotFound => HttpError::Offline("host not found".to_owned()),
        ureq::Error::ConnectionFailed => HttpError::Offline("connection failed".to_owned()),
        ureq::Error::Tls(detail) => HttpError::Tls(detail.to_string()),
        ureq::Error::Io(io) => map_io_error(io),
        other => HttpError::Other(other.to_string()),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn map_io_error(io: std::io::Error) -> HttpError {
    match io.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => HttpError::Timeout,
        std::io::ErrorKind::ConnectionRefused
        | std::io::ErrorKind::ConnectionReset
        | std::io::ErrorKind::ConnectionAborted
        | std::io::ErrorKind::NotConnected
        | std::io::ErrorKind::HostUnreachable
        | std::io::ErrorKind::NetworkUnreachable => HttpError::Offline(io.to_string()),
        _ => HttpError::Other(io.to_string()),
    }
}

#[cfg(target_arch = "wasm32")]
pub struct NativeTransport;

#[cfg(target_arch = "wasm32")]
impl HttpTransport for NativeTransport {
    fn get(&self, _request: &HttpRequest, _cancel: &CancelToken) -> Result<HttpResponse, HttpError> {
        Err(HttpError::Offline("marketplace networking is unavailable in the browser preview".to_owned()))
    }
}
