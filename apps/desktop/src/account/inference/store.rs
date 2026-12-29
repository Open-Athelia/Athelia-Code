//! Origin- and identity-bound inference credential slot in the native host OS credential store.
//! The raw gateway key only exists here and in transient `SecretValue` buffers.

use opencode_plugin_runtime::secrets::{self, Credentials, HostCreate, HostDelete, HostUpdate, SecretValue};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::account::http;
use crate::account::model::CredentialIdentity;

use super::contract::{KeyMetadata, MAX_MODELS, valid_gateway_key, valid_model_id};

const HOST_NAMESPACE: &str = "athelia.inference";
const RECORD_VERSION: u8 = 1;
const MAX_RECORD_BYTES: usize = secrets::MAX_SECRET_BYTES;

#[derive(Clone, Debug)]
pub(super) struct StoredInference {
    pub(super) origin: String,
    pub(super) user_id: String,
    pub(super) device_id: String,
    pub(super) device_credential_id: String,
    pub(super) key: KeyMetadata,
    pub(super) api_key: SecretValue,
    pub(super) models: Vec<String>,
}

impl StoredInference {
    pub(super) fn identity(&self) -> CredentialIdentity {
        CredentialIdentity { origin: self.origin.clone(), user_id: self.user_id.clone(), device_id: self.device_id.clone() }
    }

    pub(super) fn api_key(&self) -> &str {
        self.api_key.as_str()
    }
}

