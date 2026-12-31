//! Workspace-scoped genuine installation engine for marketplace entries.
//!
//! All mutations stay inside the authorized active workspace: verified content is extracted to
//! `.athelia/marketplace/store/`, skills are materialized under `.opencode/skills/<slug>/`, and
//! MCP/plugin registrations are merged into the workspace `opencode.json` (`mcp.servers.<key>` /
//! `plugins` native shapes) while preserving every unowned key. Every operation validates the
//! pinned descriptor + artifact first, records an undo stack, writes state last, and rolls back on
//! any failure. User-modified files/config entries are detected and preserved (operations refuse
//! instead of deleting or overwriting them).

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::api::FetchedDescriptor;
use super::archive::{self, ExtractedFile};
use super::descriptor::{CredentialDecl, HostFacts, InstallDecl, InstallDescriptor, sha256_hex};
use super::model::InstallKind;

pub const STATE_SCHEMA: &str = "athelia.marketplace.installed.v1";
pub const STATE_DIR: &str = ".athelia/marketplace";
const CONFIG_FILE: &str = "opencode.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceScope {
    /// Canonical workspace root supplied by the authorized host (never a catalog/feed path).
    pub root: String,
    /// Opaque account binding supplied by the host only while signed in and writable.
    pub account_scope: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallError {
    pub code: &'static str,
    pub message: String,
}

impl InstallError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    pub fn line(&self) -> String {
        format!("{} [{}]", self.message, self.code)
    }
}

