//! App-owned host-context server plugin for the desktop-managed sidecar.
//!
//! The embedded `athelia-host-context.js` is written to an app-owned directory under app data
//! and appended to the sidecar's `OPENCODE_CONFIG_CONTENT` `plugins` array after the IEF host
//! plugin. It registers one additive `context` hook that appends a short system part naming
//! Athelia Code as the host application (built on the OpenCode foundation) and the actual
//! selected model from the request. It never edits upstream prompt text, tools, skills, safety
//! instructions, user config, global OpenCode config, or standalone OpenCode.
//!
//! Fail-closed: if the directory is unavailable or altered, nothing is appended; the host plugin
//! and sidecar continue unchanged.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::ief_snapshot::{ensure_real_dir, real_dir};

const HOST_CONTEXT_JS: &str = include_str!("../../../../assets/host-context/athelia-host-context.js");
const ENTRY: &str = "server.js";
const MAX_PLUGIN_BYTES: u64 = 64 * 1024;
const DIR_PREFIX: &str = "athelia-host-context-";

fn digest16() -> String {
    let digest = Sha256::digest(HOST_CONTEXT_JS.as_bytes());
    let mut out = String::with_capacity(16);
    for byte in digest.iter().take(8) {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn plugin_dir() -> Option<PathBuf> {
    Some(
        crate::dirs::data()?
            .join("ief")
            .join("host-context")
            .join(format!("{DIR_PREFIX}{}", digest16())),
    )
}

fn read_entry(dir: &Path) -> Option<Vec<u8>> {
    let path = dir.join(ENTRY);
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || net_trust::sidecar::is_reparse_or_symlink(&path) || meta.len() > MAX_PLUGIN_BYTES {
        return None;
    }
    fs::read(path).ok()
}

fn is_current(dir: &Path) -> bool {
    let Some(root) = dir.parent() else {
        return false;
    };
    let Some(ief) = root.parent() else {
        return false;
    };
    real_dir(ief)
        && real_dir(root)
        && real_dir(dir)
        && read_entry(dir).as_deref() == Some(HOST_CONTEXT_JS.as_bytes())
}

fn write_entry(dir: &Path) -> bool {
    if !real_dir(dir) {
        return false;
    }
    let path = dir.join(ENTRY);
    if fs::symlink_metadata(&path).is_ok() {
        return read_entry(dir).as_deref() == Some(HOST_CONTEXT_JS.as_bytes());
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(".{ENTRY}.{}.{stamp}.tmp", std::process::id()));
    let written = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .ok()?;
        file.write_all(HOST_CONTEXT_JS.as_bytes()).ok()?;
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

fn ensure_installed() -> Option<PathBuf> {
    let data = crate::dirs::data()?;
    let dir = plugin_dir()?;
    let root = dir.parent()?.to_owned();
    let ief = root.parent()?.to_owned();
    if is_current(&dir) {
        return Some(dir);
    }
    if !(real_dir(&data) || (fs::create_dir_all(&data).is_ok() && real_dir(&data)))
        || !(real_dir(&ief) || (fs::create_dir_all(&ief).is_ok() && real_dir(&ief)))
        || !ensure_real_dir(&root)
        || !ensure_real_dir(&dir)
    {
        return None;
    }
    write_entry(&dir).then_some(dir)
}

/// Installs the app-owned host-context plugin and appends its directory to the managed sidecar's
/// additive `plugins` array. A failed merge leaves the existing config untouched and returns None.
pub(super) fn apply(env: &mut BTreeMap<String, String>) -> Option<PathBuf> {
    let dir = ensure_installed()?;
    super::ief_plugin::merge_plugin(env, &dir).then_some(dir)
}
