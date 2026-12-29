//! Host-owned IEF server-plugin source and sidecar loader.
//!
//! The embedded `athelia-ief-records.js` + `athelia-ief-host.js` pair is copied into an
//! app-owned plugin directory (never a shared OpenCode config directory) and added to the sidecar's
//! `OPENCODE_CONFIG_CONTENT` `plugins` array. OpenCode 2.6.6 loads an absolute
//! plugin directory through `ConfigPluginSource.scan` and `PluginModule.load`
//! (`server`/`index` entrypoint), so the directory must contain `server.js`.
//!
//! The loader never replaces an existing `OPENCODE_CONFIG_CONTENT`: it parses it
//! and appends one string to `plugins`. If that document is not JSON, is not an
//! object, or has a non-array `plugins` value, it leaves the environment untouched
//! and the host suppresses receipts because provenance cannot be established.
//! It does not touch user config files, `OPENCODE_CONFIG`, `OPENCODE_CONFIG_DIR`,
//! project config, or any already-running service.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

// Static build-time composition: both app-owned assets are concatenated into the
// one `server.js` entry. Nothing is loaded from environment, config or workspace
// at runtime.
const HOST_PLUGIN_JS: &str = concat!(
    include_str!("../../../../assets/ief/athelia-ief-records.js"),
    "\n",
    include_str!("../../../../assets/ief/athelia-ief-host.js"),
);
const HOST_ENTRY: &str = "server.js";
const CONFIG_CONTENT: &str = "OPENCODE_CONFIG_CONTENT";
const MAX_PLUGIN_BYTES: u64 = 512 * 1024;

/// A real directory, never a symlink or Windows junction/reparse point.
fn real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_dir() && !net_trust::sidecar::is_reparse_or_symlink(path))
}

/// Creates one app-owned directory level and verifies it is a real directory.
fn ensure_real_dir(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(_) => real_dir(path),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(path).is_ok() && real_dir(path)
        }
        Err(_) => false,
    }
}

fn digest16() -> String {
    let digest = Sha256::digest(HOST_PLUGIN_JS.as_bytes());
    let mut out = String::with_capacity(16);
    for byte in digest.iter().take(8) {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// The app-owned plugin directory. Its name includes the embedded source digest so
/// an upgrade writes a new directory instead of rewriting a file in place.
pub(crate) fn plugin_dir() -> Option<PathBuf> {
    Some(
        crate::dirs::data()?
            .join("ief")
            .join("plugin")
            .join(format!("athelia-ief-host-{}", digest16())),
    )
}

fn entry_path(dir: &Path) -> PathBuf {
    dir.join(HOST_ENTRY)
}

fn read_entry(dir: &Path) -> Option<Vec<u8>> {
    let path = entry_path(dir);
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || net_trust::sidecar::is_reparse_or_symlink(&path) {
        return None;
    }
    if meta.len() > MAX_PLUGIN_BYTES {
        return None;
    }
    fs::read(path).ok()
}

/// Whether `dir` and its app-owned ancestors are real directories and the entry
/// still holds exactly the embedded source.
pub(crate) fn is_current(dir: &Path) -> bool {
    let Some(plugin) = dir.parent() else {
        return false;
    };
    let Some(ief) = plugin.parent() else {
        return false;
    };
    real_dir(ief)
        && real_dir(plugin)
        && real_dir(dir)
        && read_entry(dir).as_deref() == Some(HOST_PLUGIN_JS.as_bytes())
}

fn write_entry(dir: &Path) -> bool {
    if !real_dir(dir) {
        return false;
    }
    let path = entry_path(dir);
    if fs::symlink_metadata(&path).is_ok() {
        return false;
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!("{HOST_ENTRY}.{}.{stamp}.tmp", std::process::id()));
    let written = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .ok()?;
        file.write_all(HOST_PLUGIN_JS.as_bytes()).ok()?;
        file.sync_all().ok()?;
        fs::hard_link(&tmp, &path).ok()?;
        fs::remove_file(&tmp).ok()?;
        Some(())
    })();
    if written.is_none() {
        let _ = fs::remove_file(&tmp);
    }
    is_current(dir)
}

/// Installs the embedded plugin into its app-owned directory, without overwriting
/// an existing different file. Returns the directory only when it is current.
pub(crate) fn ensure_installed() -> Option<PathBuf> {
    let data = crate::dirs::data()?;
    let ief = data.join("ief");
    let plugin = ief.join("plugin");
    let dir = plugin.join(format!("athelia-ief-host-{}", digest16()));
    if is_current(&dir) {
        return Some(dir);
    }
    if !ensure_real_dir(&ief) || !ensure_real_dir(&plugin) || !ensure_real_dir(&dir) {
        return None;
    }
    write_entry(&dir).then_some(dir)
}

fn merge_plugin(env: &mut BTreeMap<String, String>, dir: &Path) -> bool {
    let target = dir.to_string_lossy().into_owned();
    let raw = env
        .get(CONFIG_CONTENT)
        .map(String::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("{}");
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return false;
    };
    let Some(object) = value.as_object_mut() else {
        return false;
    };
    match object.get_mut("plugins") {
        None => {
            object.insert(
                "plugins".to_owned(),
                serde_json::Value::Array(vec![serde_json::Value::String(target)]),
            );
        }
        Some(serde_json::Value::Array(items)) => {
            if !items
                .iter()
                .any(|item| item.as_str().is_some_and(|path| path == target))
            {
                items.push(serde_json::Value::String(target));
            }
        }
        Some(_) => return false,
    }
    let Ok(text) = serde_json::to_string(&value) else {
        return false;
    };
    env.insert(CONFIG_CONTENT.to_owned(), text);
    true
}

/// Adds the host-owned plugin to a sidecar spawn environment. This is additive:
/// the existing `OPENCODE_CONFIG_CONTENT` document keeps every other key and any
/// existing `plugins` entries. Returns the plugin directory when the environment
/// now names it.
pub(crate) fn apply(env: &mut BTreeMap<String, String>) -> Option<PathBuf> {
    let dir = ensure_installed()?;
    if !merge_plugin(env, &dir) {
        return None;
    }
    Some(dir)
}

/// Whether a plugin inventory `source.path` names the app-owned plugin directory.
pub(crate) fn same_directory(candidate: &str, dir: &Path) -> bool {
    let raw = candidate.trim();
    if raw.is_empty() {
        return false;
    }
    let parsed = if let Ok(url) = url::Url::parse(raw)
        && url.scheme() == "file"
    {
        url.to_file_path().ok()
    } else {
        Some(PathBuf::from(raw))
    };
    let Some(parsed) = parsed else {
        return false;
    };
    let left = fs::canonicalize(&parsed).unwrap_or(parsed);
    let right = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_owned());
    if cfg!(windows) {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    } else {
        left == right
    }
}
