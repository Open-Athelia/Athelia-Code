//! Off-UI-thread HTTP and OS credential-store work for Athelia account sign-in.
//!
//! The account API origin defaults to the live public Athelia origin (`https://openathelia.com`).
//! Runtime `ATHELIA_ACCOUNT_URL` wins; otherwise the validated compile-time
//! `ATHELIA_DEFAULT_ACCOUNT_URL` overrides the default when a build explicitly sets it. Invalid
//! values fail closed and disable sign-in. Browser pages use the canonical API origin unless the
//! independent `ATHELIA_ACCOUNT_WEB_ORIGIN` is configured; the live website, console, API and
//! gateway are same-origin, while the PKCE callback stays on loopback.
//! Requests never follow redirects, use a short timeout, and run off the UI thread.
//!
//! The per-device credential is stored only in the native host namespace
//! (`opencode.host.athelia.account/...`), scoped by the canonical issuer origin, through Rune's
//! OS-backed `Credentials` store. It fails closed with no plaintext fallback, never migrates the
//! legacy unscoped entry, and every create/delete is conditional so stale async work cannot
//! overwrite or remove another sign-in.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use opencode_plugin_runtime::secrets::{self, HostCreate, HostDelete};
pub(super) use opencode_plugin_runtime::secrets::Credentials;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

use super::model::{CacheUsageView, CredentialIdentity, DeviceFlow, PollOutcome, Profile, QuotaView, WindowView};

const HOST_SECRET_NAMESPACE: &str = "athelia.account";
const CREDENTIAL_VERSION: u8 = 1;
const DEVICE_SCOPE: &str = "athelia.device.read";
const ACCOUNT_URL_ENV: &str = "ATHELIA_ACCOUNT_URL";
const ACCOUNT_WEB_ORIGIN_ENV: &str = "ATHELIA_ACCOUNT_WEB_ORIGIN";
const CLIENT_NAME_ENV: &str = "ATHELIA_ACCOUNT_CLIENT_NAME";
const ISOLATED_TEST_ENV: &str = "ATHELIA_ISOLATED_TEST";
const HARNESS_EXTERNAL_ENV: &str = "HARNESS_OPEN_EXTERNAL_LOG";
/// Live public website/console/API/gateway origin (same-origin). Isolated tests and local
/// development override the API origin with `ATHELIA_ACCOUNT_URL`; the PKCE callback is always
/// an ephemeral `127.0.0.1` loopback listener.
const DEFAULT_ACCOUNT_URL: &str = "https://openathelia.com";

