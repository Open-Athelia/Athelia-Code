//! App-owned, fail-closed state snapshots for the optional IEF plugins.
//!
//! The native desktop publishes two small regular files under `<app data>/ief/`:
//! - `trust/current.json`: the canonical workspace trust list from native desktop state.
//! - `memory-scope/current.json`: the authenticated host-derived account scope token, or `null`
//!   when no active account scope exists.
//!
//! The optional plugin processes cannot read desktop storage directly; they only read these
//! files. Env flags, client claims and workspace config are never trust/account identity. Every
//! write is a real-directory, regular-file, atomic replacement; any failure invalidates the
//! snapshot so consumers fail closed.

#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const TRUST_SNAPSHOT_SCHEMA: &str = "athelia.ief.optional.trust.v1";
const TRUST_SNAPSHOT_DIR: &str = "trust";
const MEMORY_SCOPE_SCHEMA: &str = "athelia.ief.optional.memory-scope.v1";
const MEMORY_SCOPE_DIR: &str = "memory-scope";
const REVERSIBLE_CONSENT_SCHEMA: &str = "athelia.ief.optional.reversible-consent.v1";
const REVERSIBLE_CONSENT_DIR: &str = "reversible";
const SNAPSHOT_FILE: &str = "current.json";
const MAX_TRUSTED_ROOTS: usize = 512;
const MAX_TRUST_PATH_BYTES: usize = 4096;
const MAX_SNAPSHOT_BYTES: usize = 1024 * 1024;
static MEMORY_SCOPE_GENERATION: AtomicU64 = AtomicU64::new(0);

/// A real directory, never a symlink or Windows junction/reparse point.
pub(crate) fn real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_dir() && !net_trust::sidecar::is_reparse_or_symlink(path))
}

/// Creates one app-owned directory level and verifies it is a real directory.
pub(crate) fn ensure_real_dir(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(_) => real_dir(path),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => match fs::create_dir(path) {
            Ok(()) => real_dir(path),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => real_dir(path),
            Err(_) => false,
        },
        Err(_) => false,
    }
}

/// Valid opaque account scope token accepted by `memory.js` (8-128 ASCII chars).
pub(crate) fn valid_memory_scope(value: &str) -> bool {
    (8..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn snapshot_dir(dir_name: &str) -> Result<PathBuf, String> {
    let data = crate::dirs::data().ok_or_else(|| "app data directory unavailable".to_owned())?;
    let ief = data.join("ief");
    let dir = ief.join(dir_name);
    // At startup the scratch root's `data` parent may not exist yet; create the app data root
    // (and any missing parent) before the strict real-directory checks below.
    let data_ready = real_dir(&data) || (fs::create_dir_all(&data).is_ok() && real_dir(&data));
    if !data_ready || !ensure_real_dir(&ief) || !ensure_real_dir(&dir) {
        return Err("snapshot directory unavailable".to_owned());
    }
    Ok(dir)
}

fn invalidate_regular(dir: &Path, name: &str) {
    if !real_dir(dir) {
        return;
    }
    let target = dir.join(name);
    if fs::symlink_metadata(&target)
        .is_ok_and(|meta| meta.is_file() && !net_trust::sidecar::is_reparse_or_symlink(&target))
    {
        let _ = fs::remove_file(&target);
    }
}

/// Atomically replaces `dir/name` with `bytes` after verifying real ancestors and a regular
/// target. Returns `false` and leaves no stale regular target on any failure.
fn write_regular(dir: &Path, name: &str, bytes: &[u8]) -> bool {
    let Some(root) = dir.parent() else {
        return false;
    };
    if !real_dir(root) || !real_dir(dir) {
        return false;
    }
    let target = dir.join(name);
    if fs::symlink_metadata(&target)
        .is_ok_and(|meta| !meta.is_file() || net_trust::sidecar::is_reparse_or_symlink(&target))
    {
        return false;
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(".{name}.{}.{stamp}.tmp", std::process::id()));
    let written = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .ok()?;
        file.write_all(bytes).ok()?;
        file.sync_all().ok()?;
        fs::rename(&tmp, &target).ok()?;
        Some(())
    })();
    if written.is_none() {
        let _ = fs::remove_file(&tmp);
        invalidate_regular(dir, name);
        return false;
    }
    true
}

fn write_snapshot(dir_name: &str, text: &str) -> Result<(), String> {
    let dir = snapshot_dir(dir_name)?;
    if text.len() > MAX_SNAPSHOT_BYTES {
        invalidate_regular(&dir, SNAPSHOT_FILE);
        return Err("snapshot is too large".to_owned());
    }
    if write_regular(&dir, SNAPSHOT_FILE, text.as_bytes()) {
        Ok(())
    } else {
        Err("snapshot publish failed".to_owned())
    }
}

