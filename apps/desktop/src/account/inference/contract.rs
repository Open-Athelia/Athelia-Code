//! Strict validators and wire helpers for the Athelia desktop browser OAuth + inference contract.
//! No raw credential is ever logged or put in a URL.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use crate::account::http::{self, Endpoint};

pub(super) const READ_SCOPE: &str = "athelia.device.read";
pub(super) const INFERENCE_SCOPE: &str = "athelia.device.inference";
pub(super) const COMBINED_SCOPE: &str = "athelia.device.read athelia.device.inference";
pub(super) const CLIENT_ID: &str = "athelia-desktop";
pub(super) const DESKTOP_AUTHORIZE_PATH: &str = "/api/auth/desktop/authorize";
pub(super) const DESKTOP_TOKEN_PATH: &str = "/api/auth/desktop/token";
pub(super) const INFERENCE_STATUS_PATH: &str = "/api/device/inference/status";
pub(super) const INFERENCE_REVOKE_PATH: &str = "/api/device/inference/revoke";
pub(super) const PROVIDER_ID: &str = "athelia";
pub(super) const PROVIDER_NAME: &str = "Athelia";
/// OpenCode 2.6 provider package identifier for the OpenAI-compatible adapter.
pub(super) const PROVIDER_PACKAGE: &str = "@opencode/ai/providers/openai-compatible";
pub(super) const PROVIDER_ENV: &str = "ATHELIA_DESKTOP_API_KEY";
pub(crate) const MEMORY_ACCOUNT_SCOPE_ENV: &str = "ATHELIA_IEF_MEMORY_ACCOUNT_SCOPE";
const INFERENCE_CREDENTIAL_OBJECT: &str = "athelia.device-inference-credential";
const INFERENCE_CREDENTIAL_SCHEMA: &str = "athelia.device-inference-credential.v1";
const INFERENCE_STATUS_OBJECT: &str = "athelia.device-inference-status";
const INFERENCE_STATUS_SCHEMA: &str = "athelia.device-inference-status.v1";
const DESKTOP_GRANT_OBJECT: &str = "athelia.desktop-grant";
const DESKTOP_GRANT_SCHEMA: &str = "athelia.desktop-grant.v1";
pub(super) const MAX_MODELS: usize = 64;

fn invalid_response() -> String {
    "invalid_inference_response".to_owned()
}

pub(super) fn pointer_str<'a>(value: &'a Value, pointer: &str, max_len: usize) -> Result<&'a str, String> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty() && text.len() <= max_len && !text.chars().any(char::is_control))
        .ok_or_else(invalid_response)
}

pub(super) fn pointer_u64(value: &Value, pointer: &str) -> Result<u64, String> {
    value.pointer(pointer).and_then(Value::as_u64).ok_or_else(invalid_response)
}

pub(super) fn valid_model_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'/' | b'\\' | b'"' | b'\''))
}

