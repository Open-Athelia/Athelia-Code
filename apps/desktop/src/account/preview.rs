//! Shared user-facing error copy and temporary memory-preview quit cleanup.

use std::time::Duration;

use super::http::{self, Endpoint};
use super::ownership::{live_clear_if, live_identity};

pub(super) fn friendly_error(code: &str) -> String {
    match code {
        "network_error" => "Could not reach the Athelia account server. Check your connection and try again.".to_owned(),
        "account_not_configured" | "origin_unconfigured" | "oauth_not_configured" => {
            "Athelia sign-in is unavailable because the configured account address is not a trusted HTTPS origin. Remove or correct ATHELIA_ACCOUNT_URL and ATHELIA_ACCOUNT_WEB_ORIGIN.".to_owned()
        }
        "not_found" => "The device credential was not found on the server; it may already be invalid. Check the account console if unsure.".to_owned(),
        "origin_changed" => "The configured Athelia account server changed. Sign in again.".to_owned(),
        "untrusted_browser_target" => "The configured account web address did not match the server's sign-in page. Check both app and server account origin settings.".to_owned(),
        "invalid_device_credential" => "The saved sign-in is no longer valid. Sign in again.".to_owned(),
        "credential_changed" => "The saved sign-in changed in another window. This view was signed out without changing the newer credential.".to_owned(),
        "credential_already_present" => "A sign-in is already saved for this Athelia account server. Sign out or revoke it before signing in again.".to_owned(),
        "stored_credential_invalid" => "The saved sign-in for this account server could not be read. Remove it in your system credential settings before signing in again.".to_owned(),
        "credential_storage_unavailable" => "This system's protected credential storage is unavailable, so no credential was saved.".to_owned(),
        "invalid_account_response" => "The Athelia account server returned an unexpected response. No account values were shown.".to_owned(),
        "account_exists" => "An account already uses that email. Sign in with the existing method; accounts are not merged automatically.".to_owned(),
        "access_denied" => "Sign-in was denied.".to_owned(),
        "local_broker_unavailable" | "task_unavailable" => "The account operation could not be started. Try again.".to_owned(),
        _ => format!("The Athelia account request failed ({code})."),
    }
}

/// Best-effort cleanup on normal app quit for the temporary memory-only preview. Revokes only the
/// exact live, identity-matched device credential so the site cascades its device-bound inference
/// key; durable mode does nothing so persistent sign-in survives quit. Bounded short timeout and
/// truthful log on failure; never targets another credential or reports success it did not get.
pub(crate) fn revoke_preview_device_on_quit() {
    if !http::memory_credentials_enabled() {
        return;
    }
    let Some(identity) = live_identity() else { return };
    let store = http::default_store();
    let record = match http::load_credential(&store, &identity.origin) {
        Ok(Some(record)) if record.matches(&identity) => record,
        Ok(_) => {
            eprintln!("opencode-rune: preview device close cleanup skipped: local credential changed or missing");
            return;
        }
        Err(_) => {
            eprintln!("opencode-rune: preview device close cleanup skipped: protected credential storage unavailable");
            return;
        }
    };
    let endpoint = Endpoint { origin: identity.origin.clone() };
    match http::revoke_remote_with_timeout(&endpoint, record.token(), Duration::from_secs(2)) {
        Ok(_) => {
            let _ = http::delete_credential_if_matches(&store, &identity, record.token());
            live_clear_if(&identity);
        }
        Err(error) => {
            eprintln!(
                "opencode-rune: preview device close cleanup did not complete ({}); sign in again and use Revoke this device or revoke from the account console if needed",
                friendly_error(&error)
            );
        }
    }
}
