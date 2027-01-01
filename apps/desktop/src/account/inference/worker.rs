//! Off-UI-thread browser OAuth exchange, OS credential-store lifecycle, provider apply and
//! reconciliation workers for the inference connection.

use std::sync::Arc;
use std::time::{Duration, Instant};

use opencode_plugin_runtime::secrets::SecretValue;
use rune::Tx;
use serde_json::json;

use crate::App;
use crate::account::http::{self, Endpoint};
use crate::account::model::CredentialIdentity;

use super::contract::{self, CLIENT_ID, DESKTOP_TOKEN_PATH, KeyMetadata, READ_SCOPE, valid_device_token};
use super::oauth::{self, BrowserFlow, ConnectMode};
use super::sidecar_env;
use super::store::{self, StoredInference};
use super::types::*;

// The bundled CLI loads custom providers asynchronously after the service answers: isolated
// 2.4.6 probes observed providers.athelia appear ~2 s after readiness, with slower starts under
// disk/AV load. Keep a bounded 15 s wall-clock window and preserve the final probe error class.
// A 503 answer is treated as "still loading", not as a failed status check.
const PROVIDER_READY_WINDOW_MS: u64 = 15_000;
const PROVIDER_READY_DELAY_MS: u64 = 200;

pub(super) fn spawn_work(
    app: &mut App,
    work: impl FnOnce() -> Event + Send + 'static,
    failed: impl FnOnce() -> Event + Send + 'static,
) {
    let deliver = app.deliverer();
    let fail_deliver = app.deliverer();
    let spawned = rune::task::spawn("athelia-inference", move || {
        let event = work();
        deliver(Box::new(move |s: &mut App, tx: &mut Tx| super::apply_event(s, tx, event)));
    });
    if spawned.is_err() {
        let event = failed();
        fail_deliver(Box::new(move |s: &mut App, tx: &mut Tx| super::apply_event(s, tx, event)));
    }
}

pub(super) fn run_action(app: &mut App, action: Action) {
    match action {
        Action::StartBrowser { id, identity } => {
            let callback_deliver = app.deliverer();
            spawn_work(
                app,
                move || {
                    let result = start_browser(id, identity, move |outcome| {
                        callback_deliver(Box::new(move |s: &mut App, tx: &mut Tx| {
                            super::apply_event(s, tx, Event::Callback { id, outcome });
                        }));
                    });
                    Event::StartResult { id, result }
                },
                move || Event::StartResult { id, result: Err("task_unavailable".to_owned()) },
            );
        }
        Action::Exchange { id, flow, code } => {
            let fail_origin = flow.origin.clone();
            let fail_web_origin = flow.web_origin.clone();
            spawn_work(
                app,
                move || {
                    let origin = flow.origin.clone();
                    let web_origin = flow.web_origin.clone();
                    let outcome = exchange_flow(&flow, &code);
                    Event::ExchangeResult { id, origin, web_origin, outcome }
                },
                move || Event::ExchangeResult {
                    id,
                    origin: fail_origin,
                    web_origin: fail_web_origin,
                    outcome: ExchangeOutcome { account: None, result: Err("task_unavailable".to_owned()) },
                },
            );
        }
        Action::ApplyPending { id, identity } => {
            spawn_work(
                app,
                move || Event::ApplyResult { id, result: apply_pending(&identity) },
                move || Event::ApplyResult { id, result: Err("task_unavailable".to_owned()) },
            );
        }
        Action::Restore { id, identity } => {
            spawn_work(
                app,
                move || Event::RestoreResult { id, result: restore_saved(identity) },
                move || Event::RestoreResult { id, result: RestoreOutcome::Disconnected { notice: Some(notice_for("task_unavailable")), reload_pending: false } },
            );
        }
        Action::Reconcile { id, identity, key } => {
            spawn_work(
                app,
                move || Event::ReconcileResult { id, result: reconcile_saved(&identity, &key) },
                move || Event::ReconcileResult { id, result: ReconcileOutcome::Unavailable { kind: BlockKind::Offline } },
            );
        }
        Action::Disconnect { id, identity } => {
            spawn_work(
                app,
                move || Event::DisconnectResult { id, result: disconnect_saved(&identity) },
                move || Event::DisconnectResult { id, result: Err("task_unavailable".to_owned()) },
            );
        }
        Action::ReloadManaged { id } => {
            spawn_work(
                app,
                move || Event::ReloadResult { id, result: reload_managed() },
                move || Event::ReloadResult { id, result: Err("task_unavailable".to_owned()) },
            );
        }
    }
}

