//! Managed-sidecar provider reload: validate the current OS-store provider state, refuse while a
//! session is active or the CLI version would change, then stop/restart and wait for publish.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use opencode_kit::client::Server;
use opencode_servers::sidecar::Effect;

use super::{
    STOP_LOCK, VersionPolicy, WaiterReply, cli, current, ief_plugin, manager, managed, registration_file, server_flags, service,
    shell_env, spawn_connect, version_notice,
};

/// Full user environment merged with the cached Unix login-shell environment, or `None` on
/// Windows or when the login shell probe is unavailable.
pub(crate) fn login_env() -> Option<BTreeMap<String, String>> {
    shell_env::login_env()
}

/// Whether this desktop manages a local sidecar whose spawn environment this app owns.
pub(crate) fn provider_injection_supported() -> bool {
    managed() && !server_flags().0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReloadOutcome {
    Applied,
    Busy,
}

fn active_sessions(server: &Server) -> Result<bool, String> {
    let value = server.get("/api/session/active").map_err(|_| "activity_unavailable".to_owned())?;
    let data = value.get("data").unwrap_or(&value);
    match data.as_object() {
        Some(map) => Ok(!map.is_empty()),
        None => Err("activity_unavailable".to_owned()),
    }
}

/// Reloads the managed local sidecar so its child environment contains the current OS-store
/// provider state. Never interrupts active turns and never downgrades the running service to a
/// different CLI version; returns `Busy` when any session is active so callers can retry at the
/// next idle boundary.
pub(crate) fn reload_provider() -> Result<ReloadOutcome, String> {
    reload_provider_inner(None)
}

/// Enables reversible context only on an idle managed sidecar. Consent is published only after
/// the final active-session check and account/integrity validation, so an active turn is never
/// interrupted or changed mid-turn.
pub(crate) fn reload_for_reversible_enable(attempt: u64) -> Result<ReloadOutcome, String> {
    reload_provider_inner(Some(attempt))
}

fn reload_provider_inner(enable_attempt: Option<u64>) -> Result<ReloadOutcome, String> {
    if !provider_injection_supported() {
        return Err("managed_service_unavailable".to_owned());
    }
    // Account sign-out/switch/revocation reaches this path even while sessions are active; refresh
    // the host-published account-scope snapshot before the Busy return so a loaded memory plugin is
    // invalidated immediately rather than only after the eventual sidecar restart.
    ief_plugin::refresh_memory_scope_snapshot();
    let Some(current_server) = current() else { return Err("local_service_unavailable".to_owned()) };
    if active_sessions(&current_server)? {
        return Ok(ReloadOutcome::Busy);
    }
    if enable_attempt.is_some() {
        if !ief_plugin::reversible_account_available() {
            return Err("reversible_account_required".to_owned());
        }
        if !ief_plugin::ensure_reversible_assets() {
            return Err("reversible_integrity_unavailable".to_owned());
        }
    }
    let (reuse, isolated) = server_flags();
    let scoped = !reuse;
    let mut env = shell_env::service_env(scoped);
    let Some(file) = registration_file(false, Some(&env)) else {
        return Err("local_service_unavailable".to_owned());
    };
    if let Some(saved) = shell_env::saved_service_env(&file, &env)
        && !saved.is_empty()
    {
        shell_env::apply_saved_service_env(&mut env, saved, scoped);
    }
    // Mirror ensure_service ordering: build the account/provider environment on the real reload
    // env first (scrubbing any inherited scope), then project the host-derived scope and let the
    // loader see it when deciding whether to deploy/merge the separate memory plugin.
    crate::account::inference::apply_sidecar_env(&mut env)?;
    ief_plugin::sync_memory_scope_snapshot(&env);
    ief_plugin::apply(&mut env);
    let current_info = service::read_info(&file).ok_or_else(|| "local_service_unavailable".to_owned())?;
    let resolved = cli::resolve(&env, isolated).map_err(|_| "cli_unavailable".to_owned())?;
    if let (Some(running), Some(next)) = (current_info.version.as_deref(), resolved.version.as_deref())
        && running != next
    {
        return Err("service_version_mismatch".to_owned());
    }
    let m = manager();
    if m.disposed.load(Ordering::Acquire) {
        return Err("local_service_unavailable".to_owned());
    }
    let before = m.published_version.load(Ordering::Acquire);
    let stop_lock = STOP_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut replies_err: Vec<(mpsc::Sender<WaiterReply>, String)> = Vec::new();
    let old_cancel = {
        let mut inner = m.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.active = true;
        let old = std::mem::replace(&mut inner.cancel, Arc::new(AtomicBool::new(false)));
        old.store(true, Ordering::Release);
        for effect in inner.state.reset("Applying Athelia connection") {
            if let Effect::Reject { replies, error } = effect {
                for id in replies {
                    if let Some(tx) = inner.waiters.remove(&id) {
                        replies_err.push((tx, error.clone()));
                    }
                }
            }
        }
        old
    };
    drop(old_cancel);
    for (tx, err) in replies_err {
        tx.send(Err(err)).ok();
    }
    let stop_error = service::stop(&file, service::PtyMode::Clear, service::DEFAULT_TIMING).err();
    let (cancel, connects) = {
        let mut inner = m.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut connects = Vec::new();
        for effect in inner.state.restart() {
            if let Effect::Connect { attempt, mode } = effect {
                connects.push((attempt, mode));
            }
        }
        (inner.cancel.clone(), connects)
    };
    version_notice::clear_retry_notice();
    // Publish fresh consent only after the old sidecar is stopped, so an already-loaded plugin can
    // never become active inside an existing turn; the spawn reads the snapshot on a fresh child.
    let publish_error = if stop_error.is_none() {
        enable_attempt.and_then(|attempt| super::ief_reversible::allow_enable_attempt(attempt).err())
    } else {
        None
    };
    for (attempt, mode) in connects {
        spawn_connect(attempt, mode, VersionPolicy::Standard, cancel.clone());
    }
    drop(stop_lock);
    if stop_error.is_some() {
        return Err("service_restart_failed".to_owned());
    }
    if let Some(error) = publish_error {
        return Err(error);
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(45);
    while std::time::Instant::now() < deadline {
        if m.disposed.load(Ordering::Acquire) {
            return Err("local_service_unavailable".to_owned());
        }
        if m.published_version.load(Ordering::Acquire) != before {
            return Ok(ReloadOutcome::Applied);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Err("service_restart_timeout".to_owned())
}
