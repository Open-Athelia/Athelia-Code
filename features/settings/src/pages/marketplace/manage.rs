//! Enable/disable, uninstall and update checks for workspace-scoped marketplace installs.

use std::fs;

use serde_json::Value;

use super::api::{ApiClient, CancelToken, HttpTransport};
use super::descriptor::{HostFacts, semver_tuple};
use super::install::{
    ConfigDoc, InstallError, InstalledItem, STATE_DIR, Undo, UpdateCheck, UpdateStatus, WorkspaceScope, check_config_current, config_undo, ensure_pristine, expected_config_value, load_config,
    load_state_at, recover, rollback, scope_bindings, state_dir, state_path, write_config, write_state_atomic,
};
/// Enables or disables an installed item, changing only workspace-scoped managed files/config.
pub fn set_enabled(scope: &WorkspaceScope, listing_id: &str, enabled: bool) -> Result<InstalledItem, InstallError> {
    let (root, workspace_binding, account_binding) = scope_bindings(scope)?;
    recover(&root);
    let state = load_state_at(&root, &workspace_binding, &account_binding)?;
    let idx = state.items.iter().position(|item| item.listing_id == listing_id).ok_or_else(|| InstallError::new("not_installed", "The entry is not installed in this workspace."))?;
    let item = state.items[idx].clone();
    if item.enabled == enabled {
        return Ok(item);
    }
    let mut updated = item.clone();
    updated.enabled = enabled;
    let seq = state.next_seq.saturating_add(1);
    let tmp_dir = state_dir(&root).join("tmp");
    fs::create_dir_all(&tmp_dir).map_err(|e| InstallError::new("io_error", format!("Cannot create staging folder: {e}")))?;
    let mut undo: Vec<Undo> = Vec::new();
    let outcome = (|| -> Result<(), InstallError> {
        match item.kind.as_str() {
            "skill" => {
                let active = root.join(format!(".opencode/skills/{}", item.slug));
                let disabled = root.join(format!("{STATE_DIR}/disabled/skills/{}", item.slug));
                let (from, to) = if enabled { (disabled, active) } else { (active, disabled) };
                ensure_pristine(&from, &item.files, &item)?;
                if let Some(parent) = to.parent() {
                    fs::create_dir_all(parent).map_err(|e| InstallError::new("io_error", format!("Cannot create folder: {e}")))?;
                }
                if to.exists() {
                    return Err(InstallError::new("conflict", "The target skill folder already exists; refusing to overwrite it."));
                }
                fs::rename(&from, &to).map_err(|e| InstallError::new("io_error", format!("Cannot move skill folder: {e}")))?;
                undo.push(Undo::RenameBack { from: to.clone(), to: from.clone() });
            }
            "mcp_server" => {
                let doc = load_config(&root)?;
                check_config_current(&doc, &item)?;
                let binding = item.config.as_ref().ok_or_else(|| InstallError::new("config_invalid", "Missing config binding."))?;
                let mut root_obj = doc.root.clone();
                let servers = root_obj
                    .get_mut("mcp")
                    .and_then(Value::as_object_mut)
                    .and_then(|mcp| mcp.get_mut("servers"))
                    .and_then(Value::as_object_mut)
                    .ok_or_else(|| InstallError::new("config_modified", "The workspace opencode.json mcp.servers section was removed; your edit was preserved."))?;
                servers.insert(binding.key.clone(), expected_config_value(&item, enabled));
                let next = ConfigDoc { path: doc.path.clone(), existed: doc.existed, original: doc.original.clone(), root: root_obj };
                write_config(&root, &next, seq)?;
                undo.push(config_undo(&doc));
            }
            "opencode_plugin" => {
                let doc = load_config(&root)?;
                check_config_current(&doc, &item)?;
                let binding = item.config.as_ref().ok_or_else(|| InstallError::new("config_invalid", "Missing config binding."))?;
                let mut root_obj = doc.root.clone();
                let mut changed = false;
                if enabled {
                    if !root_obj.get("plugins").is_some_and(Value::is_array) {
                        if root_obj.contains_key("plugins") {
                            return Err(InstallError::new("config_invalid", "The workspace opencode.json `plugins` value is not an array."));
                        }
                        root_obj.insert("plugins".to_owned(), Value::Array(Vec::new()));
                    }
                    let items = root_obj.get_mut("plugins").and_then(Value::as_array_mut).ok_or_else(|| InstallError::new("config_invalid", "The workspace opencode.json `plugins` value is not an array."))?;
                    if !items.iter().any(|value| value.as_str() == Some(binding.key.as_str())) {
                        items.push(Value::String(binding.key.clone()));
                        changed = true;
                    }
                } else if let Some(Value::Array(items)) = root_obj.get_mut("plugins") {
                    let before = items.len();
                    items.retain(|value| value.as_str() != Some(binding.key.as_str()));
                    changed = items.len() != before;
                }
                if changed {
                    let next = ConfigDoc { path: doc.path.clone(), existed: doc.existed, original: doc.original.clone(), root: root_obj };
                    write_config(&root, &next, seq)?;
                    undo.push(config_undo(&doc));
                }
            }
            _ => return Err(InstallError::new("state_invalid", "Installed item has an unsupported kind.")),
        }
        let mut next_state = state.clone();
        next_state.next_seq = seq;
        next_state.items[idx] = updated.clone();
        let state_file = state_path(&root);
        let previous_state = fs::read(&state_file).ok();
        write_state_atomic(&root, &next_state)?;
        match previous_state {
            Some(bytes) => undo.push(Undo::RestoreState { path: state_file, bytes }),
            None => undo.push(Undo::RemoveState(state_file)),
        }
        Ok(())
    })();
    match outcome {
        Ok(()) => {
            undo.clear();
            let _ = fs::remove_dir_all(&tmp_dir);
            Ok(updated)
        }
        Err(error) => {
            rollback(undo);
            let _ = fs::remove_dir_all(&tmp_dir);
            Err(error)
        }
    }
}