/// One exact record written by this app, retained so cleanup can compare-delete without touching
/// a newer or different credential.
pub(super) struct SavedInference {
    pub(super) record: StoredInference,
    pub(super) raw: SecretValue,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WireRecord {
    version: u8,
    origin: String,
    user_id: String,
    device_id: String,
    device_credential_id: String,
    key_id: String,
    key_name: String,
    key_prefix: String,
    created_at: i64,
    api_key: String,
    models: Vec<String>,
}

fn invalid_record() -> String {
    "stored_inference_invalid".to_owned()
}

fn valid_credential_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

fn origin_key(origin: &str) -> Result<String, String> {
    if http::canonical_origin(origin).as_deref() != Some(origin) {
        return Err("origin_unconfigured".to_owned());
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(origin.as_bytes());
    let mut key = String::with_capacity(7 + 64);
    key.push_str("origin-");
    for byte in digest {
        key.push(HEX[(byte >> 4) as usize] as char);
        key.push(HEX[(byte & 0x0f) as usize] as char);
    }
    Ok(key)
}

fn to_wire(record: &StoredInference) -> WireRecord {
    WireRecord {
        version: RECORD_VERSION,
        origin: record.origin.clone(),
        user_id: record.user_id.clone(),
        device_id: record.device_id.clone(),
        device_credential_id: record.device_credential_id.clone(),
        key_id: record.key.id.clone(),
        key_name: record.key.name.clone(),
        key_prefix: record.key.prefix.clone(),
        created_at: record.key.created_at_ms,
        api_key: record.api_key.as_str().to_owned(),
        models: record.models.clone(),
    }
}

fn encode(record: &StoredInference) -> Result<SecretValue, String> {
    let wire = to_wire(record);
    let text = serde_json::to_string(&wire).map_err(|_| "credential_storage_unavailable".to_owned())?;
    if text.len() > MAX_RECORD_BYTES {
        return Err("inference_record_too_large".to_owned());
    }
    Ok(SecretValue::new(text))
}

fn validate_wire(wire: WireRecord, expected_origin: &str) -> Result<StoredInference, String> {
    if wire.version != RECORD_VERSION || wire.origin != expected_origin || http::canonical_origin(expected_origin).as_deref() != Some(expected_origin) {
        return Err(invalid_record());
    }
    if wire.user_id.is_empty() || wire.user_id.len() > 128 || wire.device_id.is_empty() || wire.device_id.len() > 128 {
        return Err(invalid_record());
    }
    if !valid_credential_id(&wire.device_credential_id) || !valid_gateway_key(&wire.api_key) {
        return Err(invalid_record());
    }
    if wire.key_id.is_empty()
        || wire.key_id.len() > 128
        || wire.key_name.is_empty()
        || wire.key_name.len() > 128
        || wire.key_prefix.is_empty()
        || wire.key_prefix.len() > 64
        || wire.created_at < 0
    {
        return Err(invalid_record());
    }
    if wire.models.is_empty() || wire.models.len() > MAX_MODELS || wire.models.iter().any(|m| !valid_model_id(m)) {
        return Err(invalid_record());
    }
    Ok(StoredInference {
        origin: wire.origin,
        user_id: wire.user_id,
        device_id: wire.device_id,
        device_credential_id: wire.device_credential_id,
        key: KeyMetadata { id: wire.key_id, name: wire.key_name, prefix: wire.key_prefix, created_at_ms: wire.created_at },
        api_key: SecretValue::new(wire.api_key),
        models: wire.models,
    })
}

fn decode(raw: &str, origin: &str) -> Result<StoredInference, String> {
    let wire: WireRecord = serde_json::from_str(raw).map_err(|_| invalid_record())?;
    validate_wire(wire, origin)
}

pub(super) fn load_record(
    store: &Credentials,
    origin: &str,
    expected: Option<&CredentialIdentity>,
) -> Result<Option<StoredInference>, String> {
    let key = origin_key(origin)?;
    let raw = secrets::host_get_in(store, HOST_NAMESPACE, &key).map_err(|_| "credential_storage_unavailable".to_owned())?;
    let Some(raw) = raw else { return Ok(None) };
    let record = decode(raw.as_str(), origin)?;
    if let Some(expected) = expected
        && (record.user_id != expected.user_id || record.device_id != expected.device_id || record.origin != expected.origin)
    {
        return Err("inference_identity_mismatch".to_owned());
    }
    Ok(Some(record))
}

/// Creates the origin slot when absent, or atomically replaces it when it already holds a record
/// for the same origin/user/device identity. Never overwrites another account's slot.
pub(super) fn save_record(store: &Credentials, record: &StoredInference) -> Result<SavedInference, String> {
    let key = origin_key(&record.origin)?;
    if record.models.is_empty() || record.models.len() > MAX_MODELS || record.models.iter().any(|m| !valid_model_id(m)) {
        return Err("invalid_inference_response".to_owned());
    }
    if !valid_credential_id(&record.device_credential_id) || !valid_gateway_key(record.api_key()) {
        return Err("invalid_inference_response".to_owned());
    }
    let raw = encode(record)?;
    match secrets::host_get_in(store, HOST_NAMESPACE, &key).map_err(|_| "credential_storage_unavailable".to_owned())? {
        None => match secrets::host_create_in(store, HOST_NAMESPACE, &key, raw.as_str()).map_err(|_| "credential_storage_unavailable".to_owned())? {
            HostCreate::Created => {}
            HostCreate::Exists => return Err("inference_changed".to_owned()),
        },
        Some(existing_raw) => {
            let existing = decode(existing_raw.as_str(), &record.origin)?;
            if existing.user_id != record.user_id || existing.device_id != record.device_id {
                return Err("inference_identity_mismatch".to_owned());
            }
            match secrets::host_update_if_in(store, HOST_NAMESPACE, &key, existing_raw.as_str(), raw.as_str())
                .map_err(|_| "credential_storage_unavailable".to_owned())?
            {
                HostUpdate::Updated => {}
                HostUpdate::Missing | HostUpdate::Mismatch => return Err("inference_changed".to_owned()),
            }
        }
    }
    Ok(SavedInference { record: record.clone(), raw })
}

/// Compare-deletes only the exact record written by this app if it still names the same key and
/// device credential. Missing/different records are left untouched.
pub(super) fn delete_if_matches(store: &Credentials, expected: &StoredInference) -> Result<bool, String> {
    let key = origin_key(&expected.origin)?;
    let raw = secrets::host_get_in(store, HOST_NAMESPACE, &key).map_err(|_| "credential_storage_unavailable".to_owned())?;
    let Some(raw) = raw else { return Ok(false) };
    let current = decode(raw.as_str(), &expected.origin)?;
    if current.user_id != expected.user_id
        || current.device_id != expected.device_id
        || current.device_credential_id != expected.device_credential_id
        || current.key.id != expected.key.id
        || current.key.created_at_ms != expected.key.created_at_ms
    {
        return Ok(false);
    }
    match secrets::host_delete_if_in(store, HOST_NAMESPACE, &key, raw.as_str()).map_err(|_| "credential_storage_unavailable".to_owned())? {
        HostDelete::Deleted => Ok(true),
        HostDelete::Missing | HostDelete::Mismatch => Ok(false),
    }
}

/// Deletes the saved raw record if it still equals `raw`, used by a pending grant's drop cleanup.
pub(super) fn delete_raw_if_matches(store: &Credentials, origin: &str, raw: &str) -> Result<bool, String> {
    let key = origin_key(origin)?;
    match secrets::host_delete_if_in(store, HOST_NAMESPACE, &key, raw).map_err(|_| "credential_storage_unavailable".to_owned())? {
        HostDelete::Deleted => Ok(true),
        HostDelete::Missing | HostDelete::Mismatch => Ok(false),
    }
}

pub(super) fn delete_slot(store: &Credentials, origin: &str) -> Result<bool, String> {
    let key = origin_key(origin)?;
    let raw = secrets::host_get_in(store, HOST_NAMESPACE, &key).map_err(|_| "credential_storage_unavailable".to_owned())?;
    let Some(raw) = raw else { return Ok(false) };
    Ok(matches!(
        secrets::host_delete_if_in(store, HOST_NAMESPACE, &key, raw.as_str()).map_err(|_| "credential_storage_unavailable".to_owned())?,
        HostDelete::Deleted
    ))
}
