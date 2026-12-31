//! Off-thread marketplace job executors: bounded read-only API calls, pinned installs, and
//! workspace-scoped enable/disable/uninstall/update checks.

use std::sync::{Arc, Mutex};

use crate::jobs::SettingsReply;

use super::api::{self, ApiClient, CancelToken, SearchCache};
use super::descriptor::HostFacts;
use super::http;
use super::install::{self, InstallApproval, InstallError, InstalledItem, ListingRef, WorkspaceScope};
use super::manage;
use super::model::Query;
use super::OpKind;
fn cache_lock(cache: &Arc<Mutex<SearchCache>>) -> std::sync::MutexGuard<'_, SearchCache> {
    cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub fn job_search(origin: &str, request_id: u64, query: Query, force_refresh: bool, allow_loopback_http: bool, cache: &Arc<Mutex<SearchCache>>, cancel: &CancelToken) -> SettingsReply {
    let normalized_origin = match api::normalize_origin(origin, allow_loopback_http) {
        Ok(origin) => origin,
        Err(error) => return SettingsReply::MarketplaceSearchLoaded { request_id, query, cache_hit: false, loaded: Err(error), manifest: None },
    };
    let key = query.cache_key(&normalized_origin);
    if !force_refresh {
        let guard = cache_lock(cache);
        if let Some(response) = guard.get_search(&key) {
            let manifest = guard.manifest_for(&normalized_origin);
            return SettingsReply::MarketplaceSearchLoaded { request_id, query, cache_hit: true, loaded: Ok(response), manifest };
        }
    }
    let transport = http::NativeTransport;
    let client = match ApiClient::new(&normalized_origin, &transport, allow_loopback_http) {
        Ok(client) => client,
        Err(error) => return SettingsReply::MarketplaceSearchLoaded { request_id, query, cache_hit: false, loaded: Err(error), manifest: None },
    };
    // Drop the cache guard before any network fetch/put; holding the mutex across the match arm
    // and re-locking it below would deadlock the marketplace job thread on a cache miss.
    let cached_manifest = {
        let guard = cache_lock(cache);
        guard.manifest_for(&normalized_origin)
    };
    let manifest = match cached_manifest {
        Some(manifest) => Some(manifest),
        None => match client.manifest(cancel) {
            Ok(manifest) => {
                cache_lock(cache).put_manifest(normalized_origin.clone(), manifest.clone());
                Some(manifest)
            }
            Err(_) => None,
        },
    };
    let loaded = client.search(&query, cancel);
    if let Ok(response) = &loaded {
        cache_lock(cache).put_search(key, response.clone());
    }
    SettingsReply::MarketplaceSearchLoaded { request_id, query, cache_hit: false, loaded, manifest }
}

pub fn job_load_installed(request_id: u64, scope: &WorkspaceScope) -> SettingsReply {
    SettingsReply::MarketplaceInstalledLoaded { request_id, result: install::load(scope).map(|state| state.items) }
}

pub fn job_descriptor(origin: &str, request_id: u64, listing_id: &str, version: Option<&str>, allow_loopback_http: bool, cancel: &CancelToken) -> SettingsReply {
    let transport = http::NativeTransport;
    let result = match ApiClient::new(origin, &transport, allow_loopback_http) {
        Ok(client) => client.descriptor(listing_id, version, cancel),
        Err(error) => Err(error),
    };
    SettingsReply::MarketplaceDescriptorLoaded { request_id, listing_id: listing_id.to_owned(), result }
}

#[allow(clippy::too_many_arguments)]
pub fn job_install(
    origin: &str,
    request_id: u64,
    scope: &WorkspaceScope,
    listing: &ListingRef,
    version: &str,
    expected_descriptor_sha256: &str,
    allow_replace: bool,
    expected_from_version: Option<&str>,
    allow_loopback_http: bool,
    cancel: &CancelToken,
) -> SettingsReply {
    let action = if allow_replace { OpKind::Update } else { OpKind::Install };
    let result = (|| -> Result<Option<InstalledItem>, InstallError> {
        let transport = http::NativeTransport;
        let client = ApiClient::new(origin, &transport, allow_loopback_http).map_err(|error| InstallError::new("network", error.user_message()))?;
        let fetched = client.descriptor(&listing.id, Some(version), cancel).map_err(|error| InstallError::new("descriptor_unavailable", error.user_message()))?;
        if !fetched.raw_sha256.eq_ignore_ascii_case(expected_descriptor_sha256) {
            return Err(InstallError::new("descriptor_changed", "The descriptor changed after approval; review it again before installing."));
        }
        let artifact = client.download(&fetched.descriptor.source, cancel).map_err(|error| InstallError::new("download_failed", error.user_message()))?;
        let facts = HostFacts::current(allow_loopback_http);
        let item = install::install(InstallApproval {
            scope,
            listing,
            expected_descriptor_sha256,
            fetched: &fetched,
            artifact: &artifact,
            facts: &facts,
            allow_replace,
            expected_from_version,
        })?;
        Ok(Some(item))
    })();
    SettingsReply::MarketplaceOperationFinished { request_id, action, listing_id: listing.id.clone(), result }
}

pub fn job_set_enabled(request_id: u64, scope: &WorkspaceScope, listing_id: &str, enabled: bool) -> SettingsReply {
    let action = if enabled { OpKind::Enable } else { OpKind::Disable };
    let result = manage::set_enabled(scope, listing_id, enabled).map(Some);
    SettingsReply::MarketplaceOperationFinished { request_id, action, listing_id: listing_id.to_owned(), result }
}

pub fn job_uninstall(request_id: u64, scope: &WorkspaceScope, listing_id: &str) -> SettingsReply {
    let result = manage::uninstall(scope, listing_id).map(|()| None);
    SettingsReply::MarketplaceOperationFinished { request_id, action: OpKind::Uninstall, listing_id: listing_id.to_owned(), result }
}

pub fn job_check_updates(origin: &str, request_id: u64, scope: &WorkspaceScope, allow_loopback_http: bool, cancel: &CancelToken) -> SettingsReply {
    let transport = http::NativeTransport;
    let facts = HostFacts::current(allow_loopback_http);
    SettingsReply::MarketplaceUpdatesChecked { request_id, result: manage::check_updates(&transport, scope, origin, allow_loopback_http, &facts, cancel) }
}

