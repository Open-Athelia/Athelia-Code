//! Ownership guard for one browser-approved device grant and the process-local live-account
//! marker shared by the app's windows.
//!
//! A [`GrantGuard`] is created when the token poll returns an approved grant and travels with that
//! grant through the completion worker, its delivered event and the queued UI callback. It is
//! disarmed only by [`GrantGuard::accept`] after the owning window accepts the profile into
//! `SignedIn` with the matching generation and canonical issuer origin. Every other path — a
//! stale/cancelled completion, changed configuration, dropped queued callback or closed window —
//! drops the guard armed and spawns off-UI-thread cleanup that compare-deletes the exact
//! origin-scoped record it created and best-effort revokes its token. Cleanup never deletes a
//! different record and only clears the live marker when it still names the same identity.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use super::http::{self, Credentials, Endpoint};
use super::model::CredentialIdentity;

struct Ownership {
    store: Credentials,
    origin: String,
    web_origin: String,
    token: String,
    record: Mutex<Option<CredentialIdentity>>,
    armed: AtomicBool,
}

/// Owns one approved grant until the UI accepts it. Not `Clone`: exactly one guard travels from
/// approval to the accepted transition, so no path can disarm or drop another path's grant.
pub(super) struct GrantGuard {
    inner: Arc<Ownership>,
}

impl GrantGuard {
    pub(super) fn approved(store: Credentials, origin: String, web_origin: String, token: String) -> Self {
        Self {
            inner: Arc::new(Ownership {
                store,
                origin,
                web_origin,
                token,
                record: Mutex::new(None),
                armed: AtomicBool::new(true),
            }),
        }
    }

    pub(super) fn endpoint(&self) -> Endpoint {
        Endpoint { origin: self.inner.origin.clone() }
    }

    pub(super) fn web_origin(&self) -> &str {
        &self.inner.web_origin
    }

    pub(super) fn token(&self) -> &str {
        &self.inner.token
    }

    pub(super) fn store(&self) -> &Credentials {
        &self.inner.store
    }

    pub(super) fn is_armed(&self) -> bool {
        self.inner.armed.load(Ordering::Acquire)
    }

    /// Records the exact credential this grant created so cleanup can compare-delete it without
    /// touching any newer record.
    pub(super) fn bind_record(&self, identity: &CredentialIdentity) {
        *self.inner.record.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(identity.clone());
    }

    /// The UI accepted this grant into `SignedIn`; nothing is left to clean up. The guard is
    /// consumed and its drop sees the disarmed flag.
    pub(super) fn accept(self) {
        self.inner.armed.store(false, Ordering::Release);
    }
}

impl Drop for GrantGuard {
    fn drop(&mut self) {
        if !self.inner.armed.swap(false, Ordering::AcqRel) {
            return;
        }
        let worker = Arc::clone(&self.inner);
        if rune::task::spawn("athelia-account-cleanup", move || cleanup_owned(&worker)).is_err() {
            let worker = Arc::clone(&self.inner);
            let _ = std::thread::Builder::new()
                .name("athelia-account-cleanup".into())
                .spawn(move || cleanup_owned(&worker));
        }
    }
}

/// Off-UI-thread cleanup for a grant that was never accepted. `delete_credential_if_matches`
/// removes only the exact origin/user/device/token record this grant created; the remote revoke
/// uses only this grant's token and is best-effort. The live marker is cleared only if it still
/// names this exact identity, so a different account signed in meanwhile is untouched.
fn cleanup_owned(ownership: &Ownership) {
    let endpoint = Endpoint { origin: ownership.origin.clone() };
    let identity = ownership.record.lock().unwrap_or_else(|poison| poison.into_inner()).clone();
    if let Some(identity) = identity.as_ref() {
        let _ = http::delete_credential_if_matches(&ownership.store, identity, &ownership.token);
        live_clear_if(identity);
    }
    let _ = http::revoke_remote(&endpoint, &ownership.token);
}

/// Process-local marker naming the credential the app's windows may display. It is updated only
/// on verified storage transitions (restore/accept/delete) and checked with an in-memory mutex in
/// the per-frame tick — the OS credential store is never polled per frame.
static LIVE: Mutex<Option<CredentialIdentity>> = Mutex::new(None);

fn live_lock() -> MutexGuard<'static, Option<CredentialIdentity>> {
    LIVE.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub(super) fn live_matches(identity: &CredentialIdentity) -> bool {
    live_lock().as_ref() == Some(identity)
}

pub(super) fn live_identity() -> Option<CredentialIdentity> {
    live_lock().clone()
}

pub(super) fn live_set(identity: &CredentialIdentity) {
    *live_lock() = Some(identity.clone());
}

/// Clears the marker only when it still names `identity`; a newer sign-in's marker is never
/// cleared by a stale window's cleanup or delete.
pub(super) fn live_clear_if(identity: &CredentialIdentity) {
    let mut live = live_lock();
    if live.as_ref() == Some(identity) {
        *live = None;
    }
}
