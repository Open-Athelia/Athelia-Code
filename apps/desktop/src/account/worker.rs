//! Off-UI-thread account credential I/O and profile transfer helpers.

use super::http::{self, CredentialDelete, Credentials, Endpoint, RemoteRevoke};
use super::model::{CredentialIdentity, Profile};
use super::ownership::{live_clear_if, live_set, GrantGuard};
use super::RevokeSuccess;

pub(super) fn restore_grant(store: &Credentials, endpoint: &Endpoint) -> Result<Option<Profile>, String> {
    if !http::endpoint_is_current(endpoint) {
        return Err("origin_changed".to_owned());
    }
    let web_origin = http::configured_web_origin_for(endpoint);
    let Some(record) = http::load_credential(store, &endpoint.origin)? else {
        return Ok(None);
    };
    match http::fetch_profile(endpoint, web_origin.as_deref(), record.token()) {
        Ok(profile) => {
            if profile.identity.origin != endpoint.origin || profile.identity.user_id != record.user_id() || profile.identity.device_id != record.device_id() {
                return Err("stored_credential_invalid".to_owned());
            }
            match http::load_credential(store, &endpoint.origin)? {
                Some(current) if current.matches(&record.identity()) && current.token() == record.token() => {
                    live_set(&profile.identity);
                    Ok(Some(profile))
                }
                _ => Ok(None),
            }
        }
        Err(error) if error == "invalid_device_credential" => {
            match http::delete_credential_if_matches(store, &record.identity(), record.token())? {
                CredentialDelete::Deleted | CredentialDelete::Missing => {
                    live_clear_if(&record.identity());
                    Err("invalid_device_credential".to_owned())
                }
                CredentialDelete::Mismatch => Err("credential_changed".to_owned()),
            }
        }
        Err(error) => Err(error),
    }
}

pub(super) fn complete_grant(guard: &GrantGuard) -> Result<Profile, String> {
    let endpoint = guard.endpoint();
    let web_origin = guard.web_origin();
    let token = guard.token();
    let config_matches = || {
        http::endpoint_is_current(&endpoint) && http::configured_web_origin_for(&endpoint).as_deref() == Some(web_origin)
    };
    if !config_matches() {
        let _ = http::revoke_remote(&endpoint, token);
        return Err("origin_changed".to_owned());
    }
    let profile = match http::fetch_profile(&endpoint, Some(web_origin), token) {
        Ok(profile) => profile,
        Err(error) => {
            let _ = http::revoke_remote(&endpoint, token);
            return Err(error);
        }
    };
    if !config_matches() {
        let _ = http::revoke_remote(&endpoint, token);
        return Err("origin_changed".to_owned());
    }
    guard.bind_record(&profile.identity);
    if let Err(error) = http::create_credential(guard.store(), &profile.identity, token) {
        let _ = http::revoke_remote(&endpoint, token);
        return Err(error);
    }
    Ok(profile)
}

pub(super) fn refresh_grant(store: &Credentials, identity: &CredentialIdentity) -> Result<Profile, String> {
    let endpoint = Endpoint { origin: identity.origin.clone() };
    if !http::endpoint_is_current(&endpoint) {
        return Err("origin_changed".to_owned());
    }
    let Some(record) = http::load_credential(store, &identity.origin)? else {
        return Err("credential_changed".to_owned());
    };
    if !record.matches(identity) {
        return Err("credential_changed".to_owned());
    }
    let web_origin = http::configured_web_origin_for(&endpoint);
    match http::fetch_profile(&endpoint, web_origin.as_deref(), record.token()) {
        Ok(profile) if profile.identity == *identity => match http::load_credential(store, &identity.origin)? {
            Some(current) if current.matches(identity) && current.token() == record.token() => Ok(profile),
            _ => Err("credential_changed".to_owned()),
        },
        Ok(_) => Err("credential_changed".to_owned()),
        Err(error) if error == "invalid_device_credential" => match http::delete_credential_if_matches(store, identity, record.token()) {
            Ok(CredentialDelete::Deleted | CredentialDelete::Missing) => {
                live_clear_if(identity);
                Err(error)
            }
            Ok(CredentialDelete::Mismatch) => Err("credential_changed".to_owned()),
            Err(storage_error) => Err(storage_error),
        },
        Err(error) => Err(error),
    }
}

pub(super) fn revoke_grant(store: &Credentials, identity: &CredentialIdentity) -> Result<RevokeSuccess, String> {
    let endpoint = Endpoint { origin: identity.origin.clone() };
    if !http::endpoint_is_current(&endpoint) {
        return Err("origin_changed".to_owned());
    }
    let Some(record) = http::load_credential(store, &identity.origin)? else {
        return Err("credential_changed".to_owned());
    };
    if !record.matches(identity) {
        return Err("credential_changed".to_owned());
    }
    let remote = http::revoke_remote(&endpoint, record.token())?;
    let local_removed = match http::delete_credential_if_matches(store, identity, record.token()) {
        Ok(CredentialDelete::Deleted | CredentialDelete::Missing) => {
            live_clear_if(identity);
            true
        }
        Ok(CredentialDelete::Mismatch) => return Err("credential_changed".to_owned()),
        Err(_) => false,
    };
    Ok(RevokeSuccess { already_invalid: matches!(remote, RemoteRevoke::AlreadyInvalid), local_removed })
}

pub(super) fn sign_out_grant(store: &Credentials, identity: &CredentialIdentity) -> Result<bool, String> {
    let Some(record) = http::load_credential(store, &identity.origin)? else {
        live_clear_if(identity);
        return Ok(true);
    };
    if !record.matches(identity) {
        return Err("credential_changed".to_owned());
    }
    match http::delete_credential_if_matches(store, identity, record.token())? {
        CredentialDelete::Deleted | CredentialDelete::Missing => {
            live_clear_if(identity);
            Ok(true)
        }
        CredentialDelete::Mismatch => Err("credential_changed".to_owned()),
    }
}