fn start_browser(id: u64, identity: Option<CredentialIdentity>, deliver: impl FnOnce(oauth::CallbackOutcome) + Send + 'static) -> Result<oauth::BrowserStart, String> {
    let _ = id;
    let endpoint = http::configured_endpoint().ok_or_else(|| "account_not_configured".to_owned())?;
    let web_origin = http::configured_web_origin_for(&endpoint).ok_or_else(|| "origin_unconfigured".to_owned())?;
    if let Some(identity) = &identity {
        let store = http::default_store();
        let Some(account) = http::load_credential(&store, &endpoint.origin)? else { return Err("credential_changed".to_owned()) };
        if !account.matches(identity) {
            return Err("credential_changed".to_owned());
        }
    }
    oauth::begin_flow(&endpoint, &web_origin, identity.as_ref(), deliver)
}

fn valid_credit_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

fn provider_ready_now(expected_models: &[String]) -> Result<bool, String> {
    let Some(server) = crate::servers::sidecar::current() else { return Ok(false) };
    // The actual catalogue shape is `{location, data: [...]}` (with a raw array accepted for
    // fixture compatibility); both are handled by sidecar_env::provider_ready.
    let providers = match server.get("/api/provider") {
        Ok(value) => value,
        Err(error) if error.status() == Some(503) => return Ok(false),
        Err(_) => return Err("provider_check_failed".to_owned()),
    };
    let models = match server.get("/api/model") {
        Ok(value) => value,
        Err(error) if error.status() == Some(503) => return Ok(false),
        Err(_) => return Err("provider_check_failed".to_owned()),
    };
    Ok(sidecar_env::provider_ready(&providers, &models, expected_models))
}

fn wait_provider_ready(expected_models: &[String]) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_millis(PROVIDER_READY_WINDOW_MS);
    let mut last_error: Option<String> = None;
    loop {
        match provider_ready_now(expected_models) {
            Ok(true) => return Ok(()),
            Ok(false) => last_error = None,
            Err(error) => last_error = Some(error),
        }
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(PROVIDER_READY_DELAY_MS).min(deadline.saturating_duration_since(now)));
    }
    Err(last_error.unwrap_or_else(|| "provider_not_ready".to_owned()))
}

fn apply_provider(record: &StoredInference) -> Result<ApplyOutcome, String> {
    match crate::servers::sidecar::reload_provider()? {
        crate::servers::sidecar::ReloadOutcome::Busy => Ok(ApplyOutcome::Busy),
        crate::servers::sidecar::ReloadOutcome::Applied => {
            wait_provider_ready(&record.models)?;
            Ok(ApplyOutcome::Applied)
        }
    }
}

fn exchange_flow(flow: &BrowserFlow, code: &str) -> ExchangeOutcome {
    let mut account: Option<PreparedAccount> = None;
    let result = exchange_inner(flow, code, &mut account);
    match result {
        Ok(ready) => ExchangeOutcome { account, result: Ok(ready) },
        Err(error) => ExchangeOutcome {
            account: account.take(),
            result: Err(error),
        },
    }
}

