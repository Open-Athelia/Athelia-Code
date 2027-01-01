//! Opens an external URL in the user's regular default browser through the Windows shell.
//!
//! The app can run inside an isolated preview environment (`RUNE_DIRS_ROOT` and temporary
//! `USERPROFILE`/`LOCALAPPDATA`/`APPDATA`/`TEMP`, proxy, and OpenCode variables). Launching the
//! browser directly from that process would make it inherit those overrides and create or use an
//! isolated browser profile instead of the user's own. Hand the URL to the Windows shell's URL
//! handler (`url.dll,FileProtocolHandler`) with the regular user profile folders restored and the
//! app-only isolation variables removed, so the OS default browser keeps its own profile and
//! account choice. No profile, account, private/incognito, or user-data switches are ever added.

#![allow(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(target_os = "windows")]
use windows::core::PCWSTR;
#[cfg(target_os = "windows")]
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};
#[cfg(target_os = "windows")]
use windows::Win32::UI::Shell::ShellExecuteW;
#[cfg(target_os = "windows")]
use windows::Win32::UI::WindowsAndMessaging::{SHOW_WINDOW_CMD, SW_HIDE, SW_SHOWNORMAL};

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

/// True when the app's own profile isolation redirected a folder a browser reads.
fn profile_folders_redirected() -> bool {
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

/// True when a browser child would inherit redirected profile folders or when the preview
/// launcher's `RUNE_DIRS_ROOT` is present.
fn profile_is_isolated() -> bool {
    std::env::var_os("RUNE_DIRS_ROOT").is_some() || profile_folders_redirected()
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

fn wide_null(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn shell_execute_file(verb: &str, file: &str, parameters: Option<&str>, show: SHOW_WINDOW_CMD) -> Result<(), String> {
    let verb = wide_null(verb);
    let file = wide_null(file);
    let parameters = parameters.map(wide_null);
    let parameters_ptr = parameters.as_ref().map_or(PCWSTR::null(), |value| PCWSTR(value.as_ptr()));
    // SAFETY: every string pointer is a NUL-terminated UTF-16 buffer that outlives this call; the
    // shell only reads them and returns a shell instance code.
    let result = unsafe { ShellExecuteW(None, PCWSTR(verb.as_ptr()), PCWSTR(file.as_ptr()), parameters_ptr, PCWSTR::null(), show) };
    if (result.0 as usize) > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW could not open the target ({})", result.0 as usize))
    }
}

fn with_com<T>(open: impl FnOnce() -> T) -> T {
    // SAFETY: initializing COM on the calling thread is permitted from any thread; a failed or
    // already-initialized result is handled without balancing with CoUninitialize unless we own it.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let uninitialize_com = com.is_ok();
    let result = open();
    if uninitialize_com {
        // SAFETY: balances the successful CoInitializeEx above on this same thread.
        unsafe { CoUninitialize() };
    }
    result
}

fn quote_windows_arg(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                out.push(ch);
                backslashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

fn shell_execute_url(url: &str) -> Result<(), String> {
    shell_execute_file("open", url, None, SW_SHOWNORMAL)
}

/// Test-only native handoff target used when the harness records external opens: the fixed
/// binary still reaches `ShellExecuteW`, but the URL is handed to a local verified handler exe
/// (hidden, one quoted argument) instead of the machine's default browser. The hook is ignored
/// outside recording mode, so normal launches and owner-live launches always use the OS URL
/// association; no URL is logged or opened when the handler is absent.
fn isolated_shell_handler() -> Result<Option<PathBuf>, String> {
    if std::env::var_os("HARNESS_OPEN_EXTERNAL_LOG").is_none() {
        return Ok(None);
    }
    let Some(raw) = std::env::var_os("HARNESS_OPEN_EXTERNAL_HANDLER") else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Err("isolated handoff handler is empty".to_owned());
    }
    let path = PathBuf::from(raw);
    if path.is_absolute() && path.is_file() {
        Ok(Some(path))
    } else {
        Err("isolated handoff handler is unavailable".to_owned())
    }
}

fn shell_execute_isolated_handler(handler: &Path, url: &str) -> Result<(), String> {
    let handler = handler.to_str().ok_or("isolated handoff handler path is not UTF-8")?;
    let parameters = quote_windows_arg(url);
    shell_execute_file("open", handler, Some(&parameters), SW_HIDE)
}

fn rundll32_url(url: &str) -> Result<(), String> {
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

/// Opens `url` in the user's default browser through the Windows shell's `open` verb. When the
/// process only carries the preview launcher's `RUNE_DIRS_ROOT` (owner-live launch), profile
/// folders are not redirected, so the canonical `ShellExecuteW` handoff can run directly with COM
/// initialized on this thread and without waiting on a helper process. When profile folders are
/// redirected for an isolated harness run, the legacy `url.dll,FileProtocolHandler` helper keeps
/// its restored regular environment; `ShellExecuteW` would inherit redirected folders. The caller
/// has already validated the URL against the external-open policy; this only guards malformed
/// input.
pub fn open_url_in_default_browser(url: &str) -> Result<(), String> {
    if url.is_empty() || url.chars().any(char::is_control) || !valid_scheme(url) {
        return Err("invalid external URL".to_owned());
    }
    if let Some(handler) = isolated_shell_handler()? {
        return with_com(|| shell_execute_isolated_handler(&handler, url));
    }
    if profile_folders_redirected() {
        return rundll32_url(url);
    }
    with_com(|| {
        shell_execute_url(url).or_else(|shell_error| {
            rundll32_url(url).map_err(|fallback_error| format!("{shell_error}; fallback failed: {fallback_error}"))
        })
    })
}
