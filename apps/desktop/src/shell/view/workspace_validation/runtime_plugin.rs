//! Opt-in copy-only runtime plugin installation and status revalidation.
//!
//! Extracted from `workspace_validation.rs` without behavior changes; shared/default OpenCode
//! config locations are still never written.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::RUNTIME_PLUGIN;
use super::runtime_paths::{
    runtime_config_is_shared, runtime_dir, runtime_is_hardlinked, runtime_is_link,
    runtime_metadata_is_link, runtime_overlaps, runtime_path_key,
};

// Copy the bundled runtime plugin only into an explicitly opted-in, isolated
// Athelia-owned engine config directory. Shared/default OpenCode config locations
// (including OPENCODE_CONFIG_DIR, XDG config, ~/.config/opencode, ~/.opencode,
// %APPDATA%/opencode, %LOCALAPPDATA%/opencode, their parents and aliases) are
// never written automatically. This copies one identical file; it does not
// configure or bind the engine/sidecar, prove the plugin loaded, or make old
// runtime state healthy. The opt-in directory must be separately configured in
// the engine before startup. Current runtime state snapshots carry no
// engine-binding attestation, so the card never parses them or reports health,
// policy, tasks or recovery from a snapshot.
const RUNTIME_OPT_IN_ENV: &str = "ATHELIA_PLUGIN_CONFIG_DIR";
const RUNTIME_CONFIG_MAX_BYTES: u64 = 2 * 1024 * 1024;