fn exchange_inner(flow: &BrowserFlow, code: &str, account_out: &mut Option<PreparedAccount>) -> Result<ExchangeReady, String> {
    let endpoint = Endpoint { origin: flow.origin.clone() };
    if !http::endpoint_is_current(&endpoint) || http::configured_web_origin_for(&endpoint).as_deref() != Some(flow.web_origin.as_str()) {
        return Err("origin_changed".to_owned());
    }
    let store = http::default_store();
    let (parent_token, existing_identity) = match flow.mode {
        ConnectMode::Combined => {
            if http::load_credential(&store, &flow.origin)?.is_some() {
                return Err("credential_already_present".to_owned());
            }
            (None, None)
        }
        ConnectMode::BindExisting => {
            let Some(expected) = flow.identity.as_ref() else { return Err("credential_changed".to_owned()) };
            let Some(record) = http::load_credential(&store, &flow.origin)? else { return Err("credential_changed".to_owned()) };
            if !record.matches(expected) {
                return Err("credential_changed".to_owned());
            }
            if super::super::live_identity().as_ref() != Some(expected) {
                return Err("identity_changed".to_owned());
            }
            (Some(SecretValue::new(record.token().to_owned())), Some(expected.clone()))
        }
    };
    if !http::endpoint_is_current(&endpoint) || http::configured_web_origin_for(&endpoint).as_deref() != Some(flow.web_origin.as_str()) {
        return Err("origin_changed".to_owned());
    }
    let body = json!({
        "grantType": "authorization_code",
        "clientId": CLIENT_ID,
        "redirectUri": flow.redirect_uri,
        "code": code,
        "codeVerifier": flow.verifier.as_str(),
    });
    let (status, value) = http::send_json(&flow.origin, "POST", DESKTOP_TOKEN_PATH, parent_token.as_deref(), Some(body))?;
    match status {
        200 => {}
        404 => return Err("inference_unsupported".to_owned()),
        _ => return Err(http::response_error(status, &value)),
    }
    let (inference_value, read_value) = oauth::parse_token_response(&value, flow.mode)?;
    let credential = contract::parse_inference_credential(&inference_value)?;
    let user_id = contract::pointer_str(&value, "/user/id", 128)?.to_owned();
    if !valid_credit_id(&credential.device_credential_id) {
        return Err("invalid_inference_response".to_owned());
    }
    let read_token: SecretValue;
    let identity: CredentialIdentity;
    match flow.mode {
        ConnectMode::Combined => {
            let read = read_value.as_ref().ok_or_else(|| "invalid_grant_response".to_owned())?;
            let access = contract::pointer_str(read, "/accessToken", 200)?;
            if !valid_device_token(access) || contract::pointer_str(read, "/credential/scope", 64).ok() != Some(READ_SCOPE) {
                return Err("invalid_grant_response".to_owned());
            }
            read_token = SecretValue::new(access.to_owned());
            let credential_id = contract::pointer_str(read, "/credential/id", 128)?;
            if credential_id != credential.device_credential_id {
                let _ = contract::revoke_inference(&endpoint, read_token.as_str());
                return Err("invalid_inference_response".to_owned());
            }
            let (profile, guard) = match super::super::complete_browser_account(http::default_store(), &endpoint, &flow.web_origin, access) {
                Ok(pair) => pair,
                Err(error) => {
                    let _ = contract::revoke_inference(&endpoint, read_token.as_str());
                    return Err(error);
                }
            };
            if profile.identity.user_id != user_id {
                let _ = contract::revoke_inference(&endpoint, read_token.as_str());
                drop(guard);
                return Err("user_mismatch".to_owned());
            }
            identity = profile.identity.clone();
            *account_out = Some(PreparedAccount { profile, guard });
        }
        ConnectMode::BindExisting => {
            if read_value.is_some() {
                return Err("invalid_grant_response".to_owned());
            }
            let expected = existing_identity.ok_or_else(|| "credential_changed".to_owned())?;
            if expected.user_id != user_id {
                let _ = contract::revoke_inference(&endpoint, parent_token.as_deref().unwrap_or(""));
                return Err("user_mismatch".to_owned());
            }
            read_token = parent_token.clone().ok_or_else(|| "credential_changed".to_owned())?;
            identity = CredentialIdentity { origin: flow.origin.clone(), user_id: expected.user_id, device_id: expected.device_id };
        }
    }
    if flow.origin != identity.origin {
        let _ = contract::revoke_inference(&endpoint, read_token.as_str());
        return Err("identity_changed".to_owned());
    }
    let models = match contract::fetch_gateway_models(&endpoint, credential.api_key.as_str()) {
        Ok(models) => models,
        Err(error) => {
            let _ = contract::revoke_inference(&endpoint, read_token.as_str());
            return Err(error);
        }
    };
    let record = StoredInference {
        origin: flow.origin.clone(),
        user_id: identity.user_id.clone(),
        device_id: identity.device_id.clone(),
        device_credential_id: credential.device_credential_id.clone(),
        key: credential.key.clone(),
        api_key: credential.api_key.clone(),
        models: models.clone(),
    };
    let saved = match store::save_record(&store, &record) {
        Ok(saved) => saved,
        Err(error) => {
            let _ = contract::revoke_inference(&endpoint, read_token.as_str());
            return Err(error);
        }
    };
    // A transient sidecar/readiness failure must not revoke the freshly-issued device key or
    // demand another browser authorization. Keep the verified record with its cleanup guard and
    // surface the failure as a retryable Blocked state; the guard still revokes it if the UI
    // rejects or supersedes this exchange before acceptance.
    let apply = match apply_provider(&saved.record) {
        Ok(outcome) => outcome,
        Err(error) => ApplyOutcome::Failed(error),
    };
    let key = ConnectedKey::from_record(&saved.record);
    let cleanup = InferenceCleanup::new(store, saved.record, saved.raw, read_token);
    Ok(ExchangeReady {
        inference: PreparedInference { identity, key, cleanup, completion: Arc::clone(&flow.completion) },
        apply,
    })
}