/// Removes an installed entry after verifying every managed file/config entry is pristine.
/// User-modified files or config entries make this fail with `user_modified`/`config_modified`.
pub fn uninstall(scope: &WorkspaceScope, listing_id: &str) -> Result<(), InstallError> {
    let (root, workspace_binding, account_binding) = scope_bindings(scope)?;
    recover(&root);
    let state = load_state_at(&root, &workspace_binding, &account_binding)?;
    let idx = state.items.iter().position(|item| item.listing_id == listing_id).ok_or_else(|| InstallError::new("not_installed", "The entry is not installed in this workspace."))?;
    let item = state.items[idx].clone();
    let seq = state.next_seq.saturating_add(1);
    let tmp_dir = state_dir(&root).join("tmp");
    fs::create_dir_all(&tmp_dir).map_err(|e| InstallError::new("io_error", format!("Cannot create staging folder: {e}")))?;
    let mut undo: Vec<Undo> = Vec::new();
    let outcome = (|| -> Result<(), InstallError> {
        match item.kind.as_str() {
            "skill" => {
                let active = root.join(format!(".opencode/skills/{}", item.slug));
                let disabled = root.join(format!("{STATE_DIR}/disabled/skills/{}", item.slug));
                let surface = if item.enabled { active } else { disabled };
                ensure_pristine(&surface, &item.files, &item)?;
                let trash = tmp_dir.join(format!("trash-skill-{seq}"));
                fs::rename(&surface, &trash).map_err(|e| InstallError::new("io_error", format!("Cannot move skill folder: {e}")))?;
                undo.push(Undo::RenameBack { from: trash, to: surface });
            }
            "mcp_server" => {
                let doc = load_config(&root)?;
                check_config_current(&doc, &item)?;
                let binding = item.config.as_ref().ok_or_else(|| InstallError::new("config_invalid", "Missing config binding."))?;
                let mut root_obj = doc.root.clone();
                let mut remove_outer = false;
                if let Some(mcp) = root_obj.get_mut("mcp").and_then(Value::as_object_mut) {
                    if let Some(servers) = mcp.get_mut("servers").and_then(Value::as_object_mut) {
                        servers.remove(&binding.key);
                        if servers.is_empty() && binding.created_inner {
                            mcp.remove("servers");
                        }
                    }
                    if mcp.is_empty() && binding.created_outer {
                        remove_outer = true;
                    }
                }
                if remove_outer {
                    root_obj.remove("mcp");
                }
                let next = ConfigDoc { path: doc.path.clone(), existed: doc.existed, original: doc.original.clone(), root: root_obj };
                write_config(&root, &next, seq)?;
                undo.push(config_undo(&doc));
            }
            "opencode_plugin" => {
                let doc = load_config(&root)?;
                check_config_current(&doc, &item)?;
                let binding = item.config.as_ref().ok_or_else(|| InstallError::new("config_invalid", "Missing config binding."))?;
                let mut root_obj = doc.root.clone();
                let mut remove_outer = false;
                if let Some(Value::Array(items)) = root_obj.get_mut("plugins") {
                    items.retain(|value| value.as_str() != Some(binding.key.as_str()));
                    remove_outer = items.is_empty() && binding.created_outer;
                }
                if remove_outer {
                    root_obj.remove("plugins");
                }
                let next = ConfigDoc { path: doc.path.clone(), existed: doc.existed, original: doc.original.clone(), root: root_obj };
                write_config(&root, &next, seq)?;
                undo.push(config_undo(&doc));
            }
            _ => return Err(InstallError::new("state_invalid", "Installed item has an unsupported kind.")),
        }
        let store_abs = root.join(&item.store_rel);
        if store_abs.exists() {
            let trash = tmp_dir.join(format!("trash-store-{seq}"));
            fs::rename(&store_abs, &trash).map_err(|e| InstallError::new("io_error", format!("Cannot stage store folder: {e}")))?;
            undo.push(Undo::RenameBack { from: trash, to: store_abs });
        }
        let mut next_state = state.clone();
        next_state.next_seq = seq;
        next_state.items.remove(idx);
        let state_file = state_path(&root);
        let previous_state = fs::read(&state_file).ok();
        write_state_atomic(&root, &next_state)?;
        match previous_state {
            Some(bytes) => undo.push(Undo::RestoreState { path: state_file, bytes }),
            None => undo.push(Undo::RemoveState(state_file)),
        }
        Ok(())
    })();
    match outcome {
        Ok(()) => {
            undo.clear();
            let _ = fs::remove_dir_all(&tmp_dir);
            Ok(())
        }
        Err(error) => {
            rollback(undo);
            let _ = fs::remove_dir_all(&tmp_dir);
            Err(error)
        }
    }
}