fn runtime_validate_opt_in() -> Result<PathBuf, String> {
    let raw = std::env::var_os(RUNTIME_OPT_IN_ENV)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("runtime plugin auto-install is disabled; set {RUNTIME_OPT_IN_ENV} to an existing isolated Athelia-owned config directory"))?;
    let opt_in = PathBuf::from(raw);
    if !opt_in.is_absolute() {
        return Err(format!(
            "{RUNTIME_OPT_IN_ENV} must be an absolute isolated directory"
        ));
    }
    if runtime_is_link(&opt_in) {
        return Err(format!(
            "{RUNTIME_OPT_IN_ENV} must not be a symlink or junction"
        ));
    }
    let cfg = fs::canonicalize(&opt_in).map_err(|e| {
        format!("{RUNTIME_OPT_IN_ENV} must name an existing isolated directory: {e}")
    })?;
    let meta = fs::metadata(&cfg)
        .map_err(|e| format!("{RUNTIME_OPT_IN_ENV} metadata unavailable: {e}"))?;
    if !meta.is_dir() {
        return Err(format!("{RUNTIME_OPT_IN_ENV} must be a directory"));
    }
    if runtime_config_is_shared(&cfg) {
        return Err(format!(
            "{RUNTIME_OPT_IN_ENV} must be an isolated Athelia config directory, not shared OpenCode config or an alias"
        ));
    }
    if let Some(rt) = runtime_dir()
        && runtime_overlaps(&cfg, &rt)
    {
        return Err(format!(
            "{RUNTIME_OPT_IN_ENV} must not overlap the runtime state directory"
        ));
    }
    Ok(cfg)
}
fn runtime_check_target(dst: &Path, want: &[u8]) -> Result<bool, String> {
    let md = match fs::symlink_metadata(dst) {
        Ok(md) => md,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("plugin target cannot be inspected safely: {e}")),
    };
    if runtime_metadata_is_link(&md) {
        return Err(
            "plugin target is a symlink or junction; refusing to install or trust it".to_owned(),
        );
    }
    if !md.is_file() {
        return Err("plugin target is not a regular file; refusing to replace".to_owned());
    }
    if runtime_is_hardlinked(dst, &md) {
        return Err("plugin target is hardlinked; refusing to replace".to_owned());
    }
    if md.len() != want.len() as u64 {
        return Err("existing plugin target differs from the bundled runtime; refusing to overwrite (remove or replace it manually to upgrade)".to_owned());
    }
    let existing =
        fs::read(dst).map_err(|e| format!("plugin target cannot be read safely: {e}"))?;
    if existing == want {
        Ok(true)
    } else {
        Err("existing plugin target differs from the bundled runtime; refusing to overwrite (remove or replace it manually to upgrade)".to_owned())
    }
}
fn runtime_marker_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".disabled")
        || lower
            .split(['.', '_', '-'])
            .any(|token| token == "disable" || token == "disabled")
}
fn runtime_strip_jsonc(text: &str) -> Result<String, String> {
    let src = text.strip_prefix('\u{feff}').unwrap_or(text);
    let chars: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    let mut in_str = false;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if c == '\\' && i + 1 < chars.len() {
                i += 1;
                out.push(chars[i]);
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            let mut closed = false;
            while i + 1 < chars.len() {
                if chars[i] == '*' && chars[i + 1] == '/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err("unterminated block comment in config".to_owned());
            }
            out.push(' ');
            continue;
        }
        if c == ',' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j < chars.len() && (chars[j] == '}' || chars[j] == ']') {
                i += 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    if in_str {
        return Err("unterminated string in config".to_owned());
    }
    Ok(out)
}
fn runtime_text_disabled(s: &str) -> bool {
    matches!(
        s.trim().to_ascii_lowercase().as_str(),
        "true" | "1" | "yes" | "disabled"
    )
}
fn runtime_plugin_str_disabled(s: &str) -> bool {
    let lower = s.trim().to_ascii_lowercase();
    lower.contains("athelia") && lower.contains("disable")
}
fn runtime_off_value(kl: &str, val: &serde_json::Value) -> bool {
    (matches!(kl, "disabled" | "disable")
        && (val.as_bool() == Some(true) || val.as_str().is_some_and(runtime_text_disabled)))
        || (matches!(kl, "enabled" | "active") && val.as_bool() == Some(false))
}
fn runtime_object_off(v: &serde_json::Value) -> bool {
    v.as_object().is_some_and(|m| {
        m.iter()
            .any(|(k, x)| runtime_off_value(&k.trim().to_ascii_lowercase(), x))
    })
}
fn runtime_plugin_disabled(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Object(map) => map.iter().any(|(k, pv)| {
            let pkl = k.trim().to_ascii_lowercase();
            let athelia_off = pkl.contains("athelia")
                && (pv.is_null()
                    || pv.as_bool() == Some(false)
                    || pv.as_str().is_some_and(runtime_plugin_str_disabled)
                    || runtime_object_off(pv));
            athelia_off || runtime_plugin_disabled(pv) || runtime_value_disabled(pv)
        }),
        serde_json::Value::Array(items) => items.iter().any(|item| match item {
            serde_json::Value::String(s) => runtime_plugin_str_disabled(s),
            other => runtime_plugin_disabled(other) || runtime_value_disabled(other),
        }),
        serde_json::Value::String(s) => runtime_plugin_str_disabled(s),
        _ => false,
    }
}
fn runtime_value_disabled(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Object(map) => map.iter().any(|(key, val)| {
            let kl = key.trim().to_ascii_lowercase();
            runtime_off_value(&kl, val)
                || (kl.contains("athelia") && val.as_bool() == Some(false))
                || (matches!(kl.as_str(), "plugin" | "plugins") && runtime_plugin_disabled(val))
                || runtime_value_disabled(val)
        }),
        serde_json::Value::Array(items) => items.iter().any(runtime_value_disabled),
        _ => false,
    }
}
fn runtime_is_config_name(lower: &str) -> bool {
    matches!(lower, "opencode.json" | "opencode.jsonc" | "config.json")
        || lower.ends_with(".json")
        || lower.ends_with(".jsonc")
}
fn runtime_scan_config(path: &Path) -> Result<bool, String> {
    let md = fs::symlink_metadata(path)
        .map_err(|_| "unable to inspect config file safely".to_owned())?;
    if runtime_metadata_is_link(&md) || !md.is_file() || md.len() > RUNTIME_CONFIG_MAX_BYTES {
        return Err("config file is unsafe, too large, or not a regular file".to_owned());
    }
    let raw = fs::read(path).map_err(|_| "config file could not be read safely".to_owned())?;
    let cleaned = runtime_strip_jsonc(&String::from_utf8_lossy(&raw))?;
    let value: serde_json::Value = serde_json::from_str(&cleaned)
        .map_err(|_| "ambiguous or malformed config file; refusing to install".to_owned())?;
    Ok(runtime_value_disabled(&value))
}
fn runtime_scan_disabled(cfg: &Path, plugin_dir: &Path, target: &Path) -> Result<(), String> {
    let fail_dir = || "unable to inspect config or plugin directory safely".to_owned();
    for root in [cfg, plugin_dir] {
        let md = match fs::symlink_metadata(root) {
            Ok(md) => md,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(_) => return Err(fail_dir()),
        };
        if runtime_metadata_is_link(&md) {
            return Err("config or plugin directory is a symlink or junction; refusing".to_owned());
        }
        if !md.is_dir() {
            continue;
        }
        let mut stack = vec![(root.to_path_buf(), 0u32)];
        while let Some((dir, depth)) = stack.pop() {
            let entries = fs::read_dir(&dir).map_err(|_| fail_dir())?;
            let mut count = 0usize;
            for entry in entries {
                count += 1;
                if count > 2000 {
                    return Err(
                        "config or plugin directory is too large to inspect safely".to_owned()
                    );
                }
                let entry = entry.map_err(|_| fail_dir())?;
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if runtime_marker_name(&name) {
                    return Err("disabled marker present in config or plugin directory; refusing to install or re-enable".to_owned());
                }
                let emd = fs::symlink_metadata(&path).map_err(|_| fail_dir())?;
                let config_like = runtime_is_config_name(&name.to_ascii_lowercase());
                if runtime_metadata_is_link(&emd) {
                    if config_like {
                        return Err(
                            "config file is a symlink or junction; refusing ambiguous config"
                                .to_owned(),
                        );
                    }
                    continue;
                }
                if config_like && !emd.is_file() {
                    return Err(
                        "config path is not a regular file; refusing ambiguous config".to_owned(),
                    );
                }
                if emd.is_dir() {
                    if depth < 2 {
                        stack.push((path, depth + 1));
                    }
                } else if emd.is_file() && depth == 0 && config_like && runtime_scan_config(&path)?
                {
                    return Err("disabled plugin marker present in config; refusing to install or re-enable".to_owned());
                }
            }
        }
    }
    if fs::symlink_metadata(target.with_extension("js.disabled")).is_ok() {
        return Err(
            "disabled marker present for target plugin; refusing to install or re-enable"
                .to_owned(),
        );
    }
    Ok(())
}
fn runtime_install_once() -> &'static Result<PathBuf, String> {
    static INSTALL: std::sync::OnceLock<Result<PathBuf, String>> = std::sync::OnceLock::new();
    INSTALL.get_or_init(|| {
        let cfg = runtime_validate_opt_in()?;
        let plugin_dir = cfg.join("plugin");
        let dst = plugin_dir.join("athelia-runtime.js");
        runtime_scan_disabled(&cfg, &plugin_dir, &dst)?;
        if runtime_is_link(&plugin_dir) {
            return Err(
                "plugin directory is a symlink or junction; refusing to install".to_owned(),
            );
        }
        if plugin_dir.exists() {
            let pm = fs::metadata(&plugin_dir)
                .map_err(|e| format!("plugin directory metadata unavailable: {e}"))?;
            if !pm.is_dir() {
                return Err("plugin path in opt-in config is not a directory".to_owned());
            }
        } else {
            fs::create_dir(&plugin_dir)
                .map_err(|e| format!("create plugin directory failed: {e}"))?;
        }
        let plugin_canon = fs::canonicalize(&plugin_dir)
            .map_err(|e| format!("plugin directory canonicalization failed: {e}"))?;
        if runtime_path_key(&plugin_canon) != runtime_path_key(&cfg.join("plugin")) {
            return Err(
                "plugin directory resolves outside the isolated opt-in config; refusing to install"
                    .to_owned(),
            );
        }
        runtime_scan_disabled(&cfg, &plugin_dir, &dst)?;
        let want = RUNTIME_PLUGIN.as_bytes();
        if runtime_check_target(&dst, want)? {
            return Ok(dst);
        }
        use std::io::Write as _;
        let (mut tmp_path, mut tmp_file) = (None, None);
        for attempt in 0..32u32 {
            let candidate =
                dst.with_extension(format!("js.{}.{}.tmp", std::process::id(), attempt));
            if runtime_is_link(&candidate) {
                return Err(
                    "plugin temp target is a symlink or junction; refusing to install".to_owned(),
                );
            }
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(f) => {
                    tmp_path = Some(candidate);
                    tmp_file = Some(f);
                    break;
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("create runtime plugin temp failed: {e}")),
            }
        }
        let tmp = tmp_path
            .ok_or_else(|| "could not allocate unique runtime plugin temp file".to_owned())?;
        let mut file =
            tmp_file.ok_or_else(|| "could not open runtime plugin temp file".to_owned())?;
        if let Err(e) = file.write_all(want).and_then(|_| file.sync_all()) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("write runtime plugin temp failed: {e}"));
        }
        drop(file);
        match runtime_check_target(&dst, want) {
            Ok(false) => {}
            Ok(true) => {
                let _ = fs::remove_file(&tmp);
                return Ok(dst);
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
        }
        match fs::hard_link(&tmp, &dst) {
            Ok(()) => {}
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(format!("install runtime plugin failed safely (atomic no-clobber publish refused: target exists or hard links unsupported): {e}"));
            }
        }
        if let Err(e) = fs::remove_file(&tmp) {
            return Err(format!("runtime plugin temp cleanup failed after publish: {e}"));
        }
        Ok(dst)
    })
}
pub(super) enum RuntimeStatus {
    Unavailable { install_error: Option<String> },
    InstalledUnbound,
}
pub(super) fn runtime_status() -> RuntimeStatus {
    let installed = match runtime_install_once() {
        Ok(path) => path.clone(),
        Err(e) => {
            return RuntimeStatus::Unavailable {
                install_error: Some(e.clone()),
            };
        }
    };
    let unavailable = || RuntimeStatus::Unavailable {
        install_error: None,
    };
    let Ok(cfg) = runtime_validate_opt_in() else {
        return unavailable();
    };
    let plugin_dir = cfg.join("plugin");
    let expected = plugin_dir.join("athelia-runtime.js");
    if runtime_path_key(&expected) != runtime_path_key(&installed)
        || runtime_is_link(&plugin_dir)
        || !plugin_dir.is_dir()
    {
        return unavailable();
    }
    let Ok(plugin_canon) = fs::canonicalize(&plugin_dir) else {
        return unavailable();
    };
    if runtime_path_key(&plugin_canon) != runtime_path_key(&cfg.join("plugin"))
        || runtime_scan_disabled(&cfg, &plugin_dir, &expected).is_err()
        || !matches!(
            runtime_check_target(&expected, RUNTIME_PLUGIN.as_bytes()),
            Ok(true)
        )
    {
        return unavailable();
    }
    RuntimeStatus::InstalledUnbound
}