fn apply_pending(identity: &CredentialIdentity) -> Result<ApplyOutcome, String> {
    let endpoint = Endpoint { origin: identity.origin.clone() };
    if !http::endpoint_is_current(&endpoint) {
        return Err("origin_changed".to_owned());
    }
    let store = http::default_store();
    let Some(account) = http::load_credential(&store, &identity.origin)? else { return Err("credential_changed".to_owned()) };
    if !account.matches(identity) || super::super::live_identity().as_ref() != Some(identity) {
        return Err("identity_changed".to_owned());
    }
    let Some(record) = store::load_record(&store, &identity.origin, Some(identity))? else { return Err("inference_missing".to_owned()) };
    apply_provider(&record)
}

fn key_matches(record: &StoredInference, key: &KeyMetadata) -> bool {
    record.key.id == key.id && record.key.prefix == key.prefix && record.key.created_at_ms == key.created_at_ms
}

fn restore_saved(identity: Option<CredentialIdentity>) -> RestoreOutcome {
    let Some(endpoint) = http::configured_endpoint() else {
        return RestoreOutcome::Disconnected { notice: Some(notice_for("origin_unconfigured")), reload_pending: false };
    };
    let store = http::default_store();
    let Some(identity) = identity else {
        let cleared = store::delete_slot(&store, &endpoint.origin).unwrap_or(false);
        return RestoreOutcome::Disconnected { notice: None, reload_pending: cleared };
    };
    if identity.origin != endpoint.origin {
        return RestoreOutcome::Disconnected { notice: Some(notice_for("origin_changed")), reload_pending: false };
    }
    let account = match http::load_credential(&store, &endpoint.origin) {
        Ok(Some(record)) if record.matches(&identity) => record,
        Ok(_) => {
            let cleared = store::delete_slot(&store, &endpoint.origin).unwrap_or(false);
            return RestoreOutcome::Disconnected { notice: Some(notice_for("credential_changed")), reload_pending: cleared };
        }
        Err(error) => {
            let cleared = store::delete_slot(&store, &endpoint.origin).unwrap_or(false);
            return RestoreOutcome::Disconnected { notice: Some(notice_for(&error)), reload_pending: cleared };
        }
    };
    let record = match store::load_record(&store, &endpoint.origin, Some(&identity)) {
        Ok(Some(record)) => record,
        Ok(None) => return RestoreOutcome::Disconnected { notice: None, reload_pending: false },
        Err(error) => return RestoreOutcome::Disconnected { notice: Some(notice_for(&error)), reload_pending: false },
    };
    match contract::fetch_inference_status(&endpoint, account.token()) {
        Ok(status) if status.connected && status.key.as_ref().is_some_and(|key| key_matches(&record, key)) => {
            match provider_ready_now(&record.models) {
                Ok(true) => RestoreOutcome::Connected { identity, key: ConnectedKey::from_record(&record) },
                Ok(false) | Err(_) => RestoreOutcome::Blocked { identity, key: ConnectedKey::from_record(&record), kind: BlockKind::ProviderUnavailable },
            }
        }
        Ok(_) => {
            let cleared = store::delete_if_matches(&store, &record).unwrap_or(false);
            RestoreOutcome::Disconnected { notice: Some(notice_for("revoked")), reload_pending: cleared }
        }
        Err(error) if error == "invalid_device_credential" => {
            let _ = store::delete_if_matches(&store, &record);
            RestoreOutcome::AccountInvalid
        }
        Err(error) if error == "inference_unsupported" => {
            RestoreOutcome::Disconnected { notice: Some(notice_for("inference_unsupported")), reload_pending: false }
        }
        Err(_) => RestoreOutcome::Blocked { identity, key: ConnectedKey::from_record(&record), kind: BlockKind::Offline },
    }
}

