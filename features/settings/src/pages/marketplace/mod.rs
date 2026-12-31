//! Settings > Extensions > Marketplace: Discover / Installed / Updates.
//!
//! Browse is served by the website's read-only versioned API (paginated, bounded, static
//! keyword/filter/sort only; no AI, embeddings, personalization, inference or install actions on
//! the browse endpoint). Installation is a separate explicit flow: the user reviews a trusted,
//! versioned install descriptor pinned by the SHA-256 of its response bytes, then approves an
//! install/update that the headless engine applies only inside the authorized active workspace.

pub mod api;
pub mod archive;
pub mod descriptor;
pub mod http;
pub mod install;
pub mod model;
mod view;
mod review;
mod jobs;
pub mod manage;
mod prepare;
pub use view::{header_action, view};
pub use jobs::{job_check_updates, job_descriptor, job_install, job_load_installed, job_search, job_set_enabled, job_uninstall};

use std::sync::{Arc, Mutex};

use rune::{TextEdit, Tx};

use crate::host::SettingsHost;
use crate::jobs::{SettingsJob, SettingsReply, SettingsRequest};

use api::{CancelToken, FetchedDescriptor, SearchCache};
use descriptor::HostFacts;
use install::{InstalledItem, ListingRef, UpdateCheck, UpdateStatus, WorkspaceScope};
use model::{Entry, InstallKind, Manifest, PAGE_SIZE, Query, SearchResponse, Sort};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Discover,
    Installed,
    Updates,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpKind {
    Install,
    Update,
    Enable,
    Disable,
    Uninstall,
}

#[derive(Clone, Debug, Default)]
pub enum OperationState {
    #[default]
    Idle,
    Working {
        request_id: u64,
        action: OpKind,
        label: String,
    },
    Failed {
        message: String,
    },
}

impl OperationState {
    pub fn is_working(&self) -> bool {
        matches!(self, Self::Working { .. })
    }
}

#[derive(Clone, Debug, Default)]
pub enum BrowseState {
    #[default]
    Idle,
    Loading {
        request_id: u64,
    },
    Ready {
        query: Query,
        result: SearchResponse,
        cache_hit: bool,
    },
    Failed {
        query: Query,
        message: String,
    },
}

#[derive(Clone, Debug, Default)]
pub enum InstalledState {
    #[default]
    Unloaded,
    Loading {
        request_id: u64,
    },
    Ready {
        items: Vec<InstalledItem>,
    },
    Failed {
        message: String,
    },
}

#[derive(Clone, Debug, Default)]
pub enum UpdatesState {
    #[default]
    Idle,
    Loading {
        request_id: u64,
    },
    Ready {
        checks: Vec<UpdateCheck>,
    },
    Failed {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewAction {
    Install,
    Update { installed_version: String },
}

#[derive(Clone, Debug)]
pub enum ReviewStatus {
    Loading,
    Ready {
        fetched: Box<FetchedDescriptor>,
        host_error: Option<String>,
        missing_credentials: Vec<String>,
    },
    Unavailable(String),
}

#[derive(Clone, Debug)]
pub struct DescriptorReview {
    pub request_id: u64,
    pub listing_id: String,
    pub name: String,
    pub entry: Option<Entry>,
    pub action: ReviewAction,
    pub status: ReviewStatus,
}

pub struct State {
    pub tab: Tab,
    pub query: TextEdit,
    pub kind: String,
    pub category: String,
    pub ecosystem: String,
    pub compatibility: String,
    pub license: String,
    pub sort: Sort,
    pub offset: usize,
    request_seq: u64,
    browse_cancel: Option<CancelToken>,
    detail_cancel: Option<CancelToken>,
    pub browse: BrowseState,
    pub manifest: Option<Manifest>,
    pub review: Option<DescriptorReview>,
    pub operation: OperationState,
    pub installed: InstalledState,
    installed_key: String,
    pub updates: UpdatesState,
    pub notice: Option<(String, bool)>,
    pub uninstall_confirm: Option<String>,
    pub cache: Arc<Mutex<SearchCache>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            tab: Tab::Discover,
            query: TextEdit::new(""),
            kind: String::new(),
            category: String::new(),
            ecosystem: String::new(),
            compatibility: String::new(),
            license: String::new(),
            sort: Sort::default(),
            offset: 0,
            request_seq: 0,
            browse_cancel: None,
            detail_cancel: None,
            browse: BrowseState::Idle,
            manifest: None,
            review: None,
            operation: OperationState::Idle,
            installed: InstalledState::Unloaded,
            installed_key: String::new(),
            updates: UpdatesState::Idle,
            notice: None,
            uninstall_confirm: None,
            cache: Arc::new(Mutex::new(SearchCache::default())),
        }
    }
}