#[derive(Clone, Debug)]
pub struct ListingRef {
    pub id: String,
    pub kind: InstallKind,
    pub compatibility: String,
    pub portable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecordedFile {
    /// Path relative to the managed content root (active/disabled skill dir or store dir).
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConfigBinding {
    pub file: String,
    /// `mcp` (`mcp.servers.<key>`) or `plugins` (array entry equal to `key`).
    pub section: String,
    pub key: String,
    /// Enabled-state value written into the section (MCP object with `enabled:true`, or plugin path).
    pub target: Value,
    /// Whether this install created the section container (`mcp` / `plugins`).
    #[serde(default)]
    pub created_outer: bool,
    /// Whether this install created the nested `mcp.servers` container.
    #[serde(default)]
    pub created_inner: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledItem {
    pub listing_id: String,
    pub kind: String,
    pub name: String,
    pub version: String,
    pub descriptor_sha256: String,
    pub artifact_sha256: String,
    pub source_url: String,
    pub slug: String,
    pub enabled: bool,
    pub store_rel: String,
    pub files: Vec<RecordedFile>,
    pub config: Option<ConfigBinding>,
    pub capabilities: Vec<String>,
    pub credentials: Vec<CredentialDecl>,
    pub seq: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledState {
    pub schema: String,
    pub account_binding: String,
    pub workspace_binding: String,
    #[serde(default)]
    pub items: Vec<InstalledItem>,
    #[serde(default)]
    pub next_seq: u64,
}

#[derive(Clone, Debug)]
pub enum UpdateStatus {
    Available { latest_version: String, descriptor_sha256: String },
    UpToDate { latest_version: String },
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct UpdateCheck {
    pub listing_id: String,
    pub name: String,
    pub kind: String,
    pub installed_version: String,
    pub status: UpdateStatus,
}

pub(super) enum Undo {
    RemovePath(PathBuf),
    RenameBack { from: PathBuf, to: PathBuf },
    RestoreConfig { path: PathBuf, bytes: Vec<u8> },
    RemoveFile(PathBuf),
    RestoreState { path: PathBuf, bytes: Vec<u8> },
    RemoveState(PathBuf),
}

impl Undo {
    fn run(self) {
        match self {
            Self::RemovePath(path) => {
                if path.is_dir() {
                    let _ = fs::remove_dir_all(path);
                } else {
                    let _ = fs::remove_file(path);
                }
            }
            Self::RenameBack { from, to } => {
                let _ = fs::rename(from, to);
            }
            Self::RestoreConfig { path, bytes } | Self::RestoreState { path, bytes } => {
                let _ = fs::write(path, bytes);
            }
            Self::RemoveFile(path) | Self::RemoveState(path) => {
                let _ = fs::remove_file(path);
            }
        }
    }
}

pub(super) fn rollback(undo: Vec<Undo>) {
    for action in undo.into_iter().rev() {
        action.run();
    }
}

pub(super) fn state_dir(root: &Path) -> PathBuf {
    root.join(STATE_DIR)
}

pub(super) fn state_path(root: &Path) -> PathBuf {
    state_dir(root).join("state.json")
}

fn state_backup_path(root: &Path) -> PathBuf {
    state_dir(root).join("state.json.bak")
}

fn config_path(root: &Path) -> PathBuf {
    root.join(CONFIG_FILE)
}

fn display_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub(super) fn simplify_canonical(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path
}

pub(super) fn scope_bindings(scope: &WorkspaceScope) -> Result<(PathBuf, String, String), InstallError> {
    if scope.account_scope.trim().is_empty() {
        return Err(InstallError::new("account_required", "Sign in to an authorized Athelia account before installing marketplace entries."));
    }
    let raw = scope.root.trim();
    if raw.is_empty() {
        return Err(InstallError::new("workspace_unavailable", "Open a local workspace before installing marketplace entries."));
    }
    let root = simplify_canonical(fs::canonicalize(raw).map_err(|_| InstallError::new("workspace_unavailable", "The active workspace folder is not available on this device."))?);
    if !root.is_dir() {
        return Err(InstallError::new("workspace_unavailable", "The active workspace path is not a folder."));
    }
    let workspace_binding = sha256_hex(display_path(&root).as_bytes())[..16].to_owned();
    let account_binding = sha256_hex(scope.account_scope.trim().as_bytes())[..16].to_owned();
    Ok((root, workspace_binding, account_binding))
}

pub(super) fn load_state_at(root: &Path, workspace_binding: &str, account_binding: &str) -> Result<InstalledState, InstallError> {
    let empty = InstalledState {
        schema: STATE_SCHEMA.to_owned(),
        account_binding: account_binding.to_owned(),
        workspace_binding: workspace_binding.to_owned(),
        items: Vec::new(),
        next_seq: 0,
    };
    let path = state_path(root);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(_) => return Ok(empty),
    };
    let parsed = serde_json::from_slice::<InstalledState>(&bytes).map_err(|_| InstallError::new("state_invalid", "Installed marketplace state is unreadable; refusing to guess."))?;
    if parsed.schema != STATE_SCHEMA {
        return Err(InstallError::new("state_invalid", "Installed marketplace state has an unsupported schema."));
    }
    if parsed.workspace_binding != workspace_binding || parsed.account_binding != account_binding {
        return Err(InstallError::new("scope_mismatch", "Installed marketplace state belongs to a different account or workspace."));
    }
    Ok(parsed)
}

/// Loads installed state for the current account/workspace. A missing state file is an empty set;
/// a state written for another account or workspace fails closed (`scope_mismatch`).
pub fn load(scope: &WorkspaceScope) -> Result<InstalledState, InstallError> {
    let (root, workspace_binding, account_binding) = scope_bindings(scope)?;
    load_state_at(&root, &workspace_binding, &account_binding)
}

/// Best-effort crash recovery: drops staging/temp content and restores `state.json` from its
/// previous backup when the main file is corrupt.
pub(super) fn recover(root: &Path) {
    let dir = state_dir(root);
    let _ = fs::remove_dir_all(dir.join("tmp"));
    let main = state_path(root);
    let bak = state_backup_path(root);
    let main_ok = fs::read(&main).ok().and_then(|bytes| serde_json::from_slice::<InstalledState>(&bytes).ok()).is_some();
    if !main_ok {
        if let Ok(bytes) = fs::read(&bak) {
            if serde_json::from_slice::<InstalledState>(&bytes).is_ok() {
                let _ = fs::write(&main, bytes);
            }
        }
    }
}

pub(super) fn write_state_atomic(root: &Path, state: &InstalledState) -> Result<(), InstallError> {
    let dir = state_dir(root);
    fs::create_dir_all(&dir).map_err(|e| InstallError::new("io_error", format!("Cannot create marketplace state folder: {e}")))?;
    let bytes = serde_json::to_vec_pretty(state).map_err(|e| InstallError::new("state_invalid", format!("Cannot encode marketplace state: {e}")))?;
    let main = state_path(root);
    if main.is_file() {
        let _ = fs::copy(&main, state_backup_path(root));
    }
    let tmp = dir.join("state.json.tmp");
    fs::write(&tmp, &bytes).map_err(|e| InstallError::new("io_error", format!("Cannot write marketplace state: {e}")))?;
    replace_file(&tmp, &main).map_err(|e| InstallError::new("io_error", format!("Cannot commit marketplace state: {e}")))
}

fn replace_file(tmp: &Path, target: &Path) -> std::io::Result<()> {
    if target.exists() {
        fs::remove_file(target)?;
    }
    fs::rename(tmp, target)
}

fn runtime_executable(name: &str) -> Option<PathBuf> {
    if name != "node" {
        return None;
    }
    let exe = if cfg!(windows) { "node.exe" } else { "node" };
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn runtime_missing(runtime: &str) -> InstallError {
    InstallError::new("runtime_missing", format!("The `{runtime}` runtime required by this descriptor is not available on this device."))
}

pub(super) fn expected_config_value(item: &InstalledItem, enabled: bool) -> Value {
    match item.kind.as_str() {
        "mcp_server" => {
            let mut value = item.config.as_ref().map(|binding| binding.target.clone()).unwrap_or(Value::Null);
            if let Some(object) = value.as_object_mut() {
                if enabled {
                    object.remove("disabled");
                } else {
                    object.insert("disabled".to_owned(), Value::Bool(true));
                }
            }
            value
        }
        "opencode_plugin" => {
            if enabled {
                item.config.as_ref().map(|binding| binding.target.clone()).unwrap_or(Value::Null)
            } else {
                Value::Null
            }
        }
        _ => Value::Null,
    }
}

pub(super) struct ConfigDoc {
    pub(super) path: PathBuf,
    pub(super) existed: bool,
    pub(super) original: Vec<u8>,
    pub(super) root: Map<String, Value>,
}

pub(super) fn load_config(root: &Path) -> Result<ConfigDoc, InstallError> {
    let path = config_path(root);
    match fs::read(&path) {
        Ok(bytes) => {
            let value: Value = serde_json::from_slice(&bytes).map_err(|_| {
                InstallError::new("config_invalid", "The workspace opencode.json is not strict JSON (it may contain comments); edit it manually or remove the conflicting file before installing.")
            })?;
            let object = value.as_object().cloned().ok_or_else(|| InstallError::new("config_invalid", "The workspace opencode.json must contain a JSON object."))?;
            Ok(ConfigDoc { path, existed: true, original: bytes, root: object })
        }
        Err(_) => Ok(ConfigDoc { path, existed: false, original: Vec::new(), root: Map::new() }),
    }
}

pub(super) fn write_config(root: &Path, doc: &ConfigDoc, seq: u64) -> Result<(), InstallError> {
    let mut bytes = serde_json::to_vec_pretty(&Value::Object(doc.root.clone())).map_err(|e| InstallError::new("config_invalid", format!("Cannot encode opencode.json: {e}")))?;
    bytes.push(b'\n');
    if doc.existed {
        let backup_dir = state_dir(root).join("backup");
        let _ = fs::create_dir_all(&backup_dir);
        let _ = fs::write(backup_dir.join(format!("opencode.json.{seq}.bak")), &doc.original);
    }
    let tmp = doc.path.with_file_name("opencode.json.athelia-tmp");
    fs::write(&tmp, &bytes).map_err(|e| InstallError::new("io_error", format!("Cannot write workspace config: {e}")))?;
    replace_file(&tmp, &doc.path).map_err(|e| InstallError::new("io_error", format!("Cannot commit workspace config: {e}")))
}

pub(super) fn config_undo(doc: &ConfigDoc) -> Undo {
    if doc.existed {
        Undo::RestoreConfig { path: doc.path.clone(), bytes: doc.original.clone() }
    } else {
        Undo::RemoveFile(doc.path.clone())
    }
}

/// Verifies every recorded file under `base` exists with the recorded hash and that no extra file
/// or symlink is present. Returns `user_modified` when anything differs (edits are preserved).
pub(super) fn ensure_pristine(base: &Path, files: &[RecordedFile], item: &InstalledItem) -> Result<(), InstallError> {
    if !base.is_dir() {
        return Err(InstallError::new("user_modified", format!("{} files are missing from {}, so the operation was refused to preserve your files.", item.name, display_path(base))));
    }
    let actual = archive::collect_files(base).map_err(|e| InstallError::new("user_modified", format!("Cannot inspect managed files for {}: {e}", item.name)))?;
    let mut expected: Vec<&RecordedFile> = files.iter().collect();
    expected.sort_by(|a, b| a.path.cmp(&b.path));
    if actual.len() != expected.len() {
        return Err(InstallError::new("user_modified", format!("{} has extra or missing files; nothing was overwritten or deleted to preserve your edits.", item.name)));
    }
    for (seen, want) in actual.iter().zip(expected.iter()) {
        if seen.path != want.path || seen.sha256 != want.sha256 || seen.size != want.size {
            return Err(InstallError::new("user_modified", format!("{} was modified locally ({}); nothing was overwritten or deleted to preserve your edits.", item.name, want.path)));
        }
    }
    Ok(())
}

fn copy_tree(src: &Path, dst: &Path) -> Result<(), InstallError> {
    let files = archive::collect_files(src).map_err(|e| InstallError::new("io_error", format!("Cannot read staged files: {e}")))?;
    fs::create_dir_all(dst).map_err(|e| InstallError::new("io_error", format!("Cannot create target folder: {e}")))?;
    for file in files {
        let from = src.join(&file.path);
        let to = dst.join(&file.path);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|e| InstallError::new("io_error", format!("Cannot create target folder: {e}")))?;
        }
        fs::copy(&from, &to).map_err(|e| InstallError::new("io_error", format!("Cannot materialize {}: {e}", file.path)))?;
    }
    Ok(())
}

fn managed_slug(descriptor: &InstallDescriptor, listing_id: &str) -> String {
    if let InstallDecl::Skill { slug } = &descriptor.install {
        return slug.clone();
    }
    let tail = listing_id.rsplit([':', '/']).next().unwrap_or("entry");
    let mut base = String::new();
    for ch in tail.chars() {
        if base.len() >= 24 {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            base.push(ch.to_ascii_lowercase());
        } else if !base.ends_with('-') && !base.is_empty() {
            base.push('-');
        }
    }
    let base = base.trim_matches('-');
    let hash = sha256_hex(listing_id.as_bytes());
    if base.is_empty() {
        format!("athelia-{}", &hash[..8])
    } else {
        format!("athelia-{base}-{}", &hash[..8])
    }
}

fn mcp_entry<'a>(doc: &'a ConfigDoc, key: &str) -> Option<&'a Value> {
    doc.root.get("mcp")?.as_object()?.get("servers")?.as_object()?.get(key)
}

fn plugin_count(doc: &ConfigDoc, target: &str) -> Result<usize, InstallError> {
    match doc.root.get("plugins") {
        Some(Value::Array(items)) => Ok(items.iter().filter(|value| value.as_str() == Some(target)).count()),
        Some(_) => Err(InstallError::new("config_invalid", "The workspace opencode.json `plugins` value is not an array.")),
        None => Ok(0),
    }
}

pub(super) fn check_config_current(doc: &ConfigDoc, item: &InstalledItem) -> Result<(), InstallError> {
    let binding = item.config.as_ref().ok_or_else(|| InstallError::new("config_mismatch", "Installed record has no config binding."))?;
    match binding.section.as_str() {
        "mcp" => {
            let current = mcp_entry(doc, &binding.key).cloned().unwrap_or(Value::Null);
            if current != expected_config_value(item, item.enabled) {
                return Err(InstallError::new("config_modified", format!("The workspace opencode.json mcp entry for {} was changed; nothing was overwritten or removed to preserve your edit.", item.name)));
            }
            Ok(())
        }
        "plugins" => {
            let target = binding.key.as_str();
            let count = plugin_count(doc, target)?;
            if count != usize::from(item.enabled) {
                return Err(InstallError::new("config_modified", format!("The workspace opencode.json plugins list was changed for {}; nothing was overwritten or removed to preserve your edit.", item.name)));
            }
            Ok(())
        }
        _ => Err(InstallError::new("config_invalid", "Installed record has an unsupported config section.")),
    }
}

/// Prepares the enabled-state config target for a new/updated install.
fn prepare_config(root: &Path, listing: &ListingRef, descriptor: &InstallDescriptor, slug: &str, store_abs: &Path, existing: Option<&InstalledItem>) -> Result<ConfigBinding, InstallError> {
    if listing.kind == InstallKind::Skill {
        return Ok(ConfigBinding { file: String::new(), section: "skill".to_owned(), key: slug.to_owned(), target: Value::Null, created_outer: false, created_inner: false });
    }
    let entry = descriptor.install.entry().ok_or_else(|| InstallError::new("descriptor_rejected", "Descriptor has no entry file."))?;
    let entry_abs = store_abs.join(entry);
    match listing.kind {
        InstallKind::McpServer => {
            let runtime = descriptor.requires_runtime().ok_or_else(|| InstallError::new("descriptor_rejected", "MCP descriptor has no runtime."))?;
            let node = runtime_executable(runtime).ok_or_else(|| runtime_missing(runtime))?;
            let mut env = Map::new();
            for credential in &descriptor.credentials {
                env.insert(credential.name.clone(), Value::String(format!("{{env:{}}}", credential.name)));
            }
            let mut object = Map::new();
            object.insert("type".to_owned(), Value::String("local".to_owned()));
            object.insert("command".to_owned(), json!([display_path(&node), display_path(&entry_abs)]));
            if !env.is_empty() {
                object.insert("environment".to_owned(), Value::Object(env));
            }
            let key = format!("athelia-marketplace-{slug}");
            let doc = load_config(root)?;
            if let Some(item) = existing {
                check_config_current(&doc, item)?;
            } else {
                match doc.root.get("mcp") {
                    Some(Value::Object(mcp)) => match mcp.get("servers") {
                        Some(Value::Object(servers)) => {
                            if servers.contains_key(&key) {
                                return Err(InstallError::new("config_conflict", format!("opencode.json already contains mcp.servers.{key}; refusing to overwrite user configuration.")));
                            }
                        }
                        Some(_) => return Err(InstallError::new("config_invalid", "The workspace opencode.json `mcp.servers` value is not an object.")),
                        None => {}
                    },
                    Some(_) => return Err(InstallError::new("config_invalid", "The workspace opencode.json `mcp` value is not an object.")),
                    None => {}
                }
            }
            Ok(ConfigBinding { file: CONFIG_FILE.to_owned(), section: "mcp".to_owned(), key, target: Value::Object(object), created_outer: false, created_inner: false })
        }
        InstallKind::OpenCodePlugin => {
            let target = Value::String(display_path(store_abs));
            let key = target.as_str().unwrap_or("").to_owned();
            let doc = load_config(root)?;
            if let Some(item) = existing {
                check_config_current(&doc, item)?;
            } else if plugin_count(&doc, &key)? > 0 {
                return Err(InstallError::new("config_conflict", "opencode.json already lists this plugin path; refusing to duplicate user configuration."));
            }
            Ok(ConfigBinding { file: CONFIG_FILE.to_owned(), section: "plugins".to_owned(), key, target, created_outer: false, created_inner: false })
        }
        InstallKind::Skill => Ok(ConfigBinding { file: String::new(), section: "skill".to_owned(), key: slug.to_owned(), target: Value::Null, created_outer: false, created_inner: false }),
    }
}

pub struct InstallApproval<'a> {
    pub scope: &'a WorkspaceScope,
    pub listing: &'a ListingRef,
    pub expected_descriptor_sha256: &'a str,
    pub fetched: &'a FetchedDescriptor,
    pub artifact: &'a [u8],
    pub facts: &'a HostFacts<'a>,
    pub allow_replace: bool,
    pub expected_from_version: Option<&'a str>,
}