pub(super) fn valid_gateway_key(token: &str) -> bool {
    token.starts_with("atl_live_")
        && token.len() > "atl_live_".len()
        && token.len() <= 200
        && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(super) fn valid_device_token(token: &str) -> bool {
    token.starts_with("atl_dev_")
        && token.len() <= 200
        && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(super) fn object_field<'a>(value: &'a Value, expected: &str) -> Result<&'a Value, String> {
    if pointer_str(value, "/object", 128)? == expected {
        Ok(value)
    } else {
        Err(invalid_response())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct KeyMetadata {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) prefix: String,
    pub(super) created_at_ms: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct InferenceGrantCredential {
    pub(super) api_key: opencode_plugin_runtime::secrets::SecretValue,
    pub(super) key: KeyMetadata,
    pub(super) device_credential_id: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct InferenceStatus {
    pub(super) connected: bool,
    pub(super) key: Option<KeyMetadata>,
}

pub(super) fn parse_key_metadata(value: &Value, base: &str) -> Result<KeyMetadata, String> {
    let at = |field: &str| format!("{base}/{field}");
    Ok(KeyMetadata {
        id: pointer_str(value, &at("id"), 128)?.to_owned(),
        name: pointer_str(value, &at("name"), 128)?.to_owned(),
        prefix: pointer_str(value, &at("prefix"), 64)?.to_owned(),
        created_at_ms: i64::try_from(pointer_u64(value, &at("createdAt"))?).map_err(|_| invalid_response())?,
    })
}

pub(super) fn parse_inference_credential(value: &Value) -> Result<InferenceGrantCredential, String> {
    object_field(value, INFERENCE_CREDENTIAL_OBJECT)?;
    if pointer_str(value, "/schema", 64)? != INFERENCE_CREDENTIAL_SCHEMA
        || pointer_str(value, "/tokenType", 16)? != "Bearer"
        || pointer_str(value, "/scope", 64)? != INFERENCE_SCOPE
    {
        return Err(invalid_response());
    }
    let api_key = pointer_str(value, "/apiKey", 200)?;
    if !valid_gateway_key(api_key) {
        return Err(invalid_response());
    }
    let key = parse_key_metadata(value, "/key")?;
    let device_credential_id = pointer_str(value, "/deviceCredentialId", 128)?.to_owned();
    Ok(InferenceGrantCredential {
        api_key: opencode_plugin_runtime::secrets::SecretValue::new(api_key.to_owned()),
        key,
        device_credential_id,
    })
}

pub(super) fn parse_status(value: &Value) -> Result<InferenceStatus, String> {
    object_field(value, INFERENCE_STATUS_OBJECT)?;
    if pointer_str(value, "/schema", 64)? != INFERENCE_STATUS_SCHEMA || pointer_str(value, "/scope", 64)? != INFERENCE_SCOPE {
        return Err(invalid_response());
    }
    let connected = value.get("connected").and_then(Value::as_bool).ok_or_else(invalid_response)?;
    match (connected, value.get("key")) {
        (true, Some(key)) if key.is_object() => Ok(InferenceStatus { connected, key: Some(parse_key_metadata(value, "/key")?) }),
        (false, None) | (false, Some(Value::Null)) => Ok(InferenceStatus { connected, key: None }),
        _ => Err(invalid_response()),
    }
}

pub(super) fn parse_desktop_grant(value: &Value) -> Result<(Value, Option<Value>), String> {
    object_field(value, DESKTOP_GRANT_OBJECT)?;
    if pointer_str(value, "/schema", 64)? != DESKTOP_GRANT_SCHEMA
        || pointer_str(value, "/tokenType", 16)? != "Bearer"
        || pointer_str(value, "/scope", 96)? != COMBINED_SCOPE
    {
        return Err(invalid_response());
    }
    let inference = value.get("inference").filter(|v| v.is_object()).ok_or_else(invalid_response)?;
    let _ = parse_inference_credential(inference)?;
    let read = match value.get("readCredential") {
        Some(v) if v.is_object() => Some(v.clone()),
        Some(Value::Null) | None => None,
        _ => return Err(invalid_response()),
    };
    Ok((inference.clone(), read))
}

pub(super) fn fetch_inference_status(endpoint: &Endpoint, read_token: &str) -> Result<InferenceStatus, String> {
    if !http::endpoint_is_current(endpoint) {
        return Err("origin_changed".to_owned());
    }
    let (status, value) = http::send_json(&endpoint.origin, "GET", INFERENCE_STATUS_PATH, Some(read_token), None)?;
    if status == 404 {
        return Err("inference_unsupported".to_owned());
    }
    if status != 200 {
        return Err(http::response_error(status, &value));
    }
    let parsed = parse_status(&value)?;
    if !http::endpoint_is_current(endpoint) {
        return Err("origin_changed".to_owned());
    }
    Ok(parsed)
}

pub(super) fn revoke_inference(endpoint: &Endpoint, read_token: &str) -> Result<bool, String> {
    if !http::endpoint_is_current(endpoint) {
        return Err("origin_changed".to_owned());
    }
    let (status, value) = http::send_json(&endpoint.origin, "POST", INFERENCE_REVOKE_PATH, Some(read_token), Some(json!({})))?;
    match status {
        204 => Ok(true),
        401 => Ok(false),
        404 => Err("inference_unsupported".to_owned()),
        _ => Err(http::response_error(status, &value)),
    }
}

pub(super) fn fetch_gateway_models(endpoint: &Endpoint, api_key: &str) -> Result<Vec<String>, String> {
    if !http::endpoint_is_current(endpoint) {
        return Err("origin_changed".to_owned());
    }
    let (status, value) = http::send_json(&endpoint.origin, "GET", "/v1/models", Some(api_key), None)?;
    if status != 200 {
        return Err(http::response_error(status, &value));
    }
    let data = value.get("data").and_then(Value::as_array).ok_or_else(invalid_response)?;
    let mut ids = BTreeSet::new();
    for item in data {
        let id = item.get("id").and_then(Value::as_str).filter(|id| valid_model_id(id)).ok_or_else(invalid_response)?;
        if ids.len() >= MAX_MODELS {
            return Err(invalid_response());
        }
        ids.insert(id.to_owned());
    }
    if ids.is_empty() {
        return Err(invalid_response());
    }
    if !http::endpoint_is_current(endpoint) {
        return Err("origin_changed".to_owned());
    }
    Ok(ids.into_iter().collect())
}

/// Non-secret OpenCode provider document. The gateway key is referenced only through
/// `{env:ATHELIA_DESKTOP_API_KEY}`; it never appears in config files or provider state.
pub(super) fn provider_entry(origin: &str, model_ids: &[String]) -> Result<Value, String> {
    if http::canonical_origin(origin).as_deref() != Some(origin) {
        return Err("origin_unconfigured".to_owned());
    }
    let mut models = serde_json::Map::new();
    for id in model_ids {
        if !valid_model_id(id) || models.len() >= MAX_MODELS {
            return Err(invalid_response());
        }
        models.insert(id.clone(), json!({ "name": id }));
    }
    if models.is_empty() {
        return Err(invalid_response());
    }
    Ok(json!({
        "name": PROVIDER_NAME,
        "package": PROVIDER_PACKAGE,
        "settings": {
            "baseURL": format!("{origin}/v1"),
            "apiKey": format!("{{env:{PROVIDER_ENV}}}")
        },
        "models": Value::Object(models),
    }))
}

/// Additively inserts `providers.athelia` into an existing `OPENCODE_CONFIG_CONTENT` document.
/// Refuses malformed documents, non-object `providers`, and any existing `providers.athelia`
/// rather than silently overwriting user configuration.
pub(super) fn merge_provider_config(existing: Option<&str>, origin: &str, model_ids: &[String]) -> Result<String, String> {
    let mut document = match existing.map(str::trim).filter(|raw| !raw.is_empty()) {
        Some(raw) => serde_json::from_str::<Value>(raw).map_err(|_| "config_invalid".to_owned())?,
        None => json!({}),
    };
    let object = document.as_object_mut().ok_or_else(|| "config_invalid".to_owned())?;
    if !object.contains_key("providers") {
        object.insert("providers".to_owned(), json!({}));
    }
    let providers = object.get_mut("providers").and_then(Value::as_object_mut).ok_or_else(|| "config_invalid".to_owned())?;
    if providers.contains_key(PROVIDER_ID) {
        return Err("provider_conflict".to_owned());
    }
    providers.insert(PROVIDER_ID.to_owned(), provider_entry(origin, model_ids)?);
    serde_json::to_string(&document).map_err(|_| "config_invalid".to_owned())
}