impl State {
    pub fn blur(&mut self) {
        self.query.focused = false;
    }

    fn next_seq(&mut self) -> u64 {
        self.request_seq = self.request_seq.wrapping_add(1);
        self.request_seq
    }

    fn query_at(&self, offset: usize) -> Query {
        Query {
            q: self.query.text.clone(),
            kind: self.kind.clone(),
            category: self.category.clone(),
            ecosystem: self.ecosystem.clone(),
            compatibility: self.compatibility.clone(),
            license: self.license.clone(),
            sort: self.sort,
            offset,
            limit: PAGE_SIZE,
        }
        .normalized()
    }
}

fn current_scope(s: &dyn SettingsHost) -> Option<(WorkspaceScope, String)> {
    let root = s
        .active_session_directory()
        .filter(|dir| !dir.trim().is_empty())
        .or_else(|| s.server_directory().filter(|dir| !dir.trim().is_empty()).map(str::to_owned))?;
    let account_scope = s.marketplace_account_scope();
    if account_scope.trim().is_empty() {
        return None;
    }
    let origin = s.marketplace_origin();
    let key = format!("{origin}|{root}|{account_scope}");
    Some((WorkspaceScope { root, account_scope }, key))
}

fn scope_unavailable_message(s: &dyn SettingsHost) -> String {
    if s.marketplace_account_scope().trim().is_empty() {
        "Sign in to an authorized Athelia account to install and manage marketplace entries.".to_owned()
    } else {
        "Open a local workspace to install and manage marketplace entries.".to_owned()
    }
}

/// Called whenever the Marketplace tab is shown or its sub-tab changes.
pub fn ensure_loaded(s: &mut dyn SettingsHost) {
    ensure_installed(s);
    let tab = s.settings_pages().extensions.marketplace.tab;
    match tab {
        Tab::Discover => ensure_discover(s),
        Tab::Updates => ensure_updates(s),
        Tab::Installed => {}
    }
}

/// Cancels in-flight browse/detail requests when leaving the Marketplace tab so stale replies
/// never render. Installed/operation jobs are short local/transactional tasks and finish normally.
pub fn on_tab_left(s: &mut dyn SettingsHost) {
    let st = &mut s.settings_pages_mut().extensions.marketplace;
    if let Some(token) = st.browse_cancel.take() {
        token.cancel();
    }
    if let Some(token) = st.detail_cancel.take() {
        token.cancel();
    }
    if matches!(st.browse, BrowseState::Loading { .. }) {
        st.browse = BrowseState::Idle;
    }
    if st.review.as_ref().is_some_and(|review| matches!(review.status, ReviewStatus::Loading)) {
        st.review = None;
    }
}

fn ensure_discover(s: &mut dyn SettingsHost) {
    if matches!(s.settings_pages().extensions.marketplace.browse, BrowseState::Idle) {
        start_search(s, 0, false);
    }
}

fn ensure_installed(s: &mut dyn SettingsHost) {
    load_installed(s, false);
}