/// Installs or updates one entry after explicit approval pinned to `expected_descriptor_sha256`.
pub fn install(approval: InstallApproval<'_>) -> Result<InstalledItem, InstallError> {
    let InstallApproval { scope, listing, expected_descriptor_sha256, fetched, artifact, facts, allow_replace, expected_from_version } = approval;
    let descriptor = &fetched.descriptor;
    let (root, workspace_binding, account_binding) = scope_bindings(scope)?;
    if !listing.portable || listing.compatibility != listing.kind.compatibility() {
        return Err(InstallError::new("unsupported_listing", "This catalog entry is not a supported portable entry and cannot be installed."));
    }
    if !fetched.raw_sha256.eq_ignore_ascii_case(expected_descriptor_sha256) {
        return Err(InstallError::new("descriptor_changed", "The install descriptor changed after approval; review it again before installing."));
    }
    descriptor.validate(facts, Some(&listing.id)).map_err(|message| InstallError::new("descriptor_rejected", message))?;
    if InstallKind::parse(&descriptor.kind) != Some(listing.kind) || descriptor.install.kind() != listing.kind {
        return Err(InstallError::new("unsupported_listing", "The descriptor kind does not match the catalog entry type."));
    }
    if let Some(runtime) = descriptor.requires_runtime() {
        if runtime_executable(runtime).is_none() {
            return Err(runtime_missing(runtime));
        }
    }
    for dependency in descriptor.dependencies.iter().filter(|dep| dep.kind == "runtime") {
        if runtime_executable(&dependency.name).is_none() {
            return Err(runtime_missing(&dependency.name));
        }
    }
    if artifact.len() as u64 != descriptor.source.size || sha256_hex(artifact) != descriptor.source.sha256 {
        return Err(InstallError::new("integrity_mismatch", "The downloaded artifact does not match the descriptor size/sha256; nothing was extracted."));
    }
    recover(&root);
    let state = load_state_at(&root, &workspace_binding, &account_binding)?;
    let existing_idx = state.items.iter().position(|item| item.listing_id == listing.id);
    let existing = existing_idx.map(|idx| state.items[idx].clone());
    if let Some(item) = &existing {
        if !allow_replace {
            return Err(InstallError::new("already_installed", format!("{} is already installed at version {}.", item.name, item.version)));
        }
        if expected_from_version != Some(item.version.as_str()) {
            return Err(InstallError::new("conflict", "The installed version changed after the update review; review again."));
        }
    } else if allow_replace {
        return Err(InstallError::new("not_installed", "The entry is not installed; nothing to update."));
    }
    let seq = state.next_seq.saturating_add(1);
    let slug = managed_slug(descriptor, &listing.id);
    if let Some(item) = &existing {
        if item.slug != slug {
            return Err(InstallError::new("conflict", "The update changes the managed slug; uninstall the previous version first."));
        }
    }
    let desired_enabled = existing.as_ref().map(|item| item.enabled).unwrap_or(true);
    let store_rel = format!("{STATE_DIR}/store/{slug}/{}-{seq}", descriptor.version);
    let store_abs = root.join(&store_rel);
    let tmp_dir = state_dir(&root).join("tmp");
    fs::create_dir_all(&tmp_dir).map_err(|e| InstallError::new("io_error", format!("Cannot create staging folder: {e}")))?;
    let staging = tmp_dir.join(format!("stage-{seq}-{}", &fetched.raw_sha256[..8]));
    if staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    let extracted: Vec<ExtractedFile> = match archive::extract_tar_gz(artifact, &descriptor.source.strip_prefix, &staging) {
        Ok(archive) => archive.files,
        Err(message) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(InstallError::new("archive_rejected", message));
        }
    };
    let cleanup_stage = |path: &Path| {
        let _ = fs::remove_dir_all(path);
    };
    let license_path = staging.join(&descriptor.license.file);
    match fs::read(&license_path) {
        Ok(bytes) if sha256_hex(&bytes) == descriptor.license.sha256 => {}
        Ok(_) => {
            cleanup_stage(&staging);
            return Err(InstallError::new("license_mismatch", "The bundled license file does not match the descriptor's verified license sha256."));
        }
        Err(_) => {
            cleanup_stage(&staging);
            return Err(InstallError::new("license_missing", "The archive does not contain the declared license file."));
        }
    }
    for dependency in descriptor.dependencies.iter().filter(|dep| dep.kind == "bundled") {
        let path = staging.join(dependency.path.as_deref().unwrap_or(""));
        match fs::read(&path) {
            Ok(bytes) if sha256_hex(&bytes) == dependency.sha256.as_deref().unwrap_or("") => {}
            _ => {
                cleanup_stage(&staging);
                return Err(InstallError::new("dependency_missing", format!("Bundled dependency `{}` is missing or does not match its declared sha256.", dependency.name)));
            }
        }
    }
    if let Some(entry) = descriptor.install.entry() {
        if !staging.join(entry).is_file() {
            cleanup_stage(&staging);
            return Err(InstallError::new("descriptor_rejected", "The archive does not contain the declared entry file."));
        }
    }
    if matches!(descriptor.install, InstallDecl::Skill { .. }) && !staging.join("SKILL.md").is_file() {
        cleanup_stage(&staging);
        return Err(InstallError::new("descriptor_rejected", "The skill archive does not contain SKILL.md at its root."));
    }
    let binding = match prepare_config(&root, listing, descriptor, &slug, &store_abs, existing.as_ref()) {
        Ok(binding) => binding,
        Err(error) => {
            cleanup_stage(&staging);
            return Err(error);
        }
    };
    let active_rel = format!(".opencode/skills/{slug}");
    let disabled_rel = format!("{STATE_DIR}/disabled/skills/{slug}");
    if listing.kind == InstallKind::Skill {
        let active_abs = root.join(&active_rel);
        let disabled_abs = root.join(&disabled_rel);
        if let Some(item) = &existing {
            let surface = if item.enabled { &active_abs } else { &disabled_abs };
            if let Err(error) = ensure_pristine(surface, &item.files, item) {
                cleanup_stage(&staging);
                return Err(error);
            }
        } else if active_abs.exists() || disabled_abs.exists() {
            cleanup_stage(&staging);
            return Err(InstallError::new("conflict", format!("A skill directory for `{slug}` already exists; refusing to overwrite user files.")));
        }
    }
    let files: Vec<RecordedFile> = extracted.into_iter().map(|file| RecordedFile { path: file.path, sha256: file.sha256, size: file.size }).collect();
    let mut undo: Vec<Undo> = Vec::new();
    let outcome = (|| -> Result<InstalledItem, InstallError> {
        if let Some(parent) = store_abs.parent() {
            fs::create_dir_all(parent).map_err(|e| InstallError::new("io_error", format!("Cannot create store folder: {e}")))?;
        }
        fs::rename(&staging, &store_abs).map_err(|e| InstallError::new("io_error", format!("Cannot move verified files into the store: {e}")))?;
        undo.push(Undo::RemovePath(store_abs.clone()));
        let mut binding = binding.clone();
        match listing.kind {
            InstallKind::Skill => {
                let surface = if desired_enabled { root.join(&active_rel) } else { root.join(&disabled_rel) };
                if existing.is_some() && surface.exists() {
                    let old_backup = tmp_dir.join(format!("old-skill-{seq}"));
                    fs::rename(&surface, &old_backup).map_err(|e| InstallError::new("io_error", format!("Cannot stage existing skill folder: {e}")))?;
                    undo.push(Undo::RenameBack { from: old_backup, to: surface.clone() });
                }
                undo.push(Undo::RemovePath(surface.clone()));
                copy_tree(&store_abs, &surface)?;
            }
            InstallKind::McpServer => {
                let doc = load_config(&root)?;
                if let Some(item) = &existing {
                    check_config_current(&doc, item)?;
                }
                let mut root_obj = doc.root.clone();
                let mut created_outer = existing.as_ref().and_then(|i| i.config.as_ref()).map(|b| b.created_outer).unwrap_or(false);
                let mut created_inner = existing.as_ref().and_then(|i| i.config.as_ref()).map(|b| b.created_inner).unwrap_or(false);
                if !root_obj.get("mcp").is_some_and(Value::is_object) {
                    if root_obj.contains_key("mcp") {
                        return Err(InstallError::new("config_invalid", "The workspace opencode.json `mcp` value is not an object."));
                    }
                    if existing.is_none() {
                        created_outer = true;
                    }
                    root_obj.insert("mcp".to_owned(), Value::Object(Map::new()));
                }
                let mcp = root_obj.get_mut("mcp").and_then(Value::as_object_mut).ok_or_else(|| InstallError::new("config_invalid", "The workspace opencode.json `mcp` value is not an object."))?;
                if !mcp.get("servers").is_some_and(Value::is_object) {
                    if mcp.contains_key("servers") {
                        return Err(InstallError::new("config_invalid", "The workspace opencode.json `mcp.servers` value is not an object."));
                    }
                    if existing.is_none() {
                        created_inner = true;
                    }
                    mcp.insert("servers".to_owned(), Value::Object(Map::new()));
                }
                let mut value = binding.target.clone();
                if !desired_enabled {
                    if let Some(object) = value.as_object_mut() {
                        object.insert("disabled".to_owned(), Value::Bool(true));
                    }
                }
                let servers = mcp.get_mut("servers").and_then(Value::as_object_mut).ok_or_else(|| InstallError::new("config_invalid", "The workspace opencode.json `mcp.servers` value is not an object."))?;
                let changed = servers.get(&binding.key) != Some(&value);
                if changed {
                    servers.insert(binding.key.clone(), value);
                    let next = ConfigDoc { path: doc.path.clone(), existed: doc.existed, original: doc.original.clone(), root: root_obj };
                    write_config(&root, &next, seq)?;
                    undo.push(config_undo(&doc));
                }
                binding.created_outer = created_outer;
                binding.created_inner = created_inner;
            }
            InstallKind::OpenCodePlugin => {
                let doc = load_config(&root)?;
                if let Some(item) = &existing {
                    check_config_current(&doc, item)?;
                }
                let mut root_obj = doc.root.clone();
                let mut created_outer = existing.as_ref().and_then(|i| i.config.as_ref()).map(|b| b.created_outer).unwrap_or(false);
                let mut changed = false;
                if let Some(old) = &existing {
                    if let Some(old_target) = old.config.as_ref().map(|b| b.key.as_str()) {
                        if let Some(Value::Array(items)) = root_obj.get_mut("plugins") {
                            let before = items.len();
                            items.retain(|value| value.as_str() != Some(old_target));
                            changed |= items.len() != before;
                        }
                    }
                }
                if desired_enabled {
                    if !root_obj.get("plugins").is_some_and(Value::is_array) {
                        if root_obj.contains_key("plugins") {
                            return Err(InstallError::new("config_invalid", "The workspace opencode.json `plugins` value is not an array."));
                        }
                        if existing.is_none() {
                            created_outer = true;
                        }
                        root_obj.insert("plugins".to_owned(), Value::Array(Vec::new()));
                    }
                    let items = root_obj.get_mut("plugins").and_then(Value::as_array_mut).ok_or_else(|| InstallError::new("config_invalid", "The workspace opencode.json `plugins` value is not an array."))?;
                    if !items.iter().any(|value| value.as_str() == Some(binding.key.as_str())) {
                        items.push(Value::String(binding.key.clone()));
                        changed = true;
                    }
                }
                if changed {
                    let next = ConfigDoc { path: doc.path.clone(), existed: doc.existed, original: doc.original.clone(), root: root_obj };
                    write_config(&root, &next, seq)?;
                    undo.push(config_undo(&doc));
                }
                binding.created_outer = created_outer;
                binding.created_inner = false;
            }
        }
        let item = InstalledItem {
            listing_id: listing.id.clone(),
            kind: listing.kind.id().to_owned(),
            name: descriptor.name.clone(),
            version: descriptor.version.clone(),
            descriptor_sha256: fetched.raw_sha256.clone(),
            artifact_sha256: descriptor.source.sha256.clone(),
            source_url: descriptor.source.url.clone(),
            slug: slug.clone(),
            enabled: desired_enabled,
            store_rel: store_rel.clone(),
            files,
            config: if listing.kind == InstallKind::Skill { None } else { Some(binding.clone()) },
            capabilities: descriptor.permissions.capabilities.clone(),
            credentials: descriptor.credentials.clone(),
            seq,
        };
        let mut next_state = state.clone();
        next_state.next_seq = seq;
        if let Some(idx) = existing_idx {
            next_state.items[idx] = item.clone();
        } else {
            next_state.items.push(item.clone());
        }
        let state_file = state_path(&root);
        let previous_state = fs::read(&state_file).ok();
        write_state_atomic(&root, &next_state)?;
        match previous_state {
            Some(bytes) => undo.push(Undo::RestoreState { path: state_file, bytes }),
            None => undo.push(Undo::RemoveState(state_file)),
        }
        Ok(item)
    })();
    match outcome {
        Ok(item) => {
            undo.clear();
            if let Some(old) = existing.as_ref() {
                if old.store_rel != item.store_rel {
                    let _ = fs::remove_dir_all(root.join(&old.store_rel));
                }
            }
            let _ = fs::remove_dir_all(&tmp_dir);
            Ok(item)
        }
        Err(error) => {
            rollback(undo);
            let _ = fs::remove_dir_all(&staging);
            let _ = fs::remove_dir_all(&tmp_dir);
            Err(error)
        }
    }
}

