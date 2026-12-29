//! Managed-sidecar-only provider environment and readiness verification. Provider config is
//! non-secret; the gateway key is read from the OS credential store and placed only in the child
//! process environment for a sidecar this desktop spawns.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::account::http;

use super::contract::{PROVIDER_ENV, PROVIDER_ID, merge_provider_config};
use super::store;

/// Additively injects `providers.athelia` and the gateway key env reference into a managed sidecar
/// spawn environment. Returns `Ok(())` without changes when no matching inference credential is
/// saved. Invalid saved state or a conflicting `providers.athelia` fails without injecting.
pub(super) fn apply_sidecar_env(env: &mut BTreeMap<String, String>) -> Result<(), String> {
    let Some(endpoint) = http::configured_endpoint() else { return Ok(()) };
    let store = http::default_store();
    let Some(account) = http::load_credential(&store, &endpoint.origin)? else { return Ok(()) };
    let identity = account.identity();
    let Some(record) = store::load_record(&store, &endpoint.origin, Some(&identity))? else { return Ok(()) };
    let existing = env.get("OPENCODE_CONFIG_CONTENT").map(String::as_str);
    let merged = merge_provider_config(existing, &endpoint.origin, &record.models)?;
    env.insert("OPENCODE_CONFIG_CONTENT".to_owned(), merged);
    env.insert(PROVIDER_ENV.to_owned(), record.api_key().to_owned());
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