fn load_installed(s: &mut dyn SettingsHost, force: bool) {
    let Some((scope, key)) = current_scope(s) else {
        let message = scope_unavailable_message(s);
        let st = &mut s.settings_pages_mut().extensions.marketplace;
        if st.installed_key != "unavailable" || !matches!(st.installed, InstalledState::Failed { .. }) {
            st.installed_key = "unavailable".to_owned();
            st.installed = InstalledState::Failed { message };
        }
        return;
    };
    {
        let st = &s.settings_pages().extensions.marketplace;
        if !force && st.installed_key == key && !matches!(st.installed, InstalledState::Unloaded | InstalledState::Failed { .. }) {
            return;
        }
    }
    let request_id = {
        let st = &mut s.settings_pages_mut().extensions.marketplace;
        st.installed_key = key;
        let request_id = st.next_seq();
        st.installed = InstalledState::Loading { request_id };
        request_id
    };
    s.spawn_job(SettingsJob::ActiveServer(SettingsRequest::MarketplaceLoadInstalled { request_id, scope }));
}

fn start_search(s: &mut dyn SettingsHost, offset: usize, force_refresh: bool) {
    let origin = s.marketplace_origin();
    if origin.trim().is_empty() {
        let st = &mut s.settings_pages_mut().extensions.marketplace;
        let query = st.query_at(offset);
        st.browse = BrowseState::Failed { query, message: "Marketplace origin is not configured for this build.".to_owned() };
        return;
    }
    let allow_loopback_http = s.marketplace_allow_loopback_http();
    let cache = Arc::clone(&s.settings_pages().extensions.marketplace.cache);
    let (request_id, query, cancel) = {
        let st = &mut s.settings_pages_mut().extensions.marketplace;
        if let Some(previous) = st.browse_cancel.take() {
            previous.cancel();
        }
        let query = st.query_at(offset);
        st.offset = query.offset;
        let request_id = st.next_seq();
        let cancel = CancelToken::new();
        st.browse_cancel = Some(cancel.clone());
        st.browse = BrowseState::Loading { request_id };
        st.notice = None;
        (request_id, query, cancel)
    };
    s.spawn_job(SettingsJob::ActiveServer(SettingsRequest::MarketplaceSearch {
        origin,
        request_id,
        query,
        force_refresh,
        allow_loopback_http,
        cache,
        cancel,
    }));
}

fn ensure_updates(s: &mut dyn SettingsHost) {
    let installed_ready = matches!(s.settings_pages().extensions.marketplace.installed, InstalledState::Ready { .. });
    if installed_ready && matches!(s.settings_pages().extensions.marketplace.updates, UpdatesState::Idle) {
        start_check_updates(s);
    }
}

fn start_check_updates(s: &mut dyn SettingsHost) {
    let origin = s.marketplace_origin();
    let Some((scope, _)) = current_scope(s) else {
        let message = scope_unavailable_message(s);
        s.settings_pages_mut().extensions.marketplace.updates = UpdatesState::Failed { message };
        return;
    };
    if origin.trim().is_empty() {
        s.settings_pages_mut().extensions.marketplace.updates = UpdatesState::Failed { message: "Marketplace origin is not configured for this build.".to_owned() };
        return;
    }
    let allow_loopback_http = s.marketplace_allow_loopback_http();
    let request_id = {
        let st = &mut s.settings_pages_mut().extensions.marketplace;
        let request_id = st.next_seq();
        st.updates = UpdatesState::Loading { request_id };
        request_id
    };
    s.spawn_job(SettingsJob::ActiveServer(SettingsRequest::MarketplaceCheckUpdates {
        origin,
        request_id,
        scope,
        allow_loopback_http,
        cancel: CancelToken::new(),
    }));
}

