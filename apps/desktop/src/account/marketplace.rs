//! Workspace-scoped marketplace origin and account binding helpers.
//!
//! The read-only marketplace API lives on the configured account origin unless an explicit
//! `ATHELIA_MARKETPLACE_URL` overrides it (same strict HTTPS / isolated-loopback rules).
//! The account binding is an opaque in-memory value; the install engine hashes it before
//! storing anything in a workspace, so no raw account identity reaches workspace state.

use super::http;
use super::{ACCOUNT_SLOT, State};
use crate::App;

pub(crate) fn configured_marketplace_origin() -> Option<String> {
    let Some(value) = std::env::var_os("ATHELIA_MARKETPLACE_URL") else {
        return http::configured_endpoint().map(|endpoint| endpoint.origin);
    };
    let raw = value.to_str()?.trim().to_owned();
    if raw.is_empty() {
        return http::configured_endpoint().map(|endpoint| endpoint.origin);
    }
    if http::loopback_http_origin(&raw) && !http::isolated_testing_enabled() {
        return http::configured_endpoint().map(|endpoint| endpoint.origin);
    }
    http::canonical_origin(&raw)
}

pub(crate) fn marketplace_loopback_allowed() -> bool {
    http::isolated_testing_enabled()
}

/// `None` while signed out, restoring, or bound to another issuer origin.
pub(crate) fn marketplace_account_scope(s: &App) -> Option<String> {
    let account = s.kernel.slots.try_untracked(&ACCOUNT_SLOT)?;
    let profile = match &account.state {
        State::SignedIn { profile, .. } | State::Refreshing { profile } => profile,
        _ => return None,
    };
    let endpoint = http::configured_endpoint()?;
    (profile.identity.origin == endpoint.origin).then(|| format!("{}|{}", endpoint.origin, profile.identity.user_id))
}