/// Exact existing console pages supported as browser targets.
const VERIFY_PATH: &str = "/console?device=1";
const BILLING_PATH: &str = "/console?tab=billing";
const SETTINGS_PATH: &str = "/console?tab=settings";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Endpoint {
    /// Canonical issuer origin (`scheme://host[:port]`, default port omitted, no trailing slash).
    pub(super) origin: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WebPage {
    Billing,
    Settings,
}

impl WebPage {
    fn path(self) -> &'static str {
        match self {
            Self::Billing => BILLING_PATH,
            Self::Settings => SETTINGS_PATH,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CredentialDelete {
    Deleted,
    Missing,
    Mismatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RemoteRevoke {
    Revoked,
    AlreadyInvalid,
}

fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

pub(super) fn now_ms() -> i64 {
    unix_now_ms()
}

fn loopback_host(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']);
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Loopback HTTP origins are only for explicit isolated testing. Normal launches ignore stale
/// loopback overrides and use the compiled live origin, so a harness port such as `127.0.0.1:1`
/// can never reach the system browser (`ERR_UNSAFE_PORT`).
pub(super) fn isolated_testing_enabled() -> bool {
    std::env::var_os(ISOLATED_TEST_ENV).is_some_and(|value| !value.is_empty())
        || std::env::var_os(HARNESS_EXTERNAL_ENV).is_some_and(|value| !value.is_empty())
}

pub(super) fn loopback_http_origin(raw: &str) -> bool {
    Url::parse(raw.trim()).is_ok_and(|parsed| parsed.scheme() == "http" && parsed.host_str().is_some_and(loopback_host))
}

/// Strict canonical `scheme://host[:port]` origin. Only HTTPS (or non-privileged loopback HTTP
/// for explicit local development) with no userinfo, path, query or fragment is accepted.
pub(super) fn canonical_origin(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 256 || raw.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    let parsed = Url::parse(raw).ok()?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || (!parsed.path().is_empty() && parsed.path() != "/")
    {
        return None;
    }
    let host = parsed.host_str()?;
    if host.ends_with('.') {
        return None;
    }
    match parsed.scheme() {
        "https" => {}
        "http" if loopback_host(host) => {
            // Never allow privileged/unsafe ports (including port 1) into a browser URL.
            let port = parsed.port_or_known_default()?;
            if !(1024..=65535).contains(&port) {
                return None;
            }
        }
        _ => return None,
    }
    Some(parsed.origin().ascii_serialization())
}

/// The account API origin: an explicit runtime `ATHELIA_ACCOUNT_URL` wins (and fails closed when
/// invalid), except that stale loopback HTTP overrides are ignored outside explicit isolated
/// testing. Otherwise the validated compile-time `ATHELIA_DEFAULT_ACCOUNT_URL` overrides the live
/// default `https://openathelia.com`. Invalid values still return `None` so sign-in stays disabled
/// rather than trusting a bad origin.
pub(super) fn configured_endpoint() -> Option<Endpoint> {
    let raw = match std::env::var_os(ACCOUNT_URL_ENV) {
        Some(value) => {
            let raw = value.to_str()?.trim().to_owned();
            if loopback_http_origin(&raw) && !isolated_testing_enabled() {
                DEFAULT_ACCOUNT_URL.to_owned()
            } else {
                raw
            }
        }
        None => option_env!("ATHELIA_DEFAULT_ACCOUNT_URL").unwrap_or(DEFAULT_ACCOUNT_URL).to_owned(),
    };
    canonical_origin(&raw).map(|origin| Endpoint { origin })
}

/// Whether this process is using Rune's isolated in-memory credential store rather than the OS
/// credential store (the local preview launcher sets `RUNE_CREDENTIALS=memory`).
pub(super) fn memory_credentials_enabled() -> bool {
    std::env::var_os("RUNE_CREDENTIALS").and_then(|value| value.to_str().map(str::to_owned)).as_deref() == Some("memory")
}

/// Trusted web origin for this API origin: an explicit valid `ATHELIA_ACCOUNT_WEB_ORIGIN`, or the
/// API origin itself when that variable is unset/empty. Stale loopback overrides are ignored
/// outside explicit isolated testing; an invalid explicit value disables browser pages rather
/// than silently falling back.
pub(super) fn configured_web_origin_for(endpoint: &Endpoint) -> Option<String> {
    if canonical_origin(&endpoint.origin).as_deref() != Some(endpoint.origin.as_str()) {
        return None;
    }
    let Some(raw) = std::env::var_os(ACCOUNT_WEB_ORIGIN_ENV) else {
        return Some(endpoint.origin.clone());
    };
    let raw = raw.to_str()?.trim();
    if raw.is_empty() || (loopback_http_origin(raw) && !isolated_testing_enabled()) {
        Some(endpoint.origin.clone())
    } else {
        canonical_origin(raw)
    }
}

pub(super) fn configured_web_origin() -> Option<String> {
    let endpoint = configured_endpoint()?;
    configured_web_origin_for(&endpoint)
}

pub(super) fn origin_is_current(origin: &str) -> bool {
    configured_endpoint().is_some_and(|endpoint| endpoint.origin == origin)
}

pub(super) fn endpoint_is_current(endpoint: &Endpoint) -> bool {
    origin_is_current(&endpoint.origin)
}

fn origin_path(origin: &str, path: &str) -> Option<String> {
    if canonical_origin(origin).as_deref() != Some(origin) {
        return None;
    }
    Some(format!("{origin}{path}"))
}

/// Exact code-free browser verification target for a trusted canonical web origin.
fn verification_target(web_origin: &str) -> Option<String> {
    origin_path(web_origin, VERIFY_PATH)
}

fn configured_page_url(page: WebPage) -> Option<String> {
    origin_path(&configured_web_origin()?, page.path())
}

/// True only when `url` is exactly the current configured verification page. Query-embedded
/// codes/credentials and every other origin or path are rejected.
pub(super) fn is_allowed_verification_url(url: &str) -> bool {
    configured_web_origin().and_then(|origin| verification_target(&origin)).as_deref() == Some(url)
}

/// True only when `url` is exactly the current configured page for `page`.
pub(super) fn is_allowed_page_url(page: WebPage, url: &str) -> bool {
    configured_page_url(page).as_deref() == Some(url)
}

pub(super) fn configured_client_name() -> String {
    let raw = std::env::var(CLIENT_NAME_ENV).unwrap_or_default();
    let cleaned = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        "Athelia Desktop".to_owned()
    } else {
        cleaned.chars().take(64).collect()
    }
}

fn trusted_link(web_origin: Option<&str>, page: WebPage, response_path: &str) -> Option<String> {
    let origin = web_origin?;
    if response_path != page.path() {
        return None;
    }
    origin_path(origin, page.path())
}

fn agent_with_timeout(origin: &str, timeout: Duration) -> ureq::Agent {
    let mut config = net_trust::agent_config_for(origin)
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_connect(Some(timeout.min(Duration::from_secs(5))))
        .timeout_global(Some(timeout));
    if let Ok(url) = Url::parse(origin)
        && url.scheme() == "http"
        && url.host_str().is_some_and(loopback_host)
    {
        config = config.proxy(None);
    }
    net_trust::build_agent(config.build())
}

fn agent(origin: &str) -> ureq::Agent {
    agent_with_timeout(origin, Duration::from_secs(10))
}

fn safe_code(raw: &str) -> Option<String> {
    let code = raw.trim();
    (!code.is_empty() && code.len() <= 64 && code.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'))
        .then(|| code.to_owned())
}

pub(super) fn response_error(status: u16, body: &Value) -> String {
    if status == 401 {
        return "invalid_device_credential".to_owned();
    }
    body.pointer("/error/code")
        .and_then(Value::as_str)
        .and_then(safe_code)
        .unwrap_or_else(|| format!("http_{status}"))
}

fn send_json_with_agent(
    agent: &ureq::Agent,
    origin: &str,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    body: Option<Value>,
) -> Result<(u16, Value), String> {
    if canonical_origin(origin).as_deref() != Some(origin) || !path.starts_with('/') || path.starts_with("//") {
        return Err("origin_unconfigured".to_owned());
    }
    let url = format!("{origin}{path}");
    let mut request = if method == "POST" {
        let body = body.unwrap_or_else(|| json!({})).to_string();
        let mut req = agent.post(url.as_str()).header("Accept", "application/json").header("Content-Type", "application/json");
        if let Some(token) = bearer {
            req = req.header("Authorization", &format!("Bearer {token}"));
        }
        req.send(body.as_bytes()).map_err(|_| "network_error".to_owned())?
    } else {
        let mut req = agent.get(url.as_str()).header("Accept", "application/json");
        if let Some(token) = bearer {
            req = req.header("Authorization", &format!("Bearer {token}"));
        }
        req.call().map_err(|_| "network_error".to_owned())?
    };
    let status = request.status().as_u16();
    let raw = request.body_mut().read_to_string().map_err(|_| "network_error".to_owned())?;
    let value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    Ok((status, value))
}

pub(super) fn send_json(origin: &str, method: &str, path: &str, bearer: Option<&str>, body: Option<Value>) -> Result<(u16, Value), String> {
    let agent = agent(origin);
    send_json_with_agent(&agent, origin, method, path, bearer, body)
}

fn invalid_response() -> String {
    "invalid_account_response".to_owned()
}

fn pointer_str<'a>(value: &'a Value, pointer: &str, max_len: usize) -> Result<&'a str, String> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty() && text.len() <= max_len && !text.chars().any(char::is_control))
        .ok_or_else(invalid_response)
}

fn pointer_u64(value: &Value, pointer: &str) -> Result<u64, String> {
    value.pointer(pointer).and_then(Value::as_u64).ok_or_else(invalid_response)
}

fn pointer_i64_nonneg(value: &Value, pointer: &str) -> Result<i64, String> {
    value.pointer(pointer).and_then(Value::as_i64).filter(|number| *number >= 0).ok_or_else(invalid_response)
}

fn pointer_cost(value: &Value, pointer: &str) -> Result<f64, String> {
    value
        .pointer(pointer)
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite() && *number >= 0.0)
        .ok_or_else(invalid_response)
}

fn expect_object(value: &Value, expected: &str) -> Result<(), String> {
    if pointer_str(value, "/object", 128)? == expected {
        Ok(())
    } else {
        Err(invalid_response())
    }
}

fn valid_device_code(code: &str) -> bool {
    (32..=128).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn valid_user_code(code: &str) -> bool {
    (1..=32).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_graphic())
}

fn valid_device_token(token: &str) -> bool {
    token.starts_with("atl_dev_")
        && token.len() <= 200
        && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Starts a device flow. Browser targets come only from the trusted configured web origin; the
/// server's code-free verification URI must match exactly and `verificationUriComplete` (which
/// carries the user code in a query) is deliberately ignored and never stored or opened.
pub(super) fn start_device(endpoint: &Endpoint, web_origin: &str, client_name: &str) -> Result<DeviceFlow, String> {
    let expected_verification = verification_target(web_origin).ok_or_else(|| "origin_unconfigured".to_owned())?;
    if !endpoint_is_current(endpoint) || configured_web_origin_for(endpoint).as_deref() != Some(web_origin) {
        return Err("origin_changed".to_owned());
    }
    let (status, value) = send_json(&endpoint.origin, "POST", "/api/auth/device/start", None, Some(json!({ "clientName": client_name })))?;
    if status != 200 {
        return Err(response_error(status, &value));
    }
    expect_object(&value, "athelia.device-authorization")?;
    let device_code = pointer_str(&value, "/deviceCode", 128)?;
    if !valid_device_code(device_code) {
        return Err(invalid_response());
    }
    let user_code = pointer_str(&value, "/userCode", 32)?;
    if !valid_user_code(user_code) {
        return Err(invalid_response());
    }
    if pointer_str(&value, "/verificationUri", 1024)? != expected_verification.as_str() {
        return Err("untrusted_browser_target".to_owned());
    }
    let expires_in = pointer_u64(&value, "/expiresIn")?;
    let interval = pointer_u64(&value, "/interval")?;
    if !(60..=1800).contains(&expires_in) || !(1..=60).contains(&interval) {
        return Err(invalid_response());
    }
    if !endpoint_is_current(endpoint) || configured_web_origin_for(endpoint).as_deref() != Some(web_origin) {
        return Err("origin_changed".to_owned());
    }
    Ok(DeviceFlow {
        origin: endpoint.origin.clone(),
        web_origin: web_origin.to_owned(),
        device_code: device_code.to_owned(),
        user_code: user_code.to_owned(),
        verification_url: expected_verification,
        expires_at_ms: unix_now_ms().saturating_add(expires_in as i64 * 1000),
        interval_ms: (interval as i64) * 1000,
    })
}

pub(super) fn poll_device(origin: &str, device_code: &str) -> Result<PollOutcome, String> {
    if !origin_is_current(origin) {
        return Err("origin_changed".to_owned());
    }
    let (status, value) = send_json(origin, "POST", "/api/auth/device/token", None, Some(json!({ "deviceCode": device_code })))?;
    if status == 200 {
        expect_object(&value, "athelia.device-grant")?;
        if pointer_str(&value, "/schema", 64)? != "athelia.device-credential.v1"
            || pointer_str(&value, "/tokenType", 16)? != "Bearer"
            || pointer_str(&value, "/scope", 64)? != DEVICE_SCOPE
        {
            return Err(invalid_response());
        }
        // The current website device grant returns the scope at the top level and omits the
        // redundant nested `credential.scope`; validate the nested copy whenever present while
        // still requiring the top-level scope above and `/me`'s `device.scope` later.
        if value.pointer("/credential/scope").is_some() && pointer_str(&value, "/credential/scope", 64)? != DEVICE_SCOPE {
            return Err(invalid_response());
        }
        let _ = pointer_str(&value, "/credential/id", 128)?;
        let token = pointer_str(&value, "/accessToken", 200)?;
        if !valid_device_token(token) {
            return Err(invalid_response());
        }
        return Ok(PollOutcome::Approved { token: token.to_owned() });
    }
    let code = value.pointer("/error/code").and_then(Value::as_str).unwrap_or("");
    Ok(match (status, code) {
        (400, "authorization_pending") => PollOutcome::Pending,
        (400, "access_denied") => PollOutcome::Denied,
        (400, "expired_token") => PollOutcome::Expired,
        (400, "invalid_grant") => PollOutcome::Invalid,
        _ => return Err(response_error(status, &value)),
    })
}

fn windows_from_limits(limits: &Value) -> Result<Vec<WindowView>, String> {
    // The account contract has only the rolling 5-hour, daily and monthly limits. A stale
    // `windows.weekly` object from an older server is ignored: never required, displayed or enforced.
    let mut windows = Vec::with_capacity(3);
    for (label, base) in [("5-hour", "/windows/fiveHour"), ("Today", "/windows/daily"), ("This month", "/windows/monthly")] {
        let used = pointer_u64(limits, &format!("{base}/used"))?;
        let limit = pointer_u64(limits, &format!("{base}/limit"))?;
        let resets_at_ms = pointer_i64_nonneg(limits, &format!("{base}/resetsAt"))?;
        let next_credit_at_ms = if label == "5-hour" {
            match limits.pointer("/windows/fiveHour/nextCreditAt") {
                None | Some(Value::Null) => None,
                Some(value) => {
                    let at = value.as_i64().filter(|at| *at >= 0).ok_or_else(invalid_response)?;
                    if at > 0 && resets_at_ms > 0 && at > resets_at_ms {
                        return Err(invalid_response());
                    }
                    (at > 0).then_some(at)
                }
            }
        } else {
            None
        };
        windows.push(WindowView { label, used, limit, resets_at_ms, next_credit_at_ms });
    }
    Ok(windows)
}

/// Parses the additive `/usage/cache` summary. `available` requires eligible input tokens and a
/// numeric rate (including explicit 0); `unavailable` requires a null rate and no eligible input.
fn cache_from_usage(usage: &Value) -> Result<CacheUsageView, String> {
    let cache = usage.pointer("/usage/cache").filter(|value| value.is_object()).ok_or_else(invalid_response)?;
    let status = pointer_str(cache, "/status", 16)?;
    let cached_input_tokens = pointer_u64(cache, "/cachedInputTokens")?;
    let eligible_input_tokens = pointer_u64(cache, "/eligibleInputTokens")?;
    let covered_requests = pointer_u64(cache, "/coveredRequests")?;
    let eligible_requests = pointer_u64(cache, "/eligibleRequests")?;
    let missing_telemetry_requests = pointer_u64(cache, "/missingTelemetryRequests")?;
    if covered_requests > eligible_requests || missing_telemetry_requests != eligible_requests.saturating_sub(covered_requests) {
        return Err(invalid_response());
    }
    let input_coverage = match cache.get("inputCoverage") {
        Some(Value::Null) => None,
        Some(value) => Some(value.as_f64().filter(|number| number.is_finite() && (0.0..=1.0).contains(number)).ok_or_else(invalid_response)?),
        None => return Err(invalid_response()),
    };
    let hit_rate = match status {
        "available" => {
            if eligible_input_tokens == 0 || cached_input_tokens > eligible_input_tokens {
                return Err(invalid_response());
            }
            let rate = cache
                .get("hitRate")
                .and_then(Value::as_f64)
                .filter(|number| number.is_finite() && (0.0..=1.0).contains(number))
                .ok_or_else(invalid_response)?;
            Some(rate)
        }
        "unavailable" => {
            if eligible_input_tokens != 0 || cached_input_tokens != 0 || !matches!(cache.get("hitRate"), Some(Value::Null)) {
                return Err(invalid_response());
            }
            None
        }
        _ => return Err(invalid_response()),
    };
    Ok(CacheUsageView {
        hit_rate,
        cached_input_tokens,
        eligible_input_tokens,
        covered_requests,
        eligible_requests,
        missing_telemetry_requests,
        input_coverage,
    })
}

/// Fetches and strictly validates the existing site's `/me`, `/usage?days=30`, `/limits` and
/// `/offers` schemas. Required numeric fields are never defaulted to zero; malformed or
/// mismatched responses fail instead of showing fabricated account values.
pub(super) fn fetch_profile(endpoint: &Endpoint, web_origin: Option<&str>, token: &str) -> Result<Profile, String> {
    if !endpoint_is_current(endpoint) {
        return Err("origin_changed".to_owned());
    }
    let (status, me) = send_json(&endpoint.origin, "GET", "/api/device/me", Some(token), None)?;
    if status != 200 {
        return Err(response_error(status, &me));
    }
    expect_object(&me, "athelia.device.account")?;
    if me.get("authenticated").and_then(Value::as_bool) != Some(true) {
        return Err(invalid_response());
    }
    let user_id = pointer_str(&me, "/user/id", 128)?;
    let email = pointer_str(&me, "/user/email", 320)?;
    let plan_id = pointer_str(&me, "/plan/id", 64)?;
    let plan_name = pointer_str(&me, "/plan/name", 128)?;
    let plan_group = pointer_str(&me, "/plan/group", 128)?;
    let device_id = pointer_str(&me, "/device/id", 128)?;
    let device_name = pointer_str(&me, "/device/name", 64)?;
    let device_prefix = pointer_str(&me, "/device/prefix", 64)?;
    if pointer_str(&me, "/device/scope", 64)? != DEVICE_SCOPE {
        return Err(invalid_response());
    }
    let response_web_origin = pointer_str(&me, "/webOrigin", 256)?;
    let billing_path = pointer_str(&me, "/links/billing", 128)?;
    let settings_path = pointer_str(&me, "/links/settings", 128)?;
    let trusted_web = web_origin.filter(|expected| *expected == response_web_origin);
    let billing_url = trusted_link(trusted_web, WebPage::Billing, billing_path);
    let settings_url = trusted_link(trusted_web, WebPage::Settings, settings_path);
    if !endpoint_is_current(endpoint) {
        return Err("origin_changed".to_owned());
    }
    let (status, usage) = send_json(&endpoint.origin, "GET", "/api/device/usage?days=30", Some(token), None)?;
    if status != 200 {
        return Err(response_error(status, &usage));
    }
    expect_object(&usage, "athelia.device.usage")?;
    let usage_days = pointer_u64(&usage, "/days")?;
    if !(1..=90).contains(&usage_days) {
        return Err(invalid_response());
    }
    let usage_requests = pointer_u64(&usage, "/usage/requests")?;
    let usage_total_tokens = pointer_u64(&usage, "/usage/totalTokens")?;
    let usage_credits = pointer_u64(&usage, "/usage/credits")?;
    let usage_cost_usd = pointer_cost(&usage, "/usage/costUsd")?;
    let cache = cache_from_usage(&usage)?;
    if !endpoint_is_current(endpoint) {
        return Err("origin_changed".to_owned());
    }
    let (status, limits) = send_json(&endpoint.origin, "GET", "/api/device/limits", Some(token), None)?;
    if status != 200 {
        return Err(response_error(status, &limits));
    }
    expect_object(&limits, "athelia.device.limits")?;
    if pointer_str(&limits, "/plan/id", 64)? != plan_id {
        return Err(invalid_response());
    }
    let monthly_requests = pointer_u64(&limits, "/plan/limits/monthlyRequests")?;
    let monthly_tokens = pointer_u64(&limits, "/plan/limits/monthlyTokens")?;
    let requests_per_minute = pointer_u64(&limits, "/plan/limits/requestsPerMinute")?;
    let max_concurrent = pointer_u64(&limits, "/plan/limits/maxConcurrent")?;
    let windows = windows_from_limits(&limits)?;
    let quota_value = limits.get("quota").filter(|v| v.is_object()).ok_or_else(invalid_response)?;
    let quota_ok = quota_value.get("ok").and_then(Value::as_bool).ok_or_else(invalid_response)?;
    let quota = if quota_ok {
        QuotaView { ok: true, code: None, reason: None, resets_at_ms: None, window: None }
    } else {
        let quota_code = quota_value.get("code").and_then(Value::as_str).filter(|s| !s.is_empty() && s.len() <= 64).ok_or_else(invalid_response)?.to_owned();
        let quota_reason = quota_value.get("reason").and_then(Value::as_str).filter(|s| !s.is_empty() && s.len() <= 64).ok_or_else(invalid_response)?.to_owned();
        let resets_at_ms = match quota_value.get("resetsAt") {
            Some(Value::Null) | None => None,
            Some(v) => Some(v.as_i64().filter(|n| *n >= 0).ok_or_else(invalid_response)?),
        };
        let window = match quota_value.get("window") {
            Some(Value::Null) | None => None,
            Some(v) => {
                let raw = v.as_str().ok_or_else(invalid_response)?;
                match raw {
                    "fiveHour" | "daily" | "monthly" => Some(raw.to_owned()),
                    // Stale legacy field: ignore its window label but preserve the server denial.
                    "weekly" => None,
                    _ => return Err(invalid_response()),
                }
            }
        };
        QuotaView { ok: false, code: Some(quota_code), reason: Some(quota_reason), resets_at_ms, window }
    };
    if !endpoint_is_current(endpoint) {
        return Err("origin_changed".to_owned());
    }
    let (status, offers_response) = send_json(&endpoint.origin, "GET", "/api/device/offers", Some(token), None)?;
    if status != 200 {
        return Err(response_error(status, &offers_response));
    }
    let offers = super::offers::parse_device_offers(&offers_response)?;
    if !endpoint_is_current(endpoint) {
        return Err("origin_changed".to_owned());
    }
    Ok(Profile {
        identity: CredentialIdentity { origin: endpoint.origin.clone(), user_id: user_id.to_owned(), device_id: device_id.to_owned() },
        email: email.to_owned(),
        plan_name: plan_name.to_owned(),
        plan_group: plan_group.to_owned(),
        device_name: device_name.to_owned(),
        device_prefix: device_prefix.to_owned(),
        billing_url,
        settings_url,
        usage_days,
        usage_requests,
        usage_total_tokens,
        usage_credits,
        usage_cost_usd,
        cache,
        monthly_requests,
        monthly_tokens,
        requests_per_minute,
        max_concurrent,
        windows,
        quota,
        offers,
        refreshed_at_ms: unix_now_ms(),
    })
}

/// Revokes a credential at its canonical issuer origin. Only the site's explicit `204` success or
/// `401 invalid_device_credential` (already invalid) counts; a `404` or any other status is an
/// error and never reported as successful revocation.
pub(super) fn revoke_remote(endpoint: &Endpoint, token: &str) -> Result<RemoteRevoke, String> {
    revoke_remote_with_timeout(endpoint, token, Duration::from_secs(10))
}

/// Same exact device-bound revoke as [`revoke_remote`], with a bounded timeout for best-effort
/// cleanup on normal app quit. Never retries or targets anything other than this exact token.
pub(super) fn revoke_remote_with_timeout(endpoint: &Endpoint, token: &str, timeout: Duration) -> Result<RemoteRevoke, String> {
    if canonical_origin(&endpoint.origin).as_deref() != Some(endpoint.origin.as_str()) {
        return Err("origin_unconfigured".to_owned());
    }
    if !valid_device_token(token) {
        return Err("invalid_device_credential".to_owned());
    }
    let agent = agent_with_timeout(&endpoint.origin, timeout);
    let (status, value) = send_json_with_agent(&agent, &endpoint.origin, "POST", "/api/device/revoke", Some(token), Some(json!({})))?;
    match status {
        204 => Ok(RemoteRevoke::Revoked),
        401 => Ok(RemoteRevoke::AlreadyInvalid),
        _ => Err(response_error(status, &value)),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StoredCredential {
    version: u8,
    origin: String,
    user_id: String,
    device_id: String,
    token: String,
}

impl StoredCredential {
    pub(super) fn token(&self) -> &str {
        &self.token
    }

    pub(super) fn user_id(&self) -> &str {
        &self.user_id
    }

    pub(super) fn device_id(&self) -> &str {
        &self.device_id
    }

    pub(super) fn identity(&self) -> CredentialIdentity {
        CredentialIdentity { origin: self.origin.clone(), user_id: self.user_id.clone(), device_id: self.device_id.clone() }
    }

    pub(super) fn matches(&self, identity: &CredentialIdentity) -> bool {
        self.origin == identity.origin && self.user_id == identity.user_id && self.device_id == identity.device_id
    }
}

/// One storage slot per exact canonical issuer origin. The hash is deterministic and the slot is
/// in the host-only `opencode.host.athelia.account/` namespace, never a plugin namespace.
fn credential_key(origin: &str) -> Option<String> {
    if canonical_origin(origin).as_deref() != Some(origin) {
        return None;
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(origin.as_bytes());
    let mut key = String::with_capacity(7 + 64);
    key.push_str("origin-");
    for byte in digest {
        key.push(HEX[(byte >> 4) as usize] as char);
        key.push(HEX[(byte & 0x0f) as usize] as char);
    }
    Some(key)
}

fn record(identity: &CredentialIdentity, token: &str) -> StoredCredential {
    StoredCredential {
        version: CREDENTIAL_VERSION,
        origin: identity.origin.clone(),
        user_id: identity.user_id.clone(),
        device_id: identity.device_id.clone(),
        token: token.to_owned(),
    }
}

fn encode_record(value: &StoredCredential) -> Result<String, String> {
    serde_json::to_string(value).map_err(|_| "credential_storage_unavailable".to_owned())
}

/// Reads only the slot for `origin`. The legacy unscoped `opencode.plugin.athelia.account/...`
/// entry (if any) is never read, migrated or deleted.
pub(super) fn load_credential(store: &Credentials, origin: &str) -> Result<Option<StoredCredential>, String> {
    let key = credential_key(origin).ok_or_else(|| "origin_unconfigured".to_owned())?;
    let raw = secrets::host_get_in(store, HOST_SECRET_NAMESPACE, &key).map_err(|_| "credential_storage_unavailable".to_owned())?;
    let Some(raw) = raw else { return Ok(None) };
    let value: StoredCredential = serde_json::from_str(raw.as_str()).map_err(|_| "stored_credential_invalid".to_owned())?;
    if value.version != CREDENTIAL_VERSION
        || value.origin != origin
        || value.user_id.is_empty()
        || value.user_id.len() > 128
        || value.device_id.is_empty()
        || value.device_id.len() > 128
        || !valid_device_token(&value.token)
    {
        return Err("stored_credential_invalid".to_owned());
    }
    Ok(Some(value))
}

/// Saves a newly granted credential only when no credential is already stored for this origin.
/// Never overwrites an existing sign-in from this or another window.
pub(super) fn create_credential(store: &Credentials, identity: &CredentialIdentity, token: &str) -> Result<(), String> {
    if !valid_device_token(token) || identity.user_id.is_empty() || identity.device_id.is_empty() {
        return Err(invalid_response());
    }
    let key = credential_key(&identity.origin).ok_or_else(|| "origin_unconfigured".to_owned())?;
    let encoded = encode_record(&record(identity, token))?;
    match secrets::host_create_in(store, HOST_SECRET_NAMESPACE, &key, &encoded).map_err(|_| "credential_storage_unavailable".to_owned())? {
        HostCreate::Created => Ok(()),
        HostCreate::Exists => Err("credential_already_present".to_owned()),
    }
}

/// Removes the origin-scoped credential only when it still contains exactly `identity` + `token`.
pub(super) fn delete_credential_if_matches(store: &Credentials, identity: &CredentialIdentity, token: &str) -> Result<CredentialDelete, String> {
    if !valid_device_token(token) {
        return Ok(CredentialDelete::Mismatch);
    }
    let key = credential_key(&identity.origin).ok_or_else(|| "origin_unconfigured".to_owned())?;
    let expected = encode_record(&record(identity, token))?;
    let result = secrets::host_delete_if_in(store, HOST_SECRET_NAMESPACE, &key, &expected).map_err(|_| "credential_storage_unavailable".to_owned())?;
    Ok(match result {
        HostDelete::Deleted => CredentialDelete::Deleted,
        HostDelete::Missing => CredentialDelete::Missing,
        HostDelete::Mismatch => CredentialDelete::Mismatch,
    })
}

pub(super) fn default_store() -> Credentials {
    secrets::default_store()
}