/// Starts an install (or update) from an approved descriptor review. The pinned descriptor hash
/// is re-checked by the job before any artifact is downloaded or extracted.
pub fn approve_install(s: &mut dyn SettingsHost, _tx: &mut Tx) {
    let origin = s.marketplace_origin();
    let allow_loopback_http = s.marketplace_allow_loopback_http();
    let Some((scope, _)) = current_scope(s) else {
        let message = scope_unavailable_message(s);
        s.settings_pages_mut().extensions.marketplace.operation = OperationState::Failed { message };
        return;
    };
    let Some((review, fetched)) = ({
        let st = &s.settings_pages().extensions.marketplace;
        st.review.as_ref().and_then(|review| match &review.status {
            ReviewStatus::Ready { fetched, host_error: None, .. } => Some((review.clone(), fetched.clone())),
            _ => None,
        })
    }) else {
        return;
    };
    let Some(kind) = InstallKind::parse(&fetched.descriptor.kind) else { return; };
    if review.entry.as_ref().is_some_and(|entry| entry.installable_kind() != Some(kind)) {
        return;
    }
    if let ReviewAction::Update { installed_version } = &review.action {
        let installed_ok = {
            let st = &s.settings_pages().extensions.marketplace;
            matches!(&st.installed, InstalledState::Ready { items } if items.iter().any(|item| item.listing_id == review.listing_id && item.version == *installed_version))
        };
        if !installed_ok {
            s.settings_pages_mut().extensions.marketplace.operation = OperationState::Failed { message: "The installed version changed; reload Installed and review the update again.".to_owned() };
            return;
        }
    }
    if origin.trim().is_empty() {
        s.settings_pages_mut().extensions.marketplace.operation = OperationState::Failed { message: "Marketplace origin is not configured for this build.".to_owned() };
        return;
    }
    let allow_replace = matches!(&review.action, ReviewAction::Update { .. });
    let expected_from_version = match &review.action {
        ReviewAction::Update { installed_version } => Some(installed_version.clone()),
        ReviewAction::Install => None,
    };
    let label = if allow_replace { format!("Updating {} to v{}...", review.name, fetched.descriptor.version) } else { format!("Installing {} v{}...", review.name, fetched.descriptor.version) };
    let listing = ListingRef { id: review.listing_id.clone(), kind, compatibility: kind.compatibility().to_owned(), portable: true };
    let request_id = {
        let st = &mut s.settings_pages_mut().extensions.marketplace;
        let request_id = st.next_seq();
        st.operation = OperationState::Working { request_id, action: if allow_replace { OpKind::Update } else { OpKind::Install }, label };
        st.notice = None;
        request_id
    };
    s.spawn_job(SettingsJob::ActiveServer(SettingsRequest::MarketplaceInstall {
        origin,
        request_id,
        scope,
        listing,
        version: fetched.descriptor.version.clone(),
        expected_descriptor_sha256: fetched.raw_sha256.clone(),
        allow_replace,
        expected_from_version,
        allow_loopback_http,
        cancel: CancelToken::new(),
    }));
}

pub fn set_enabled(s: &mut dyn SettingsHost, listing_id: &str, enabled: bool) {
    let Some((scope, _)) = current_scope(s) else {
        let message = scope_unavailable_message(s);
        s.settings_pages_mut().extensions.marketplace.operation = OperationState::Failed { message };
        return;
    };
    let label = if enabled { "Enabling..." } else { "Disabling..." };
    let request_id = {
        let st = &mut s.settings_pages_mut().extensions.marketplace;
        let request_id = st.next_seq();
        st.operation = OperationState::Working { request_id, action: if enabled { OpKind::Enable } else { OpKind::Disable }, label: label.to_owned() };
        st.notice = None;
        request_id
    };
    s.spawn_job(SettingsJob::ActiveServer(SettingsRequest::MarketplaceSetEnabled { request_id, scope, listing_id: listing_id.to_owned(), enabled }));
}

pub fn uninstall(s: &mut dyn SettingsHost, listing_id: &str) {
    let Some((scope, _)) = current_scope(s) else {
        let message = scope_unavailable_message(s);
        s.settings_pages_mut().extensions.marketplace.operation = OperationState::Failed { message };
        return;
    };
    let request_id = {
        let st = &mut s.settings_pages_mut().extensions.marketplace;
        let request_id = st.next_seq();
        st.operation = OperationState::Working { request_id, action: OpKind::Uninstall, label: "Removing...".to_owned() };
        st.uninstall_confirm = None;
        st.notice = None;
        request_id
    };
    s.spawn_job(SettingsJob::ActiveServer(SettingsRequest::MarketplaceUninstall { request_id, scope, listing_id: listing_id.to_owned() }));
}

