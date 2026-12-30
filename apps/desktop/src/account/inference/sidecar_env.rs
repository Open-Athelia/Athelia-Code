//! Managed-sidecar-only provider environment and readiness verification. Provider config is
//! non-secret; the gateway key is read from the OS credential store and placed only in the child
//! process environment for a sidecar this desktop spawns.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::account::http;
use crate::account::model::CredentialIdentity;

use super::contract::{MEMORY_ACCOUNT_SCOPE_ENV, PROVIDER_ENV, PROVIDER_ID, merge_provider_config};
use super::store;

fn remove_env(env: &mut BTreeMap<String, String>, key: &str) {
    env.retain(|existing, _| !existing.eq_ignore_ascii_case(key));
}

fn set_env(env: &mut BTreeMap<String, String>, key: &str, value: String) {
    remove_env(env, key);
    env.insert(key.to_owned(), value);
}

/// Host-derived opaque noncredential account scope. It hashes only the authenticated account
/// origin and user id (never a token, gateway key, device credential id or inference key).
fn opaque_account_scope(identity: &CredentialIdentity) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"athelia.ief.optional.memory.account.v1\0");
    for field in [&identity.origin, &identity.user_id] {
        hasher.update((field.len() as u64).to_le_bytes());
        hasher.update(field.as_bytes());
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Returns the memory scope only for the linked active desktop account. The configured origin and
/// the matching account credential + inference record were validated by the caller. If the
/// process-local live account marker is present (after account restore/sign-in), it must exactly
/// match this identity and the current origin; an observed sign-out, account switch or mismatch
/// fails closed. Pre-restore startup has no live marker yet and uses the same saved linked
/// credential + record validation as the provider environment.
fn active_memory_scope(identity: &CredentialIdentity) -> Option<String> {
    if !http::origin_is_current(&identity.origin) {
        return None;
    }
    if let Some(active) = crate::account::live_identity()
        && (&active != identity || !http::origin_is_current(&active.origin))
    {
        return None;
    }
    Some(opaque_account_scope(identity))
}

/// Additively injects `providers.athelia` and the gateway key env reference into a managed sidecar
/// spawn environment. Returns `Ok(())` without changes when no matching inference credential is
/// saved. Invalid saved state or a conflicting `providers.athelia` fails without injecting. Any
/// inherited memory account scope is always removed first; a fresh scope is emitted only for the
/// validated linked account (and must agree with the live marker when one is present).
pub(super) fn apply_sidecar_env(env: &mut BTreeMap<String, String>) -> Result<(), String> {
    remove_env(env, MEMORY_ACCOUNT_SCOPE_ENV);
    let Some(endpoint) = http::configured_endpoint() else { return Ok(()) };
    let store = http::default_store();
    let Some(account) = http::load_credential(&store, &endpoint.origin)? else { return Ok(()) };
    let identity = account.identity();
    let Some(record) = store::load_record(&store, &endpoint.origin, Some(&identity))? else { return Ok(()) };
    let existing = env.get("OPENCODE_CONFIG_CONTENT").map(String::as_str);
    let merged = merge_provider_config(existing, &endpoint.origin, &record.models)?;
    env.insert("OPENCODE_CONFIG_CONTENT".to_owned(), merged);
    set_env(env, PROVIDER_ENV, record.api_key().to_owned());
    if let Some(scope) = active_memory_scope(&identity) {
        set_env(env, MEMORY_ACCOUNT_SCOPE_ENV, scope);
    }
    Ok(())
}

/// Validates a sidecar environment without consuming it, used before stopping a running service.
pub(super) fn preflight_sidecar_env(env: &BTreeMap<String, String>) -> Result<(), String> {
    let mut probe = env.clone();
    apply_sidecar_env(&mut probe)
}

fn list(value: &Value) -> &[Value] {
    value
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| value.as_array())
        .map_or(&[], Vec::as_slice)
}

/// Confirms the live sidecar actually exposes `athelia` and every catalogue model from the saved
/// inference record. Used as the real provider-ready confirmation before reporting connected.
pub(super) fn provider_ready(providers: &Value, models: &Value, expected_models: &[String]) -> bool {
    let has_provider = list(providers).iter().any(|p| p.get("id").and_then(Value::as_str) == Some(PROVIDER_ID));
    if !has_provider {
        return false;
    }
    let listed = list(models);
    expected_models.iter().all(|expected| {
        listed.iter().any(|m| {
            m.get("providerID").and_then(Value::as_str) == Some(PROVIDER_ID)
                && m.get("id").and_then(Value::as_str) == Some(expected.as_str())
                && m.get("enabled").and_then(Value::as_bool) != Some(false)
        })
    })
}
