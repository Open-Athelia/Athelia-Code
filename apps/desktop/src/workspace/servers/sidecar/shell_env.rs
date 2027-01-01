//! Loads the user's login shell environment on macOS/Linux and applies OpenCode Desktop's service
//! environment variables (`packages/desktop/src/main/service/shell-env.ts`,
//! `packages/desktop/src/main/lifecycle/environment.ts:49-60,127-147`).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::OnceLock;
#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Cached login-shell environment on Unix (probed at most once per process, off the UI thread).
#[cfg(unix)]
static SHELL_ENV: OnceLock<Option<BTreeMap<String, String>>> = OnceLock::new();

/// Set by the AppImage runtime for Desktop itself. Tools that inherit them can mistake Desktop's
/// AppImage for their own (`packages/client/src/service-contender.ts:13-14`, `opencode#67594`).
const APPIMAGE_ENV: &[&str] = &["APPIMAGE", "APPDIR", "ARGV0", "OWD"];

/// Collects inherited UTF-8 environment variables without panicking on non-UTF-8 OS bytes.
fn utf8_env_vars() -> BTreeMap<String, String> {
    std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect()
}

fn strip_appimage_env(env: &mut BTreeMap<String, String>) {
    for key in APPIMAGE_ENV {
        env.remove(*key);
    }
}

/// Athelia-owned directories for the managed OpenCode sidecar. Keeping state, data, cache and
/// config under the desktop app's data directory prevents the sidecar from reading or writing an
/// installed OpenCode service's registration, database, auth or config.
#[derive(Clone, Debug)]
pub(super) struct ScopedDirs {
    pub(super) state: PathBuf,
    pub(super) data: PathBuf,
    pub(super) cache: PathBuf,
    pub(super) config: PathBuf,
    pub(super) config_dir: PathBuf,
}

pub(super) fn scoped_dirs() -> Option<ScopedDirs> {
    let root = crate::dirs::data()?.join("sidecar");
    Some(ScopedDirs {
        state: root.join("state"),
        data: root.join("data"),
        cache: root.join("cache"),
        config_dir: root.join("config").join("opencode"),
        config: root.join("config"),
    })
}

fn remove_key(env: &mut BTreeMap<String, String>, key: &str) {
    #[cfg(windows)]
    env.retain(|existing, _| !existing.eq_ignore_ascii_case(key));
    #[cfg(not(windows))]
    {
        let _ = env.remove(key);
    }
}

fn set_key(env: &mut BTreeMap<String, String>, key: &str, value: impl Into<String>) {
    remove_key(env, key);
    env.insert(key.to_owned(), value.into());
}

/// Host OpenCode service/config/credential environment that must never steer a packaged managed
/// sidecar into another installation's state or credentials.
const HOST_OPENCODE_ENV: &[&str] = &[
    "XDG_STATE_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    "OPENCODE_CONFIG_DIR",
    "OPENCODE_CONFIG",
    "OPENCODE_CONFIG_CONTENT",
    "OPENCODE_DB",
    "OPENCODE_SERVER_URL",
    "OPENCODE_SERVER_PASSWORD",
    "OPENCODE_PASSWORD",
    "OPENCODE_API_KEY",
    "OPENCODE_MODELS_PATH",
    "OPENCODE_MODELS_URL",
    "OPENCODE_DISABLE_MODELS_FETCH",
    "OPENCODE_DISABLE_AUTOUPDATE",
    "OPENCODE_TEST_HOME",
    "OPENCODE_PTY_HANDOFF",
    // Never accept an inherited/raw memory account scope as identity; only the account module may
    // inject the host-derived scope after this host environment is stripped. The loader-owned
    // memory trust marker is likewise never inherited; only a successful loader merge emits it.
    "ATHELIA_IEF_MEMORY_ACCOUNT_SCOPE",
    "ATHELIA_IEF_MEMORY_TRUSTED",
    "ATHELIA_IEF_OPTIONAL_PLUGIN",
    "ATHELIA_IEF_REVERSIBLE_CONTEXT",
    "ATHELIA_IEF_REVERSIBLE_CONTEXT_READY",
];

fn strip_host_opencode_env(env: &mut BTreeMap<String, String>) {
    for key in HOST_OPENCODE_ENV {
        remove_key(env, key);
    }
}