/// Opens the metadata detail panel and (when installable) requests the separate trusted
/// install descriptor. Unsupported DSH/Pi entries never fetch a descriptor.
pub fn open_detail(s: &mut dyn SettingsHost, entry: Entry) {
    let installable = entry.installable_kind();
    let listing_id = entry.id.clone();
    let origin = s.marketplace_origin();
    if let Some(kind) = installable {
        if origin.trim().is_empty() {
            let st = &mut s.settings_pages_mut().extensions.marketplace;
            st.review = Some(DescriptorReview {
                request_id: 0,
                listing_id,
                name: entry.name.clone(),
                entry: Some(entry),
                action: ReviewAction::Install,
                status: ReviewStatus::Unavailable("Marketplace origin is not configured for this build.".to_owned()),
            });
            return;
        }
        let allow_loopback_http = s.marketplace_allow_loopback_http();
        let (request_id, cancel) = {
            let st = &mut s.settings_pages_mut().extensions.marketplace;
            if let Some(previous) = st.detail_cancel.take() {
                previous.cancel();
            }
            let request_id = st.next_seq();
            let cancel = CancelToken::new();
            st.detail_cancel = Some(cancel.clone());
            st.review = Some(DescriptorReview {
                request_id,
                listing_id: listing_id.clone(),
                name: entry.name.clone(),
                entry: Some(entry),
                action: ReviewAction::Install,
                status: ReviewStatus::Loading,
            });
            (request_id, cancel)
        };
        let _ = kind;
        s.spawn_job(SettingsJob::ActiveServer(SettingsRequest::MarketplaceFetchDescriptor {
            origin,
            request_id,
            listing_id,
            version: None,
            allow_loopback_http,
            cancel,
        }));
    } else {
        let st = &mut s.settings_pages_mut().extensions.marketplace;
        st.review = Some(DescriptorReview {
            request_id: 0,
            listing_id,
            name: entry.name.clone(),
            entry: Some(entry),
            action: ReviewAction::Install,
            status: ReviewStatus::Unavailable("This entry is not installable on Athelia Code (DSH/Pi/unknown or non-portable entries stay metadata-only).".to_owned()),
        });
    }
}

/// Starts update review for an installed entry: fetches the exact latest approved descriptor and
/// requires fresh approval before installing.
pub fn review_update(s: &mut dyn SettingsHost, check: &UpdateCheck) {
    let UpdateStatus::Available { latest_version, .. } = &check.status else { return; };
    if InstallKind::parse(&check.kind).is_none() {
        return;
    }
    let origin = s.marketplace_origin();
    let listing_id = check.listing_id.clone();
    if origin.trim().is_empty() {
        s.settings_pages_mut().extensions.marketplace.notice = Some(("Marketplace origin is not configured for this build.".to_owned(), true));
        return;
    }
    let allow_loopback_http = s.marketplace_allow_loopback_http();
    let (request_id, cancel) = {
        let st = &mut s.settings_pages_mut().extensions.marketplace;
        if let Some(previous) = st.detail_cancel.take() {
            previous.cancel();
        }
        let request_id = st.next_seq();
        let cancel = CancelToken::new();
        st.detail_cancel = Some(cancel.clone());
        st.review = Some(DescriptorReview {
            request_id,
            listing_id: listing_id.clone(),
            name: check.name.clone(),
            entry: None,
            action: ReviewAction::Update { installed_version: check.installed_version.clone() },
            status: ReviewStatus::Loading,
        });
        (request_id, cancel)
    };
    s.spawn_job(SettingsJob::ActiveServer(SettingsRequest::MarketplaceFetchDescriptor {
        origin,
        request_id,
        listing_id,
        version: Some(latest_version.clone()),
        allow_loopback_http,
        cancel,
    }));
}

