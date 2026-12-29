//! Pure protocol, binding and explicit state machine for the native read-only local activity
//! broker (H009). No I/O happens here.
//!
//! The broker exposes only the sanitized `athelia.work-activity.v1` projection of one explicitly
//! selected desktop session through a loopback listener. Access requires a random one-time link
//! code (short expiry, single exchange), then a random short-lived bearer token bound to the
//! desktop instance, window, work project, session, authenticated web owner id and exact loopback
//! origin recorded at exchange. There is no session listing or route, no write/action endpoint,
//! no service password and no raw content. Every transition goes through [`step`].

#![forbid(unsafe_code)]

use base64::Engine as _;
use rune::machine::Effects;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::session::work_activity::ActivityProjection;

pub(crate) const LINK_SCHEMA: &str = "athelia.local-activity-link.v1";
pub(crate) const EXCHANGE_REQUEST_SCHEMA: &str = "athelia.local-activity-exchange-request.v1";
pub(crate) const GRANT_SCHEMA: &str = "athelia.local-activity-grant.v1";
pub(crate) const BINDING_SCHEMA: &str = "athelia.local-activity-binding.v1";
pub(crate) const ERROR_SCHEMA: &str = "athelia.local-activity-error.v1";
pub(crate) const EXCHANGE_PATH: &str = "/athelia/activity/exchange";
pub(crate) const ACTIVITY_PATH: &str = "/athelia/activity";
pub(crate) const LINK_TTL_MS: i64 = 120_000;
pub(crate) const GRANT_TTL_MS: i64 = 120_000;
pub(crate) const MAX_REQUEST_BODY: usize = 4096;

const ID_MAX: usize = 128;
const TOKEN_LEN: usize = 43;

fn token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-')
}

/// Path-free opaque token `[A-Za-z0-9][A-Za-z0-9._:-]{0,127}` (same grammar as the T020/H007
/// projection IDs and authorization fields).
pub(crate) fn is_path_free_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= ID_MAX
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value.bytes().all(token_byte)
}

/// Native OpenCode session id `ses_` plus 1..=124 token characters, never a path.
pub(crate) fn is_session_id(value: &str) -> bool {
    value.as_bytes().first() == Some(&b's')
        && value.strip_prefix("ses_").is_some_and(|rest| !rest.is_empty() && rest.len() <= 124 && rest.bytes().all(token_byte))
}

/// URL-safe unpadded OS-CSPRNG bearer token/link code shape (32 random bytes -> 43 chars).
pub(crate) fn is_bearer_token(value: &str) -> bool {
    value.len() == TOKEN_LEN && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn hex_bytes(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex_bytes(&Sha256::digest(bytes))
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

pub(crate) fn unix_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
}

/// Random 32-byte URL-safe token from the OS CSPRNG; `None` fails closed (never a weak fallback).
pub(crate) fn random_token() -> Option<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).ok()?;
    Some(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

/// Random opaque id such as `inst_<32 hex>` or `run_<32 hex>`; `None` fails closed.
pub(crate) fn random_id(prefix: &str) -> Option<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    let id = format!("{prefix}{}", hex_bytes(&bytes));
    is_path_free_token(&id).then_some(id)
}