fn reconcile_saved(identity: &CredentialIdentity, key: &ConnectedKey) -> ReconcileOutcome {
    let endpoint = Endpoint { origin: identity.origin.clone() };
    if !http::endpoint_is_current(&endpoint) {
        return ReconcileOutcome::Revoked { cleared: false };
    }
    let store = http::default_store();
    let account = match http::load_credential(&store, &identity.origin) {
        Ok(Some(record)) if record.matches(identity) => record,
        Ok(_) => {
            let _ = store::delete_slot(&store, &identity.origin);
            return ReconcileOutcome::AccountInvalid;
        }
        Err(_) => return ReconcileOutcome::Unavailable { kind: BlockKind::Offline },
    };
    let record = match store::load_record(&store, &identity.origin, Some(identity)) {
        Ok(Some(record)) if key_matches(&record, &key.metadata()) => record,
        Ok(Some(record)) => {
            let cleared = store::delete_if_matches(&store, &record).unwrap_or(false);
            return ReconcileOutcome::Revoked { cleared };
        }
        Ok(None) => return ReconcileOutcome::Revoked { cleared: false },
        Err(_) => return ReconcileOutcome::Revoked { cleared: false },
    };
    match contract::fetch_inference_status(&endpoint, account.token()) {
        Ok(status) if status.connected && status.key.as_ref().is_some_and(|k| key_matches(&record, k)) => {
            match provider_ready_now(&record.models) {
                Ok(true) => ReconcileOutcome::StillConnected,
                Ok(false) | Err(_) => ReconcileOutcome::Unavailable { kind: BlockKind::ProviderUnavailable },
            }
        }
        Ok(_) => {
            let cleared = store::delete_if_matches(&store, &record).unwrap_or(false);
            ReconcileOutcome::Revoked { cleared }
        }
        Err(error) if error == "invalid_device_credential" => {
            let _ = store::delete_if_matches(&store, &record);
            ReconcileOutcome::AccountInvalid
        }
        Err(_) => ReconcileOutcome::Unavailable { kind: BlockKind::Offline },
    }
}

fn disconnect_saved(identity: &CredentialIdentity) -> Result<bool, String> {
    let endpoint = Endpoint { origin: identity.origin.clone() };
    if !http::endpoint_is_current(&endpoint) {
        return Err("origin_changed".to_owned());
    }
    let store = http::default_store();
    let Some(account) = http::load_credential(&store, &identity.origin)? else { return Err("credential_changed".to_owned()) };
    if !account.matches(identity) {
        return Err("credential_changed".to_owned());
    }
    let record = store::load_record(&store, &identity.origin, Some(identity)).unwrap_or(None);
    let revoked = contract::revoke_inference(&endpoint, account.token())?;
    if let Some(record) = record {
        let _ = store::delete_if_matches(&store, &record);
    }
    Ok(revoked)
}

fn reload_managed() -> Result<ApplyOutcome, String> {
    if let Some(endpoint) = http::configured_endpoint() {
        let store = http::default_store();
        let _ = store::delete_slot(&store, &endpoint.origin);
    }
    match crate::servers::sidecar::reload_provider()? {
        crate::servers::sidecar::ReloadOutcome::Applied => Ok(ApplyOutcome::Applied),
        crate::servers::sidecar::ReloadOutcome::Busy => Ok(ApplyOutcome::Busy),
    }
}

/// Cleanup for a prepared inference key dropped before UI acceptance.
pub(super) fn cleanup_dropped(inner: &CleanupInner) {
    let endpoint = Endpoint { origin: inner.record.origin.clone() };
    let _ = store::delete_raw_if_matches(&inner.store, &inner.record.origin, inner.raw.as_str());
    let _ = contract::revoke_inference(&endpoint, inner.read_token.as_str());
}

/// Used by the sidecar spawn worker; must stay off the UI thread.
pub(super) fn apply_sidecar_env(env: &mut std::collections::BTreeMap<String, String>) -> Result<(), String> {
    sidecar_env::apply_sidecar_env(env)
}

pub(super) fn preflight_sidecar_env(env: &std::collections::BTreeMap<String, String>) -> Result<(), String> {
    sidecar_env::preflight_sidecar_env(env)
}