pub fn close_detail(s: &mut dyn SettingsHost) {
    let st = &mut s.settings_pages_mut().extensions.marketplace;
    if let Some(token) = st.detail_cancel.take() {
        token.cancel();
    }
    st.review = None;
    st.notice = None;
    if matches!(st.operation, OperationState::Failed { .. }) {
        st.operation = OperationState::Idle;
    }
}

pub fn reset_filters(s: &mut dyn SettingsHost) {
    {
        let st = &mut s.settings_pages_mut().extensions.marketplace;
        st.query = TextEdit::new("");
        st.kind.clear();
        st.category.clear();
        st.ecosystem.clear();
        st.compatibility.clear();
        st.license.clear();
        st.sort = Sort::Relevance;
    }
    start_search(s, 0, false);
}

// ── Job execution (off the UI thread) ───────────────────────────────────────────────────────

// ── Replies applied on the UI thread ────────────────────────────────────────────────────────

pub fn apply_reply(host: &mut dyn SettingsHost, reply: SettingsReply, tx: &mut Tx) {
    match reply {
        SettingsReply::MarketplaceSearchLoaded { request_id, query, cache_hit, loaded, manifest } => {
            let st = &mut host.settings_pages_mut().extensions.marketplace;
            if !matches!(st.browse, BrowseState::Loading { request_id: current } if current == request_id) {
                return;
            }
            tx.instant();
            if let Some(manifest) = manifest {
                st.manifest = Some(manifest);
            }
            st.browse_cancel = None;
            st.browse = match loaded {
                Ok(result) => BrowseState::Ready { query, result, cache_hit },
                Err(error) => BrowseState::Failed { query, message: error.user_message() },
            };
        }
        SettingsReply::MarketplaceInstalledLoaded { request_id, result } => {
            let reload_updates = {
                let st = &mut host.settings_pages_mut().extensions.marketplace;
                if !matches!(st.installed, InstalledState::Loading { request_id: current } if current == request_id) {
                    return;
                }
                tx.instant();
                st.installed = match result {
                    Ok(items) => InstalledState::Ready { items },
                    Err(error) => InstalledState::Failed { message: error.line() },
                };
                matches!(st.installed, InstalledState::Ready { .. })
                    && st.tab == Tab::Updates
                    && matches!(st.updates, UpdatesState::Idle)
            };
            if reload_updates {
                start_check_updates(host);
            }
        }
        SettingsReply::MarketplaceDescriptorLoaded { request_id, listing_id, result } => {
            let allow_loopback_http = host.marketplace_allow_loopback_http();
            let entry_kind = {
                let st = &mut host.settings_pages_mut().extensions.marketplace;
                let Some(review) = st.review.as_mut() else { return };
                if review.request_id != request_id || review.listing_id != listing_id {
                    return;
                }
                tx.instant();
                let entry_kind = review.entry.as_ref().and_then(Entry::installable_kind);
                review.status = match result {
                    Err(error) => ReviewStatus::Unavailable(error.user_message()),
                    Ok(fetched) => {
                        let mut host_error = fetched.descriptor.validate(&HostFacts::current(allow_loopback_http), Some(listing_id.as_str())).err();
                        if let Some(kind) = entry_kind {
                            if InstallKind::parse(&fetched.descriptor.kind) != Some(kind) {
                                host_error = Some("The install descriptor kind does not match the catalog entry type.".to_owned());
                            }
                        } else if review.entry.is_some() {
                            host_error = Some("This catalog entry is not installable.".to_owned());
                        }
                        let missing_credentials = fetched
                            .descriptor
                            .credentials
                            .iter()
                            .filter(|credential| credential.required && std::env::var_os(&credential.name).is_none())
                            .map(|credential| credential.name.clone())
                            .collect();
                        ReviewStatus::Ready { fetched: Box::new(fetched), host_error, missing_credentials }
                    }
                };
                entry_kind
            };
            let _ = entry_kind;
            host.settings_pages_mut().extensions.marketplace.detail_cancel = None;
        }
        SettingsReply::MarketplaceOperationFinished { request_id, action, listing_id, result } => {
            let mut reload_installed = false;
            let mut reload_updates = false;
            {
                let st = &mut host.settings_pages_mut().extensions.marketplace;
                if !matches!(&st.operation, OperationState::Working { request_id: current, .. } if *current == request_id) {
                    return;
                }
                tx.instant();
                match result {
                    Ok(item) => {
                        st.operation = OperationState::Idle;
                        st.notice = Some((
                            match action {
                                OpKind::Install => format!("Installed {} {}.", item.as_ref().map(|i| i.name.as_str()).unwrap_or(listing_id.as_str()), item.as_ref().map(|i| i.version.as_str()).unwrap_or("")),
                                OpKind::Update => format!("Updated {} to {}.", item.as_ref().map(|i| i.name.as_str()).unwrap_or(listing_id.as_str()), item.as_ref().map(|i| i.version.as_str()).unwrap_or("")),
                                OpKind::Enable => format!("Enabled {}.", item.as_ref().map(|i| i.name.as_str()).unwrap_or(listing_id.as_str())),
                                OpKind::Disable => format!("Disabled {}.", item.as_ref().map(|i| i.name.as_str()).unwrap_or(listing_id.as_str())),
                                OpKind::Uninstall => "Uninstalled the marketplace entry and left user files untouched.".to_owned(),
                            },
                            false,
                        ));
                        if matches!(action, OpKind::Install | OpKind::Update) {
                            st.review = None;
                            if let Some(token) = st.detail_cancel.take() {
                                token.cancel();
                            }
                        }
                        reload_installed = true;
                        reload_updates = true;
                    }
                    Err(error) => {
                        st.operation = OperationState::Failed { message: error.line() };
                        if let Some(review) = st.review.as_mut() {
                            if matches!(error.code, "descriptor_changed" | "descriptor_rejected" | "descriptor_unavailable" | "integrity_mismatch") {
                                review.status = ReviewStatus::Unavailable(error.line());
                            }
                        }
                        reload_installed = matches!(action, OpKind::Install | OpKind::Update | OpKind::Uninstall);
                    }
                }
            }
            if reload_installed {
                load_installed(host, true);
            }
            if reload_updates {
                let st = &mut host.settings_pages_mut().extensions.marketplace;
                if matches!(st.updates, UpdatesState::Ready { .. } | UpdatesState::Failed { .. }) {
                    st.updates = UpdatesState::Idle;
                }
                if st.tab == Tab::Updates {
                    ensure_updates(host);
                }
            }
        }
        SettingsReply::MarketplaceUpdatesChecked { request_id, result } => {
            let st = &mut host.settings_pages_mut().extensions.marketplace;
            if !matches!(st.updates, UpdatesState::Loading { request_id: current } if current == request_id) {
                return;
            }
            tx.instant();
            st.updates = match result {
                Ok(checks) => UpdatesState::Ready { checks },
                Err(error) => UpdatesState::Failed { message: error.line() },
            };
        }
        _ => {}
    }
}

pub fn search(s: &mut dyn SettingsHost, offset: usize) {
    start_search(s, offset, false);
}

pub fn reload_search(s: &mut dyn SettingsHost) {
    let offset = s.settings_pages().extensions.marketplace.offset;
    start_search(s, offset, true);
}

pub fn check_updates(s: &mut dyn SettingsHost) {
    start_check_updates(s);
}

pub fn retry_installed(s: &mut dyn SettingsHost) {
    load_installed(s, true);
}

pub fn select_tab(s: &mut dyn SettingsHost, tab: Tab) {
    {
        let st = &mut s.settings_pages_mut().extensions.marketplace;
        if st.tab != tab {
            st.tab = tab;
            st.notice = None;
        }
    }
    ensure_loaded(s);
}