/// Canonicalizes an explicit loopback web origin (`http`/`https`, host `127.0.0.1`, `localhost`
/// or `[::1]`, optional port) and rejects credentials, path, query, fragment, controls or any
/// non-loopback host. The returned value is the exact origin later bound to the scoped token.
pub(crate) fn canonical_loopback_origin(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.bytes().any(|byte| byte < 0x20 || byte == 0x7f) {
        return None;
    }
    let (scheme, rest) = raw.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") {
        return None;
    }
    if rest.is_empty() || rest.contains(['/', '?', '#', '@']) || rest.chars().any(char::is_whitespace) {
        return None;
    }
    let (host, port) = if let Some(after_open) = rest.strip_prefix('[') {
        let close = after_open.find(']')?;
        if !after_open[..close].eq_ignore_ascii_case("::1") {
            return None;
        }
        let tail = &after_open[close + 1..];
        ("[::1]".to_owned(), if tail.is_empty() { None } else { Some(tail.strip_prefix(':')?) })
    } else {
        let (host, port) = match rest.rsplit_once(':') {
            Some((host, port)) if !host.contains(':') => (host, Some(port)),
            Some(_) => return None,
            None => (rest, None),
        };
        let host = host.to_ascii_lowercase();
        if !matches!(host.as_str(), "127.0.0.1" | "localhost") {
            return None;
        }
        (host, port)
    };
    let port = match port {
        Some(raw_port) => {
            if raw_port.is_empty() || !raw_port.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let port: u16 = raw_port.parse().ok()?;
            if port == 0 {
                return None;
            }
            Some(port)
        }
        None => None,
    };
    let mut origin = format!("{scheme}://{host}");
    if let Some(port) = port {
        origin.push(':');
        origin.push_str(&port.to_string());
    }
    (origin.len() <= 256).then_some(origin)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Binding {
    pub(crate) desktop_instance_id: String,
    pub(crate) window_id: String,
    pub(crate) work_project_id: String,
    pub(crate) session_id: String,
}

impl Binding {
    pub(crate) fn validate(&self) -> bool {
        is_path_free_token(&self.desktop_instance_id)
            && is_path_free_token(&self.window_id)
            && is_path_free_token(&self.work_project_id)
            && is_session_id(&self.session_id)
    }
}

/// One-time link payload shown only in the native app (never logged or put in a URL query).
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LinkView {
    pub(crate) schema: &'static str,
    pub(crate) endpoint: String,
    pub(crate) link_code: String,
    pub(crate) desktop_instance_id: String,
    pub(crate) window_id: String,
    pub(crate) work_project_id: String,
    pub(crate) session_id: String,
    pub(crate) issued_at_ms: i64,
    pub(crate) expires_at_ms: i64,
}

impl std::fmt::Debug for LinkView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkView")
            .field("schema", &self.schema)
            .field("endpoint", &self.endpoint)
            .field("linkCode", &"[REDACTED]")
            .field("sessionId", &self.session_id)
            .field("expiresAtMs", &self.expires_at_ms)
            .finish()
    }
}

/// Exact exchange request body from the authenticated web backend. Unknown/missing fields fail.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct ExchangeRequest {
    pub(crate) schema: String,
    pub(crate) owner_user_id: String,
    pub(crate) desktop_instance_id: String,
    pub(crate) window_id: String,
    pub(crate) work_project_id: String,
    pub(crate) session_id: String,
}

