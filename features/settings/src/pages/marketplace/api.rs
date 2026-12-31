//! Read-only marketplace API client: bounded responses, explicit origin checks, stale-request
//! cancellation tokens, schema/echo validation, and a bounded in-memory page cache.
//!
//! The transport trait keeps networking out of the core logic: the desktop job layer uses
//! `http::NativeTransport` (ureq + net-trust, HTTPS-only with loopback allowed only in explicit
//! isolated mode), while isolated verification uses a loopback fixture transport.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;
use url::Url;

use super::descriptor::{InstallDescriptor, SourceDecl, parse_descriptor, sha256_hex, validate_https_url};
use super::model::{CATALOG_SCHEMA, Manifest, Query, SearchResponse};

pub const MAX_BROWSE_BYTES: usize = 512 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;
pub const MAX_DESCRIPTOR_BYTES: usize = 128 * 1024;
pub const SEARCH_CACHE_CAPACITY: usize = 12;

#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

#[derive(Clone, Debug)]
pub struct HttpRequest {
    pub url: String,
    pub max_bytes: usize,
    pub accept: &'static str,
    pub timeout_secs: u64,
}

#[derive(Clone, Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
    pub content_type: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HttpError {
    Offline(String),
    Timeout,
    TooLarge,
    Redirect,
    Cancelled,
    Tls(String),
    Other(String),
}