fn apply_scoped_roots(env: &mut BTreeMap<String, String>) -> bool {
    let Some(dirs) = scoped_dirs() else { return false };
    set_key(env, "XDG_STATE_HOME", dirs.state.to_string_lossy().into_owned());
    set_key(env, "XDG_DATA_HOME", dirs.data.to_string_lossy().into_owned());
    set_key(env, "XDG_CACHE_HOME", dirs.cache.to_string_lossy().into_owned());
    set_key(env, "XDG_CONFIG_HOME", dirs.config.to_string_lossy().into_owned());
    set_key(env, "OPENCODE_CONFIG_DIR", dirs.config_dir.to_string_lossy().into_owned());
    // Athelia supplies its own provider catalogue through the managed sidecar environment; do not
    // let the CLI fetch external model metadata or update itself on its own.
    set_key(env, "OPENCODE_DISABLE_MODELS_FETCH", "1");
    set_key(env, "OPENCODE_MODELS_URL", "http://127.0.0.1:9/");
    set_key(env, "OPENCODE_DISABLE_AUTOUPDATE", "1");
    true
}

/// Rejects host OpenCode service discovery in normal launches: local-service probes may only read
/// Athelia's app-owned registration/config roots. Debug `OPENCODE_DESKTOP_REUSE_SERVER=1` keeps
/// its explicit development behavior.
pub(crate) fn configure_local_service_scope() {
    let (reuse, _) = super::server_flags();
    if reuse {
        return;
    }
    if let Some(dirs) = scoped_dirs() {
        let _ = opencode_kit::local_service::set_scoped_roots(dirs.state, dirs.config_dir);
    }
}

/// Builds the full environment map for spawning `opencode serve --service`, matching official
pub(super) fn lookup_env(env: Option<&BTreeMap<String, String>>, key: &str) -> Option<std::ffi::OsString> {
    let Some(map) = env else {
        return std::env::var_os(key);
    };
    map.get(key)
        .or_else(|| {
            if cfg!(windows) {
                map.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v)
            } else {
                None
            }
        })
        .map(std::ffi::OsString::from)
}

/// Desktop's `preferApplicationEnvironment` + `ensureLoopbackNoProxy` + AppImage env stripping
/// (`packages/desktop/src/main/lifecycle/environment.ts:49-60,136-147`,
/// `packages/client/src/service-contender.ts:13-25`, `opencode#67594`).
pub(super) fn service_env(scoped: bool) -> BTreeMap<String, String> {
    let mut env = utf8_env_vars();
    strip_appimage_env(&mut env);
    #[cfg(unix)]
    if let Some(shell_env) = SHELL_ENV.get_or_init(load_unix_shell_env) {
        apply_unix_shell_env(&mut env, shell_env);
    }
    apply_service_overrides(&mut env, scoped);
    env
}

/// Same as [`service_env`], but on Unix only merges the login-shell environment if it has already
/// been probed so quitting the app never blocks on a shell subprocess.
pub(super) fn cached_service_env(scoped: bool) -> BTreeMap<String, String> {
    let mut env = utf8_env_vars();
    strip_appimage_env(&mut env);
    #[cfg(unix)]
    if let Some(Some(shell_env)) = SHELL_ENV.get() {
        apply_unix_shell_env(&mut env, shell_env);
    }
    apply_service_overrides(&mut env, scoped);
    env
}

#[cfg(unix)]
fn apply_unix_shell_env(env: &mut BTreeMap<String, String>, shell_env: &BTreeMap<String, String>) {
    // Official deletes an inherited XDG_STATE_HOME when the user's shell didn't set one
    // (`environment.ts:53`), unless this run explicitly rooted dirs via RUNE_DIRS_ROOT.
    if !shell_env.contains_key("XDG_STATE_HOME") && !crate::dirs::rooted() {
        env.remove("XDG_STATE_HOME");
    }
    for (k, v) in shell_env {
        env.insert(k.clone(), v.clone());
    }
}

fn apply_service_overrides(env: &mut BTreeMap<String, String>, scoped: bool) {
    set_key(env, "OPENCODE_EXPERIMENTAL_ICON_DISCOVERY", "true");
    set_key(env, "OPENCODE_EXPERIMENTAL_FILEWATCHER", "true");
    set_key(env, "OPENCODE_CLIENT", "desktop");

    if scoped {
        strip_host_opencode_env(env);
        let _ = apply_scoped_roots(env);
    }

    apply_loopback_no_proxy(env);
}