/// Publishes the native workspace trust list into the app-owned snapshot read by the optional
/// plugin. The path derives from app data (never env/workspace config); malformed/oversized input
/// fails closed and any write failure invalidates the stale snapshot.
pub(crate) fn publish_trust_snapshot(trusted: &[String]) -> Result<(), String> {
    let mut roots = std::collections::BTreeSet::new();
    for raw in trusted {
        if raw.is_empty()
            || raw.len() > MAX_TRUST_PATH_BYTES
            || raw.contains('\0')
            || !Path::new(raw).is_absolute()
        {
            continue;
        }
        roots.insert(raw.clone());
        if roots.len() > MAX_TRUSTED_ROOTS {
            if let Ok(dir) = snapshot_dir(TRUST_SNAPSHOT_DIR) {
                invalidate_regular(&dir, SNAPSHOT_FILE);
            }
            return Err("trust snapshot has too many roots".to_owned());
        }
    }
    let body = serde_json::json!({
        "schema": TRUST_SNAPSHOT_SCHEMA,
        "trusted": roots.into_iter().collect::<Vec<_>>(),
    });
    let text = serde_json::to_string(&body)
        .map_err(|_| "trust snapshot serialization failed".to_owned())?;
    write_snapshot(TRUST_SNAPSHOT_DIR, &text)
}

/// Unique change marker for each memory-scope publication so consumers fail closed even when a
/// revocation and re-grant of the same account would otherwise produce the same deterministic scope.
fn snapshot_generation() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = MEMORY_SCOPE_GENERATION.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:032x}{:08x}{seq:016x}", std::process::id())
}

/// Publishes the host-derived account scope (or an explicit `null` clearing it) into the
/// app-owned snapshot read by the memory plugin. Invalid tokens are treated as absent.
pub(crate) fn publish_memory_scope_snapshot(scope: Option<&str>) -> Result<(), String> {
    let scope = scope.filter(|value| valid_memory_scope(value));
    let body = serde_json::json!({
        "schema": MEMORY_SCOPE_SCHEMA,
        "scope": scope,
        "generation": snapshot_generation(),
    });
    let text = serde_json::to_string(&body)
        .map_err(|_| "memory scope snapshot serialization failed".to_owned())?;
    write_snapshot(MEMORY_SCOPE_DIR, &text)
}

fn valid_snapshot_generation(value: &str) -> bool {
    (1..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Strict fresh read of the app-owned reversible-context consent snapshot. Missing, altered,
/// linked or malformed state is always off.
pub(crate) fn reversible_consent_enabled() -> bool {
    let Some(data) = crate::dirs::data() else {
        return false;
    };
    let ief = data.join("ief");
    let dir = ief.join(REVERSIBLE_CONSENT_DIR);
    if !real_dir(&data) || !real_dir(&ief) || !real_dir(&dir) {
        return false;
    }
    let target = dir.join(SNAPSHOT_FILE);
    let Ok(meta) = fs::symlink_metadata(&target) else {
        return false;
    };
    if !meta.is_file()
        || net_trust::sidecar::is_reparse_or_symlink(&target)
        || meta.len() == 0
        || meta.len() > 4096
    {
        return false;
    }
    let Ok(bytes) = fs::read(&target) else {
        return false;
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    let Some(object) = value.as_object() else {
        return false;
    };
    object.len() == 3
        && object.get("schema").and_then(serde_json::Value::as_str) == Some(REVERSIBLE_CONSENT_SCHEMA)
        && object.get("enabled").and_then(serde_json::Value::as_bool) == Some(true)
        && object
            .get("generation")
            .and_then(serde_json::Value::as_str)
            .is_some_and(valid_snapshot_generation)
}

/// Publishes the host-owned reversible-context consent state read by the loader and bundled
/// optional plugin. A false state is explicit revocation; the plugin re-checks it on every hook.
pub(crate) fn publish_reversible_consent(enabled: bool) -> Result<(), String> {
    let body = serde_json::json!({
        "schema": REVERSIBLE_CONSENT_SCHEMA,
        "enabled": enabled,
        "generation": snapshot_generation(),
    });
    let text = serde_json::to_string(&body)
        .map_err(|_| "reversible consent snapshot serialization failed".to_owned())?;
    write_snapshot(REVERSIBLE_CONSENT_DIR, &text)
}