impl ExchangeRequest {
    pub(crate) fn validate(&self) -> bool {
        self.schema == EXCHANGE_REQUEST_SCHEMA
            && is_path_free_token(&self.owner_user_id)
            && is_path_free_token(&self.desktop_instance_id)
            && is_path_free_token(&self.window_id)
            && is_path_free_token(&self.work_project_id)
            && is_session_id(&self.session_id)
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GrantBindingView {
    pub(crate) schema: &'static str,
    pub(crate) desktop_instance_id: String,
    pub(crate) window_id: String,
    pub(crate) work_project_id: String,
    pub(crate) session_id: String,
    pub(crate) owner_user_id: String,
    pub(crate) origin: String,
    pub(crate) run_id: String,
    pub(crate) scope: &'static str,
    pub(crate) authority: &'static str,
    pub(crate) local_only: bool,
    pub(crate) website_connection: &'static str,
    pub(crate) session_listing_allowed: bool,
    pub(crate) actions_allowed: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GrantResponse {
    pub(crate) schema: &'static str,
    pub(crate) token: String,
    pub(crate) token_type: &'static str,
    pub(crate) expires_at_ms: i64,
    pub(crate) read_only: bool,
    pub(crate) binding: GrantBindingView,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ErrorDetail {
    pub(crate) code: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ErrorEnvelope {
    pub(crate) schema: &'static str,
    pub(crate) error: ErrorDetail,
}

impl ErrorEnvelope {
    pub(crate) fn new(code: &'static str) -> Self {
        Self { schema: ERROR_SCHEMA, error: ErrorDetail { code } }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    InvalidLink,
    LinkExpired,
    InvalidToken,
    TokenExpired,
    OriginNotAllowed,
    InvalidRequest,
    SharingStopped,
    NoActivity,
}

impl Refusal {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::InvalidLink => "invalid_link",
            Self::LinkExpired => "link_expired",
            Self::InvalidToken => "invalid_token",
            Self::TokenExpired => "token_expired",
            Self::OriginNotAllowed => "origin_not_allowed",
            Self::InvalidRequest => "invalid_request",
            Self::SharingStopped => "sharing_stopped",
            Self::NoActivity => "no_activity",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloseReason {
    Disabled,
    SessionChanged,
    SessionClosed,
    WindowClosed,
    Expired,
}

pub(crate) struct AwaitingLink {
    pub(crate) binding: Binding,
    pub(crate) run_id: String,
    pub(crate) endpoint: String,
    pub(crate) link_code: String,
    pub(crate) issued_at_ms: i64,
    pub(crate) expires_at_ms: i64,
}

impl AwaitingLink {
    pub(crate) fn link_view(&self) -> LinkView {
        LinkView {
            schema: LINK_SCHEMA,
            endpoint: self.endpoint.clone(),
            link_code: self.link_code.clone(),
            desktop_instance_id: self.binding.desktop_instance_id.clone(),
            window_id: self.binding.window_id.clone(),
            work_project_id: self.binding.work_project_id.clone(),
            session_id: self.binding.session_id.clone(),
            issued_at_ms: self.issued_at_ms,
            expires_at_ms: self.expires_at_ms,
        }
    }
}

pub(crate) struct GrantedLink {
    pub(crate) binding: Binding,
    pub(crate) run_id: String,
    pub(crate) origin: String,
    pub(crate) owner_user_id: String,
    pub(crate) token_digest: String,
    pub(crate) expires_at_ms: i64,
    pub(crate) projection: Option<ActivityProjection>,
}

/// Explicit lifecycle state of one broker sharing grant. `Off` is represented by the absence of
/// a running broker in the host slot; a shared grant is always `AwaitingLink`, `Granted` or
/// terminal `Closed` awaiting host teardown.
pub(crate) enum State {
    AwaitingLink(Box<AwaitingLink>),
    Granted(Box<GrantedLink>),
    Closed(CloseReason),
}

pub(crate) struct ExchangeAttempt {
    pub(crate) code: String,
    pub(crate) origin: String,
    pub(crate) request: ExchangeRequest,
    pub(crate) candidate_token: String,
    pub(crate) now_ms: i64,
}

pub(crate) struct ActivityAttempt {
    pub(crate) token: String,
    pub(crate) origin: String,
    pub(crate) now_ms: i64,
}

pub(crate) enum Event {
    Exchange(Box<ExchangeAttempt>),
    Activity(ActivityAttempt),
    Refresh { projection: Option<ActivityProjection>, now_ms: i64 },
    Maintain { now_ms: i64 },
    Revoke { reason: CloseReason },
}

pub(crate) enum Effect {
    ExchangeGranted(GrantResponse),
    ExchangeRefused(Refusal),
    ActivityProjection { projection: Option<ActivityProjection> },
    ActivityRefused(Refusal),
    Refresh { changed: bool },
    Revoked,
    Idle,
}

/// The one pure transition function for the broker lifecycle.
pub(crate) fn step(state: &mut State, event: Event) -> Effects<Effect> {
    match event {
        Event::Exchange(attempt) => exchange(state, *attempt),
        Event::Activity(attempt) => activity(state, attempt),
        Event::Refresh { projection, now_ms } => refresh(state, projection, now_ms),
        Event::Maintain { now_ms } => maintain(state, now_ms),
        Event::Revoke { reason } => revoke(state, reason),
    }
}

fn exchange(state: &mut State, attempt: ExchangeAttempt) -> Effects<Effect> {
    let previous = std::mem::replace(state, State::Closed(CloseReason::Disabled));
    let awaiting = match previous {
        State::AwaitingLink(awaiting) => awaiting,
        other => {
            let refusal = match &other {
                State::Closed(CloseReason::Expired) => Refusal::LinkExpired,
                State::Closed(_) => Refusal::SharingStopped,
                State::AwaitingLink(_) | State::Granted(_) => Refusal::InvalidLink,
            };
            *state = other;
            return Effects::one(Effect::ExchangeRefused(refusal));
        }
    };
    if attempt.now_ms >= awaiting.expires_at_ms {
        *state = State::Closed(CloseReason::Expired);
        return Effects::one(Effect::ExchangeRefused(Refusal::LinkExpired));
    }
    // The first exchange pins the token to one exact canonical loopback web origin; all later
    // activity reads must present that same Origin header.
    if canonical_loopback_origin(&attempt.origin).as_deref() != Some(attempt.origin.as_str()) {
        *state = State::AwaitingLink(awaiting);
        return Effects::one(Effect::ExchangeRefused(Refusal::OriginNotAllowed));
    }
    let request = &attempt.request;
    if !request.validate()
        || request.desktop_instance_id != awaiting.binding.desktop_instance_id
        || request.window_id != awaiting.binding.window_id
        || request.work_project_id != awaiting.binding.work_project_id
        || request.session_id != awaiting.binding.session_id
    {
        *state = State::AwaitingLink(awaiting);
        return Effects::one(Effect::ExchangeRefused(Refusal::InvalidRequest));
    }
    if !is_bearer_token(&attempt.code) || !ct_eq(&attempt.code, &awaiting.link_code) {
        *state = State::AwaitingLink(awaiting);
        return Effects::one(Effect::ExchangeRefused(Refusal::InvalidLink));
    }
    if !is_bearer_token(&attempt.candidate_token) {
        *state = State::AwaitingLink(awaiting);
        return Effects::one(Effect::ExchangeRefused(Refusal::InvalidRequest));
    }
    let expires_at_ms = attempt.now_ms.saturating_add(GRANT_TTL_MS);
    let response = GrantResponse {
        schema: GRANT_SCHEMA,
        token: attempt.candidate_token.clone(),
        token_type: "Bearer",
        expires_at_ms,
        read_only: true,
        binding: GrantBindingView {
            schema: BINDING_SCHEMA,
            desktop_instance_id: awaiting.binding.desktop_instance_id.clone(),
            window_id: awaiting.binding.window_id.clone(),
            work_project_id: awaiting.binding.work_project_id.clone(),
            session_id: awaiting.binding.session_id.clone(),
            owner_user_id: request.owner_user_id.clone(),
            origin: attempt.origin.clone(),
            run_id: awaiting.run_id.clone(),
            scope: "single_session_read_only_activity",
            authority: "none",
            local_only: true,
            website_connection: "explicit_one_time_link_local_only",
            session_listing_allowed: false,
            actions_allowed: false,
        },
    };
    *state = State::Granted(Box::new(GrantedLink {
        binding: awaiting.binding,
        run_id: awaiting.run_id,
        origin: attempt.origin.clone(),
        owner_user_id: request.owner_user_id.clone(),
        token_digest: sha256_hex(attempt.candidate_token.as_bytes()),
        expires_at_ms,
        projection: None,
    }));
    Effects::one(Effect::ExchangeGranted(response))
}

fn activity(state: &mut State, attempt: ActivityAttempt) -> Effects<Effect> {
    let previous = std::mem::replace(state, State::Closed(CloseReason::Disabled));
    let granted = match previous {
        State::Granted(granted) => granted,
        other => {
            let refusal = match &other {
                State::Closed(CloseReason::Expired) => Refusal::TokenExpired,
                State::Closed(_) => Refusal::SharingStopped,
                State::AwaitingLink(_) | State::Granted(_) => Refusal::InvalidToken,
            };
            *state = other;
            return Effects::one(Effect::ActivityRefused(refusal));
        }
    };
    if attempt.now_ms >= granted.expires_at_ms {
        *state = State::Closed(CloseReason::Expired);
        return Effects::one(Effect::ActivityRefused(Refusal::TokenExpired));
    }
    if !ct_eq(&attempt.origin, &granted.origin) {
        *state = State::Granted(granted);
        return Effects::one(Effect::ActivityRefused(Refusal::OriginNotAllowed));
    }
    let digest = sha256_hex(attempt.token.as_bytes());
    if !is_bearer_token(&attempt.token) || !ct_eq(&digest, &granted.token_digest) {
        *state = State::Granted(granted);
        return Effects::one(Effect::ActivityRefused(Refusal::InvalidToken));
    }
    let projection = granted.projection.clone();
    *state = State::Granted(granted);
    Effects::one(Effect::ActivityProjection { projection })
}

fn refresh(state: &mut State, projection: Option<ActivityProjection>, now_ms: i64) -> Effects<Effect> {
    let previous = std::mem::replace(state, State::Closed(CloseReason::Disabled));
    match previous {
        State::AwaitingLink(awaiting) => {
            if now_ms >= awaiting.expires_at_ms {
                *state = State::Closed(CloseReason::Expired);
                Effects::one(Effect::Revoked)
            } else {
                *state = State::AwaitingLink(awaiting);
                Effects::one(Effect::Idle)
            }
        }
        State::Granted(mut granted) => {
            if now_ms >= granted.expires_at_ms {
                *state = State::Closed(CloseReason::Expired);
                return Effects::one(Effect::Revoked);
            }
            if let Some(projection) = &projection
                && projection.session_id != granted.binding.session_id
            {
                *state = State::Granted(granted);
                return Effects::one(Effect::Refresh { changed: false });
            }
            let changed = granted.projection != projection;
            if changed {
                granted.projection = projection;
            }
            *state = State::Granted(granted);
            Effects::one(Effect::Refresh { changed })
        }
        State::Closed(reason) => {
            *state = State::Closed(reason);
            Effects::one(Effect::Idle)
        }
    }
}

fn maintain(state: &mut State, now_ms: i64) -> Effects<Effect> {
    let previous = std::mem::replace(state, State::Closed(CloseReason::Disabled));
    match previous {
        State::AwaitingLink(awaiting) => {
            if now_ms >= awaiting.expires_at_ms {
                *state = State::Closed(CloseReason::Expired);
                Effects::one(Effect::Revoked)
            } else {
                *state = State::AwaitingLink(awaiting);
                Effects::one(Effect::Idle)
            }
        }
        State::Granted(granted) => {
            if now_ms >= granted.expires_at_ms {
                *state = State::Closed(CloseReason::Expired);
                Effects::one(Effect::Revoked)
            } else {
                *state = State::Granted(granted);
                Effects::one(Effect::Idle)
            }
        }
        State::Closed(reason) => {
            *state = State::Closed(reason);
            Effects::one(Effect::Idle)
        }
    }
}

fn revoke(state: &mut State, reason: CloseReason) -> Effects<Effect> {
    if matches!(state, State::Closed(_)) {
        return Effects::one(Effect::Idle);
    }
    *state = State::Closed(reason);
    Effects::one(Effect::Revoked)
}