/// Full user environment merged with the cached Unix login-shell environment, for plugin child
/// processes that need the user's shell `PATH` on GUI-launched macOS/Linux apps without sidecar-
/// specific overrides. Returns `None` on Windows or when the login shell probe is unavailable.
pub(super) fn login_env() -> Option<BTreeMap<String, String>> {
    #[cfg(unix)]
    {
        let shell_env = SHELL_ENV.get_or_init(load_unix_shell_env).as_ref()?;
        let mut env = utf8_env_vars();
        strip_appimage_env(&mut env);
        for (k, v) in shell_env {
            env.insert(k.clone(), v.clone());
        }
        Some(env)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Merges `127.0.0.1,localhost,::1` into both `NO_PROXY` and `no_proxy`
/// (`packages/desktop/src/main/lifecycle/environment.ts:136-147`).
fn apply_loopback_no_proxy(env: &mut BTreeMap<String, String>) {
    // Entries borrow from `env` until the one joined `String` is built: no per-entry copies.
    let joined = {
        let mut seen: rustc_hash::FxHashSet<&str> = rustc_hash::FxHashSet::default();
        let mut merged: Vec<&str> = Vec::new();
        for source in [
            env.get("NO_PROXY").map(String::as_str).unwrap_or(""),
            env.get("no_proxy").map(String::as_str).unwrap_or(""),
            "127.0.0.1,localhost,::1",
        ] {
            for entry in source.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if seen.insert(entry) {
                    merged.push(entry);
                }
            }
        }
        merged.join(",")
    };
    env.insert("NO_PROXY".into(), joined.clone());
    env.insert("no_proxy".into(), joined);
}

/// Resolves the CLI's config directory (`packages/desktop/src/main/service/service-options.ts:50-52`,
/// `opencode#70010`): `OPENCODE_CONFIG_DIR`, else `<XDG_CONFIG_HOME || <home>/.config>/opencode`.
fn config_dir_with(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(custom) = var("OPENCODE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(custom));
    }
    let base = var("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| rune::dirs::home_from(&var).map(|home| home.join(".config")))?;
    Some(base.join("opencode"))
}

#[derive(serde::Deserialize)]
struct SavedServiceConfig {
    #[serde(default)]
    env: Option<BTreeMap<String, String>>,
}

/// Reads the environment saved with `opencode service set env` from the CLI's config directory
/// beside `registration`'s filename (`service.json` or `service-local.json`), dropping
/// `XDG_STATE_HOME` so a saved state directory cannot move the registration away from Desktop
/// (`packages/desktop/src/main/service/service-options.ts:36-48`, `opencode#70010`).
pub(super) fn saved_service_env(
    registration: &Path,
    base_env: &BTreeMap<String, String>,
) -> Option<BTreeMap<String, String>> {
    let name = registration.file_name()?;
    let config_dir = config_dir_with(|key| super::lookup_env(Some(base_env), key))?;
    let text = std::fs::read_to_string(config_dir.join(name)).ok()?;
    let mut saved = serde_json::from_str::<SavedServiceConfig>(&text).ok()?.env?;
    // Like the CLI, keep the state directory Desktop looks in: a saved one would move the
    // registration away from it.
    saved.retain(|k, _| {
        !k.is_empty()
            && if cfg!(windows) {
                !k.eq_ignore_ascii_case("XDG_STATE_HOME")
            } else {
                k != "XDG_STATE_HOME"
            }
    });
    Some(saved)
}

/// Identity/path variables a saved service env must not override in scoped mode. Saved env is
/// meant for startup settings such as `NODE_EXTRA_CA_CERTS`, not for relocating the sidecar's
/// state, config, database or credentials.
const SAVED_ENV_BLOCKED: &[&str] = &["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA"];

fn saved_env_allowed(key: &str, scoped: bool) -> bool {
    if key.is_empty() {
        return false;
    }
    if !scoped {
        return true;
    }
    let blocked = HOST_OPENCODE_ENV.iter().chain(SAVED_ENV_BLOCKED.iter()).any(|candidate| {
        if cfg!(windows) {
            key.eq_ignore_ascii_case(candidate)
        } else {
            key == *candidate
        }
    });
    !blocked
}

/// Merges saved service environment variables into `env` for spawning `opencode serve --service`.
/// Bun reads startup variables such as `NODE_EXTRA_CA_CERTS` only when the process starts, so
/// they must be present in the spawn environment
/// (`packages/desktop/src/main/service/service-options.ts:21-23`).
pub(super) fn apply_saved_service_env(
    env: &mut BTreeMap<String, String>,
    saved: BTreeMap<String, String>,
    scoped: bool,
) {
    for (k, v) in saved {
        if !saved_env_allowed(&k, scoped) {
            continue;
        }
        remove_key(env, &k);
        env.insert(k, v);
    }
    if scoped {
        strip_host_opencode_env(env);
        for key in SAVED_ENV_BLOCKED {
            remove_key(env, key);
        }
        let _ = apply_scoped_roots(env);
    }
    // Keep loopback bypasses intact if the saved env also overrides NO_PROXY / no_proxy.
    apply_loopback_no_proxy(env);
}

#[cfg(unix)]
fn resolve_user_shell(env_shell: Option<&str>, login_shell: Option<&str>) -> String {
    let env_shell = env_shell.map(str::trim).filter(|s| !s.is_empty());
    let login = login_shell.map(str::trim).filter(|s| !s.is_empty() && *s != "unknown");
    env_shell.or(login).unwrap_or("/bin/sh").to_owned()
}

#[cfg(unix)]
fn is_nushell(shell: &str) -> bool {
    let name = Path::new(shell).file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
    let raw = shell.to_ascii_lowercase();
    name == "nu" || name == "nu.exe" || raw.ends_with("\\nu.exe")
}

#[cfg(unix)]
fn parse_shell_env(out: &[u8]) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for entry in String::from_utf8_lossy(out).split('\0') {
        if entry.is_empty() {
            continue;
        }
        if let Some((k, v)) = entry.split_once('=')
            && !k.is_empty()
        {
            env.insert(k.to_owned(), v.to_owned());
        }
    }
    env
}

#[cfg(unix)]
enum Probe {
    Loaded(BTreeMap<String, String>),
    Timeout,
    Unavailable,
}

#[cfg(unix)]
fn probe_shell(shell: &str, mode: &str) -> Probe {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;

    let mut cmd = Command::new(shell);
    for key in APPIMAGE_ENV {
        cmd.env_remove(key);
    }
    let mut child = match cmd
        .args([mode, "-c", "env -0"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return Probe::Unavailable,
    };
    let Some(stdout) = child.stdout.take() else {
        child.kill().ok();
        child.wait().ok();
        return Probe::Unavailable;
    };
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::Builder::new().name("opencode-shell-env".into()).spawn(move || {
        let mut buf = Vec::new();
        stdout.take(1 << 20).read_to_end(&mut buf).ok();
        tx.send(buf).ok();
    });
    if reader.is_err() {
        child.kill().ok();
        child.wait().ok();
        return Probe::Unavailable;
    }

    let deadline = rune::time::Instant::now() + PROBE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if rune::time::Instant::now() >= deadline => {
                child.kill().ok();
                child.wait().ok();
                return Probe::Timeout;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => {
                child.kill().ok();
                child.wait().ok();
                return Probe::Unavailable;
            }
        }
    };
    if !status.is_some_and(|s| s.success()) {
        return Probe::Unavailable;
    }
    let out = rx.recv_timeout(Duration::from_millis(250)).unwrap_or_default();
    let env = parse_shell_env(&out);
    if env.is_empty() { Probe::Unavailable } else { Probe::Loaded(env) }
}

/// `loadShellEnv` (`packages/desktop/src/main/service/shell-env.ts:99-129`): tries `-il` first,
/// returns `None` on timeout without falling back, falls back to `-l` on non-zero/error.
#[cfg(unix)]
fn load_unix_shell_env() -> Option<BTreeMap<String, String>> {
    let env_shell = std::env::var_os("SHELL").and_then(|s| s.into_string().ok());
    let login = super::process::login_shell();
    let shell = resolve_user_shell(env_shell.as_deref(), login.as_deref());
    if is_nushell(&shell) {
        return None;
    }
    match probe_shell(&shell, "-il") {
        Probe::Loaded(env) => Some(env),
        Probe::Timeout => None,
        Probe::Unavailable => match probe_shell(&shell, "-l") {
            Probe::Loaded(env) => Some(env),
            Probe::Timeout | Probe::Unavailable => None,
        },
    }
}