fn is_newer(latest: &str, installed: &str) -> bool {
    match (semver_tuple(latest), semver_tuple(installed)) {
        (Some(new), Some(old)) => new > old,
        _ => latest != installed,
    }
}

/// Checks the latest approved descriptor for every installed item (sequential, bounded to 64).
/// Returns per-item status; a failed descriptor check never hides installed items.
pub fn check_updates(transport: &dyn HttpTransport, scope: &WorkspaceScope, origin: &str, allow_loopback_http: bool, facts: &HostFacts<'_>, cancel: &CancelToken) -> Result<Vec<UpdateCheck>, InstallError> {
    let (root, workspace_binding, account_binding) = scope_bindings(scope)?;
    let state = load_state_at(&root, &workspace_binding, &account_binding)?;
    let client = ApiClient::new(origin, transport, allow_loopback_http).map_err(|e| InstallError::new("network", e.user_message()))?;
    let mut out = Vec::new();
    for item in state.items.iter().take(64) {
        if cancel.is_cancelled() {
            break;
        }
        let status = match client.descriptor(&item.listing_id, None, cancel) {
            Ok(fetched) => match fetched.descriptor.validate(facts, Some(&item.listing_id)) {
                Ok(()) if is_newer(&fetched.descriptor.version, &item.version) => UpdateStatus::Available {
                    latest_version: fetched.descriptor.version.clone(),
                    descriptor_sha256: fetched.raw_sha256,
                },
                Ok(()) => UpdateStatus::UpToDate { latest_version: fetched.descriptor.version },
                Err(message) => UpdateStatus::Failed(format!("Latest descriptor rejected: {message}")),
            },
            Err(error) => UpdateStatus::Failed(error.user_message()),
        };
        out.push(UpdateCheck { listing_id: item.listing_id.clone(), name: item.name.clone(), kind: item.kind.clone(), installed_version: item.version.clone(), status });
    }
    Ok(out)
}

/// Credential names declared by the descriptor that are currently unset. Values are never read or
/// stored; only presence of the environment variable is checked.
pub fn missing_credentials(item: &InstalledItem) -> Vec<String> {
    item.credentials.iter().filter(|credential| credential.required && std::env::var_os(&credential.name).is_none()).map(|credential| credential.name.clone()).collect()
}