pub trait HttpTransport: Send + Sync {
    /// GET only. Never follows redirects. Reads at most `request.max_bytes` body bytes and checks
    /// `cancel` between socket reads so stale searches stop promptly.
    fn get(&self, request: &HttpRequest, cancel: &CancelToken) -> Result<HttpResponse, HttpError>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiError {
    Offline,
    Timeout,
    Cancelled,
    TooLarge,
    Http { status: u16, code: String, message: String },
    InvalidResponse(String),
    FilterUnsupported(String),
    DescriptorNotFound,
    Blocked(String),
}

impl ApiError {
    pub fn user_message(&self) -> String {
        match self {
            Self::Offline => "Marketplace is offline or unreachable. Check the connection and retry.".to_owned(),
            Self::Timeout => "Marketplace request timed out. Retry when the connection is stable.".to_owned(),
            Self::Cancelled => "Request cancelled because the search changed.".to_owned(),
            Self::TooLarge => "Marketplace response exceeded the allowed size limit.".to_owned(),
            Self::Http { status, code, message } => {
                if !message.is_empty() {
                    format!("Marketplace server error ({status} {code}): {message}")
                } else {
                    format!("Marketplace server error ({status} {code}). Retry later.")
                }
            }
            Self::InvalidResponse(detail) => format!("Marketplace server returned an unexpected response: {detail}"),
            Self::FilterUnsupported(filter) => {
                format!("This marketplace server does not support the `{filter}` filter yet. Clear it or update the server.")
            }
            Self::DescriptorNotFound => "No approved install descriptor exists for this entry yet.".to_owned(),
            Self::Blocked(detail) => format!("Marketplace request refused: {detail}"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct FetchedDescriptor {
    /// SHA-256 of the exact descriptor response bytes. Approval pins this hash; any change needs
    /// fresh explicit user approval.
    pub raw_sha256: String,
    pub descriptor: InstallDescriptor,
}

/// Bounded page cache: at most `SEARCH_CACHE_CAPACITY` parsed pages plus one manifest.
#[derive(Debug, Default)]
pub struct SearchCache {
    entries: Vec<CacheEntry>,
    manifest: Option<(String, Manifest)>,
}

#[derive(Debug)]
struct CacheEntry {
    key: String,
    response: SearchResponse,
}

impl SearchCache {
    pub fn get_search(&self, key: &str) -> Option<SearchResponse> {
        self.entries.iter().find(|entry| entry.key == key).map(|entry| entry.response.clone())
    }

    pub fn put_search(&mut self, key: String, response: SearchResponse) {
        self.entries.retain(|entry| entry.key != key);
        self.entries.insert(0, CacheEntry { key, response });
        if self.entries.len() > SEARCH_CACHE_CAPACITY {
            self.entries.truncate(SEARCH_CACHE_CAPACITY);
        }
    }

    pub fn manifest_for(&self, origin: &str) -> Option<Manifest> {
        self.manifest.as_ref().filter(|(cached_origin, _)| cached_origin == origin).map(|(_, manifest)| manifest.clone())
    }

    pub fn put_manifest(&mut self, origin: String, manifest: Manifest) {
        self.manifest = Some((origin, manifest));
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

pub fn encode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn query_string(pairs: &[(&str, String)]) -> String {
    let mut out = String::new();
    for (key, value) in pairs {
        if !out.is_empty() {
            out.push('&');
        }
        out.push_str(key);
        out.push('=');
        out.push_str(&encode_component(value));
    }
    out
}

pub fn normalize_origin(raw: &str, allow_loopback_http: bool) -> Result<String, ApiError> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 256 || raw.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(ApiError::Blocked("marketplace origin is not configured".to_owned()));
    }
    let parsed = Url::parse(raw).map_err(|_| ApiError::Blocked("marketplace origin is not a valid URL".to_owned()))?;
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ApiError::Blocked("marketplace origin must not contain credentials, query or fragment".to_owned()));
    }
    if !parsed.path().is_empty() && parsed.path() != "/" {
        return Err(ApiError::Blocked("marketplace origin must not contain a path".to_owned()));
    }
    let host = parsed.host_str().ok_or_else(|| ApiError::Blocked("marketplace origin has no host".to_owned()))?;
    match parsed.scheme() {
        "https" => {}
        "http" if allow_loopback_http && super::descriptor::is_loopback_host(host) => {}
        "http" => return Err(ApiError::Blocked("marketplace origin must use https".to_owned())),
        _ => return Err(ApiError::Blocked("marketplace origin scheme is unsupported".to_owned())),
    }
    Ok(parsed.origin().ascii_serialization())
}

pub struct ApiClient<'a> {
    origin: String,
    transport: &'a dyn HttpTransport,
    allow_loopback_http: bool,
}

impl<'a> ApiClient<'a> {
    pub fn new(origin: &str, transport: &'a dyn HttpTransport, allow_loopback_http: bool) -> Result<Self, ApiError> {
        Ok(Self { origin: normalize_origin(origin, allow_loopback_http)?, transport, allow_loopback_http })
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    fn get(&self, path_and_query: &str, max_bytes: usize, timeout_secs: u64, accept: &'static str, cancel: &CancelToken) -> Result<HttpResponse, ApiError> {
        self.get_url(format!("{}{}", self.origin, path_and_query), max_bytes, timeout_secs, accept, cancel)
    }

    fn get_url(&self, url: String, max_bytes: usize, timeout_secs: u64, accept: &'static str, cancel: &CancelToken) -> Result<HttpResponse, ApiError> {
        if cancel.is_cancelled() {
            return Err(ApiError::Cancelled);
        }
        let request = HttpRequest { url, max_bytes, accept, timeout_secs };
        let response = self.transport.get(&request, cancel).map_err(|err| match err {
            HttpError::Offline(_) => ApiError::Offline,
            HttpError::Timeout => ApiError::Timeout,
            HttpError::TooLarge => ApiError::TooLarge,
            HttpError::Redirect => ApiError::Blocked("redirect refused".to_owned()),
            HttpError::Cancelled => ApiError::Cancelled,
            HttpError::Tls(detail) => ApiError::Blocked(format!("TLS check failed ({detail})")),
            HttpError::Other(detail) => ApiError::Blocked(detail),
        })?;
        if response.body.len() > max_bytes {
            return Err(ApiError::TooLarge);
        }
        Ok(response)
    }

    fn error_from_response(response: &HttpResponse) -> ApiError {
        let (code, message) = parse_error_body(&response.body);
        if code.is_empty() && message.is_empty() {
            ApiError::Http { status: response.status, code: "http_error".to_owned(), message: String::new() }
        } else {
            ApiError::Http { status: response.status, code: if code.is_empty() { "http_error".to_owned() } else { code }, message }
        }
    }

    pub fn manifest(&self, cancel: &CancelToken) -> Result<Manifest, ApiError> {
        let response = self.get("/api/marketplace/manifest", MAX_MANIFEST_BYTES, 12, "application/json", cancel)?;
        if !(200..300).contains(&response.status) {
            return Err(Self::error_from_response(&response));
        }
        let raw = std::str::from_utf8(&response.body).map_err(|_| ApiError::InvalidResponse("manifest is not UTF-8".to_owned()))?;
        let manifest: Manifest = serde_json::from_str(raw).map_err(|_| ApiError::InvalidResponse("manifest is not valid JSON".to_owned()))?;
        if manifest.schema != CATALOG_SCHEMA {
            return Err(ApiError::InvalidResponse(format!("unexpected manifest schema `{}`", manifest.schema)));
        }
        Ok(manifest)
    }

    pub fn search(&self, query: &Query, cancel: &CancelToken) -> Result<SearchResponse, ApiError> {
        let query = query.clone().normalized();
        let mut pairs: Vec<(&str, String)> = Vec::new();
        if !query.q.is_empty() {
            pairs.push(("q", query.q.clone()));
        }
        if !query.kind.is_empty() {
            pairs.push(("kind", query.kind.clone()));
        }
        if !query.category.is_empty() {
            pairs.push(("category", query.category.clone()));
        }
        if !query.ecosystem.is_empty() {
            pairs.push(("ecosystem", query.ecosystem.clone()));
        }
        if !query.compatibility.is_empty() {
            pairs.push(("compatibility", query.compatibility.clone()));
        }
        if !query.license.is_empty() {
            pairs.push(("license", query.license.clone()));
        }
        pairs.push(("sort", query.sort.id().to_owned()));
        pairs.push(("limit", query.limit.to_string()));
        pairs.push(("offset", query.offset.to_string()));
        let path = format!("/api/marketplace/search?{}", query_string(&pairs));
        let response = self.get(&path, MAX_BROWSE_BYTES, 15, "application/json", cancel)?;
        if response.status == 400 {
            let error = Self::error_from_response(&response);
            if let ApiError::Http { code, message, .. } = &error {
                if code == "invalid_request" && !query.ecosystem.is_empty() && message.to_ascii_lowercase().contains("ecosystem") {
                    return Err(ApiError::FilterUnsupported("ecosystem".to_owned()));
                }
                if code == "invalid_request" && !query.kind.is_empty() && message.to_ascii_lowercase().contains("kind") {
                    return Err(ApiError::FilterUnsupported("kind".to_owned()));
                }
                if code == "invalid_request" && !query.compatibility.is_empty() && message.to_ascii_lowercase().contains("compatibility") {
                    return Err(ApiError::FilterUnsupported("compatibility".to_owned()));
                }
            }
            return Err(error);
        }
        if !(200..300).contains(&response.status) {
            return Err(Self::error_from_response(&response));
        }
        let raw = std::str::from_utf8(&response.body).map_err(|_| ApiError::InvalidResponse("search result is not UTF-8".to_owned()))?;
        let parsed: SearchResponse = serde_json::from_str(raw).map_err(|_| ApiError::InvalidResponse("search result is not valid JSON".to_owned()))?;
        parsed.validate().map_err(ApiError::InvalidResponse)?;
        if !query.ecosystem.is_empty() && parsed.filters.ecosystem.as_deref() != Some(query.ecosystem.as_str()) {
            return Err(ApiError::FilterUnsupported("ecosystem".to_owned()));
        }
        if !query.kind.is_empty() && parsed.filters.kind.as_deref() != Some(query.kind.as_str()) {
            return Err(ApiError::FilterUnsupported("kind".to_owned()));
        }
        if !query.compatibility.is_empty() && parsed.filters.compatibility.as_deref() != Some(query.compatibility.as_str()) {
            return Err(ApiError::FilterUnsupported("compatibility".to_owned()));
        }
        if parsed.limit != query.limit || parsed.offset != query.offset {
            return Err(ApiError::InvalidResponse("search result paging does not match the request".to_owned()));
        }
        Ok(parsed)
    }

    /// Fetches one descriptor (`version = None` asks for the latest approved version). The raw
    /// response bytes are hashed for approval pinning; any shape/schema/forbidden-key violation
    /// rejects the whole descriptor before it can be shown for approval.
    pub fn descriptor(&self, listing_id: &str, version: Option<&str>, cancel: &CancelToken) -> Result<FetchedDescriptor, ApiError> {
        let mut path = format!("/api/marketplace/install-descriptors/{}", encode_component(listing_id));
        if let Some(version) = version.filter(|v| !v.trim().is_empty()) {
            path.push_str("/versions/");
            path.push_str(&encode_component(version.trim()));
        }
        let response = self.get(&path, MAX_DESCRIPTOR_BYTES, 12, "application/json", cancel)?;
        if response.status == 404 {
            let (code, _) = parse_error_body(&response.body);
            if code.is_empty() || code == "descriptor_not_found" || code == "not_found" {
                return Err(ApiError::DescriptorNotFound);
            }
        }
        if !(200..300).contains(&response.status) {
            return Err(Self::error_from_response(&response));
        }
        let raw_sha256 = sha256_hex(&response.body);
        let descriptor = parse_descriptor(&response.body).map_err(ApiError::InvalidResponse)?;
        if let Some(expected_version) = version.filter(|v| !v.trim().is_empty()) {
            if descriptor.version != expected_version.trim() {
                return Err(ApiError::InvalidResponse("descriptor version does not match the requested immutable version".to_owned()));
            }
        }
        if descriptor.listing_id != listing_id {
            return Err(ApiError::InvalidResponse("descriptor listing_id does not match the requested entry".to_owned()));
        }
        Ok(FetchedDescriptor { raw_sha256, descriptor })
    }

    /// Downloads the descriptor's immutable source archive, bounded by its declared size and
    /// verified against its declared SHA-256 before any extraction.
    pub fn download(&self, source: &SourceDecl, cancel: &CancelToken) -> Result<Vec<u8>, ApiError> {
        validate_https_url(&source.url, self.allow_loopback_http).map_err(ApiError::Blocked)?;
        let max_bytes = usize::try_from(source.size).map_err(|_| ApiError::TooLarge)?;
        let response = self.get_url(source.url.clone(), max_bytes, 60, "application/octet-stream", cancel)?;
        if !(200..300).contains(&response.status) {
            return Err(Self::error_from_response(&response));
        }
        if response.body.len() as u64 != source.size {
            return Err(ApiError::InvalidResponse(format!(
                "artifact size mismatch (expected {} bytes, received {})",
                source.size,
                response.body.len()
            )));
        }
        let actual = sha256_hex(&response.body);
        if actual != source.sha256 {
            return Err(ApiError::InvalidResponse("artifact sha256 does not match the approved descriptor".to_owned()));
        }
        Ok(response.body)
    }
}

fn parse_error_body(body: &[u8]) -> (String, String) {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return (String::new(), String::new());
    };
    let error = value.get("error");
    let code = error.and_then(|e| e.get("code")).and_then(Value::as_str).unwrap_or("").chars().take(64).collect();
    let message = error
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .take(240)
        .collect();
    (code, message)
}
