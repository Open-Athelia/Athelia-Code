//! Opens an external URL in the user's regular default browser through the Windows shell.
//!
//! The app can run inside an isolated preview environment (`RUNE_DIRS_ROOT` and temporary
//! `USERPROFILE`/`LOCALAPPDATA`/`APPDATA`/`TEMP`, proxy, and OpenCode variables). Launching the
//! browser directly from that process would make it inherit those overrides and create or use an
//! isolated browser profile instead of the user's own. Hand the URL to the Windows shell's URL
//! handler (`url.dll,FileProtocolHandler`) with the regular user profile folders restored and the
//! app-only isolation variables removed, so the OS default browser keeps its own profile and
//! account choice. No profile, account, private/incognito, or user-data switches are ever added.

use std::path::Path;
use std::process::{Command, Stdio};

use super::folders;

const ISOLATED_PREFIXES: [&str; 6] = ["ATHELIA_", "OPENCODE_", "RUNE_", "XDG_", "HARNESS_", "FAKE_OPENCODE_"];
const ISOLATED_VARS: [&str; 13] = [
    "USERPROFILE",
    "HOME",
    "APPDATA",
    "LOCALAPPDATA",
    "TEMP",
    "TMP",
    "PROFILE",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "FTP_PROXY",
    "SOCKS_PROXY",
];

fn is_app_env_name(name: &str) -> bool {
    ISOLATED_PREFIXES
        .iter()
        .any(|prefix| name.get(..prefix.len()).is_some_and(|part| part.eq_ignore_ascii_case(prefix)))
}

fn is_isolated_name(name: &str) -> bool {
    is_app_env_name(name) || ISOLATED_VARS.iter().any(|var| name.eq_ignore_ascii_case(var))
}

fn same_dir(actual: &Path, expected: &Path) -> bool {
    if !actual.is_absolute() {
        return false;
    }
    let normalized = |path: &Path| {
        std::fs::canonicalize(path)
            .unwrap_or_else(|_| path.to_path_buf())
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_owned()
    };
    normalized(actual).eq_ignore_ascii_case(&normalized(expected))
}

/// True when the app's own profile isolation redirected a folder a browser reads, or when the
/// preview launcher's `RUNE_DIRS_ROOT` is present.
fn profile_is_isolated() -> bool {
    if std::env::var_os("RUNE_DIRS_ROOT").is_some() {
        return true;
    }
    let profile = folders::profile();
    let local = folders::local_app_data();
    let roaming = folders::roaming_app_data();
    let temp = local.as_ref().map(|dir| dir.join("Temp"));
    let redirected = |name: &str, expected: Option<&Path>| {
        match (std::env::var_os(name), expected) {
            (Some(value), Some(expected)) => !same_dir(Path::new(&value), expected),
            _ => false,
        }
    };
    redirected("USERPROFILE", profile.as_deref())
        || redirected("HOME", profile.as_deref())
        || redirected("LOCALAPPDATA", local.as_deref())
        || redirected("APPDATA", roaming.as_deref())
        || redirected("TEMP", temp.as_deref())
        || redirected("TMP", temp.as_deref())
}

fn regular_environment(command: &mut Command) -> Result<(), String> {
    // App/sidecar/test variables never belong in a browser child, even for a normal launch.
    for (key, _) in std::env::vars_os() {
        if key.to_str().is_some_and(is_app_env_name) {
            command.env_remove(&key);
        }
    }
    if !profile_is_isolated() {
        return Ok(());
    }
    let profile = folders::profile().ok_or("Windows user profile folder unavailable")?;
    let local = folders::local_app_data().ok_or("Windows local app data folder unavailable")?;
    let roaming = folders::roaming_app_data().ok_or("Windows roaming app data folder unavailable")?;
    for (key, _) in std::env::vars_os() {
        if key.to_str().is_some_and(is_isolated_name) {
            command.env_remove(&key);
        }
    }
    command
        .env("USERPROFILE", &profile)
        .env("HOME", &profile)
        .env("LOCALAPPDATA", &local)
        .env("APPDATA", &roaming)
        .env("TEMP", local.join("Temp"))
        .env("TMP", local.join("Temp"))
        .current_dir(&profile);
    Ok(())
}

fn valid_scheme(url: &str) -> bool {
    let Some((scheme, _)) = url.split_once(':') else {
        return false;
    };
    let mut bytes = scheme.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

/// Opens `url` through the Windows shell URL handler in the user's regular environment. The
/// caller has already validated the URL against the external-open policy; this only guards
/// malformed input and passes the URL as a single argument (no shell command line splitting).
pub fn open_url_in_default_browser(url: &str) -> Result<(), String> {
    if url.is_empty() || url.chars().any(char::is_control) || !valid_scheme(url) {
        return Err("invalid external URL".to_owned());
    }
    let rundll32 = folders::windows_directory()
        .map(|dir| dir.join("System32").join("rundll32.exe"))
        .filter(|path| path.is_file())
        .ok_or("Windows URL handler unavailable")?;
    let mut command = Command::new(rundll32);
    command
        .arg("url.dll,FileProtocolHandler")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    regular_environment(&mut command)?;
    match command.status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("could not open default browser ({status})")),
        Err(error) => Err(format!("could not open default browser: {error}")),
    }
}
