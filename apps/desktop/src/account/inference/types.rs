//! Explicit state, events, actions and effects for the opt-in Athelia inference connection.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use opencode_plugin_runtime::secrets::{Credentials, SecretValue};

use crate::account::http::{self, Endpoint};
use crate::account::model::{CredentialIdentity, Profile};
use crate::account::ownership::GrantGuard;

use super::contract::KeyMetadata;
use super::oauth::{self, BrowserCompletion, BrowserFlow};
use super::store::StoredInference;

pub(super) const CHECK_INTERVAL_MS: i64 = 300_000;
pub(super) const BUSY_RETRY_MS: i64 = 1_500;
pub(super) const BLOCKED_PROVIDER_RETRY_MS: i64 = 2_000;
pub(super) const BLOCKED_OFFLINE_RETRY_MS: i64 = 10_000;
pub(super) const RELOAD_RETRY_MS: i64 = 1_500;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ConnectedKey {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) prefix: String,
    pub(super) created_at_ms: i64,
    pub(super) device_credential_id: String,
    pub(super) models: Vec<String>,
}

impl ConnectedKey {
    pub(super) fn from_record(record: &StoredInference) -> Self {
        Self {
            id: record.key.id.clone(),
            name: record.key.name.clone(),
            prefix: record.key.prefix.clone(),
            created_at_ms: record.key.created_at_ms,
            device_credential_id: record.device_credential_id.clone(),
            models: record.models.clone(),
        }
    }

    pub(super) fn metadata(&self) -> KeyMetadata {
        KeyMetadata { id: self.id.clone(), name: self.name.clone(), prefix: self.prefix.clone(), created_at_ms: self.created_at_ms }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ApplyOutcome {
    Applied,
    Busy,
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BlockKind {
    ProviderUnavailable,
    Offline,
}

impl BlockKind {
    pub(super) fn retry_ms(self) -> i64 {
        match self {
            Self::ProviderUnavailable => BLOCKED_PROVIDER_RETRY_MS,
            Self::Offline => BLOCKED_OFFLINE_RETRY_MS,
        }
    }

    pub(super) fn message(self) -> &'static str {
        match self {
            Self::ProviderUnavailable => "Athelia setup is waiting for the local workspace provider. Choose Retry setup; you do not need to sign in again.",
            Self::Offline => "Could not verify the Athelia connection with the server. Check your connection and retry.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReloadState {
    Synced,
    Pending { next_check_ms: i64 },
    Running,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ApplyStage {
    Reloading,
    WaitingForIdle { next_check_ms: i64 },
}

pub(super) struct CleanupInner {
    pub(super) armed: AtomicBool,
    pub(super) store: Credentials,
    pub(super) record: StoredInference,
    pub(super) raw: SecretValue,
    pub(super) read_token: SecretValue,
}

/// Cleans the saved inference key and best-effort revokes it if a prepared connection is dropped
/// before the UI accepts it (window closed, stale generation, or config/account change). A failed
/// local provider apply is accepted into the retryable Blocked state instead of dropped here.
pub(super) struct InferenceCleanup {
    inner: Arc<CleanupInner>,
}

impl std::fmt::Debug for InferenceCleanup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("InferenceCleanup")
    }
}

impl InferenceCleanup {
    pub(super) fn new(store: Credentials, record: StoredInference, raw: SecretValue, read_token: SecretValue) -> Self {
        Self {
            inner: Arc::new(CleanupInner { armed: AtomicBool::new(true), store, record, raw, read_token }),
        }
    }

    pub(super) fn accept(self) {
        self.inner.armed.store(false, Ordering::Release);
    }
}

impl Drop for InferenceCleanup {
    fn drop(&mut self) {
        if !self.inner.armed.swap(false, Ordering::AcqRel) {
            return;
        }
        let inner = Arc::clone(&self.inner);
        if rune::task::spawn("athelia-inference-cleanup", move || super::worker::cleanup_dropped(&inner)).is_err() {
            let inner = Arc::clone(&self.inner);
            let _ = std::thread::Builder::new()
                .name("athelia-inference-cleanup".into())
                .spawn(move || super::worker::cleanup_dropped(&inner));
        }
    }
}

pub(super) struct PreparedInference {
    pub(super) identity: CredentialIdentity,
    pub(super) key: ConnectedKey,
    pub(super) cleanup: InferenceCleanup,
    pub(super) completion: Arc<BrowserCompletion>,
}

pub(super) struct PreparedAccount {
    pub(super) profile: Profile,
    pub(super) guard: GrantGuard,
}

pub(super) struct ExchangeReady {
    pub(super) inference: PreparedInference,
    pub(super) apply: ApplyOutcome,
}

pub(super) struct ExchangeOutcome {
    pub(super) account: Option<PreparedAccount>,
    pub(super) result: Result<ExchangeReady, String>,
}

pub(super) enum RestoreOutcome {
    Connected { identity: CredentialIdentity, key: ConnectedKey },
    Disconnected { notice: Option<String>, reload_pending: bool },
    Blocked { identity: CredentialIdentity, key: ConnectedKey, kind: BlockKind },
    AccountInvalid,
}

pub(super) enum ReconcileOutcome {
    StillConnected,
    Revoked { cleared: bool },
    AccountInvalid,
    Unavailable { kind: BlockKind },
}

pub(super) enum State {
    Checking,
    Restoring { identity: Option<CredentialIdentity> },
    Disconnected { notice: Option<String>, reload: ReloadState },
    StartingBrowser { identity: Option<CredentialIdentity> },
    WaitingBrowser { flow: BrowserFlow, stop: Arc<AtomicBool> },
    Exchanging { id: u64, completion: Arc<BrowserCompletion> },
    Applying { pending: PreparedInference, stage: ApplyStage },
    Connected { identity: CredentialIdentity, key: ConnectedKey, notice: Option<String>, next_check_ms: i64 },
    Blocked { identity: CredentialIdentity, key: ConnectedKey, kind: BlockKind, notice: Option<String>, next_check_ms: i64 },
    Disconnecting { identity: CredentialIdentity, key: ConnectedKey },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Dialog {
    #[default]
    Closed,
    Open,
}

pub(super) struct Inference {
    pub(super) state: State,
    pub(super) dialog: Dialog,
    pub(super) generation: u64,
    pub(super) next_flow: u64,
    /// One-shot website handoff intent waiting for startup account restore/settling.
    pub(super) deep_link_connect: bool,
}

impl Default for Inference {
    fn default() -> Self {
        Self { state: State::Checking, dialog: Dialog::Closed, generation: 0, next_flow: 1, deep_link_connect: false }
    }
}

pub(super) enum Event {
    Tick { now_ms: i64 },
    Open,
    Continue { identity: Option<CredentialIdentity> },
    Close,
    Cancel,
    Disconnect,
    Rejected { message: String },
    AccountSettled { identity: Option<CredentialIdentity> },
    StartResult { id: u64, result: Result<oauth::BrowserStart, String> },
    Callback { id: u64, outcome: oauth::CallbackOutcome },
    ExchangeResult { id: u64, origin: String, web_origin: String, outcome: ExchangeOutcome },
    ApplyResult { id: u64, result: Result<ApplyOutcome, String> },
    RestoreResult { id: u64, result: RestoreOutcome },
    ReconcileResult { id: u64, result: ReconcileOutcome },
    DisconnectResult { id: u64, result: Result<bool, String> },
    ReloadResult { id: u64, result: Result<ApplyOutcome, String> },
    AccountChanged,
}

pub(super) enum Action {
    StartBrowser { id: u64, identity: Option<CredentialIdentity> },
    Exchange { id: u64, flow: BrowserFlow, code: String },
    ApplyPending { id: u64, identity: CredentialIdentity },
    Restore { id: u64, identity: Option<CredentialIdentity> },
    Reconcile { id: u64, identity: CredentialIdentity, key: ConnectedKey },
    Disconnect { id: u64, identity: CredentialIdentity },
    ReloadManaged { id: u64 },
}

pub(super) enum Effect {
    Run(Action),
    OpenBrowser(String),
    WakeAtMs(i64),
    TriggerAccountRefresh,
    AcceptCleanup(InferenceCleanup),
    DiscardCleanup(InferenceCleanup),
}

pub(super) fn endpoint_for_origin(origin: &str) -> Endpoint {
    Endpoint { origin: origin.to_owned() }
}

pub(super) fn origin_current(origin: &str) -> bool {
    http::origin_is_current(origin)
}

pub(super) fn notice_for(code: &str) -> String {
    match code {
        "access_denied" => "Athelia connection was declined in the browser.".to_owned(),
        "state_mismatch" | "invalid_callback" | "invalid_method" => "The browser callback could not be verified. Start again.".to_owned(),
        "authorization_timed_out" | "local_listener_unavailable" => "The browser sign-in timed out or could not start. Start again.".to_owned(),
        "cancelled" => "Browser connection was cancelled.".to_owned(),
        "user_mismatch" | "identity_changed" | "inference_identity_mismatch" => "The Athelia account changed during connection. Start again.".to_owned(),
        "invalid_grant" | "invalid_grant_response" | "invalid_inference_response" => "The Athelia server returned an invalid connection response. Nothing was saved.".to_owned(),
        "invalid_parent" | "parent_revoked" | "invalid_device_credential" => "The Athelia sign-in is no longer valid. Sign in again.".to_owned(),
        "provider_conflict" => "An existing provider named Athelia is configured. It was not overwritten. Remove or rename it, then choose Retry setup; you do not need to sign in again.".to_owned(),
        "config_invalid" => "The existing local workspace configuration is not valid for adding Athelia. Correct or remove it, then choose Retry setup; you do not need to sign in again.".to_owned(),
        "provider_not_ready" => "Athelia could not confirm the local workspace provider became ready in time. Choose Retry setup; your sign-in was kept and you do not need to sign in again.".to_owned(),
        "provider_check_failed" => "Athelia could not read the local workspace provider status. Choose Retry setup; your sign-in was kept. If it repeats, restart Athelia from its complete verified package.".to_owned(),
        "cli_unavailable" => "Athelia could not find or start its bundled local workspace CLI (opencode-cli). Reopen Athelia from its complete verified package with opencode-cli beside athelia.exe, then choose Retry setup; you do not need to sign in again.".to_owned(),
        "managed_service_required" | "managed_service_unavailable" | "local_service_unavailable" => "Athelia could not reach its managed local workspace service. Reopen Athelia from its complete verified package, then choose Retry setup; you do not need to sign in again.".to_owned(),
        "service_version_mismatch" => "The running local workspace service uses a different CLI version than this Athelia build. Close the older service, reopen Athelia from its complete verified package, then choose Retry setup.".to_owned(),
        "service_restart_timeout" | "service_restart_failed" => "The local workspace service could not restart to apply Athelia. Wait for running work to finish, then choose Retry setup; you do not need to sign in again.".to_owned(),
        "activity_unavailable" => "Athelia could not check whether a local workspace response is still running. Wait for it to finish, then choose Retry setup; you do not need to sign in again.".to_owned(),
        "credential_already_present" | "credential_changed" => {
            "The Athelia account changed while connecting. Start again.".to_owned()
        }
        "account_checking" => "The Athelia account is still loading. Try again in a moment.".to_owned(),
        "inference_missing" => "The saved Athelia connection is no longer available. Reconnect in your browser.".to_owned(),
        "task_unavailable" => "The connection operation could not be started. Try again.".to_owned(),
        "inference_record_too_large" | "stored_inference_invalid" => {
            "The saved Athelia connection could not be used. Reconnect in your browser.".to_owned()
        }
        "network_error" => "Could not reach the Athelia server. Check your connection and try again.".to_owned(),
        "origin_unconfigured" | "account_not_configured" => "Athelia sign-in is unavailable because the configured account address is not a trusted HTTPS origin. Remove or correct ATHELIA_ACCOUNT_URL and ATHELIA_ACCOUNT_WEB_ORIGIN.".to_owned(),
        "origin_changed" => "The configured Athelia account changed. Start again.".to_owned(),
        "inference_unsupported" => "This Athelia server does not support desktop inference connection yet. Connection is unavailable.".to_owned(),
        "revoked" | "expired" => "The Athelia inference connection was revoked or expired. Reconnect to continue.".to_owned(),
        "credential_storage_unavailable" => "Protected credential storage is unavailable. No connection was saved.".to_owned(),
        "models_unavailable" => "No Athelia models were reported for this connection. Connection was not enabled.".to_owned(),
        _ => format!("Athelia connection failed ({code})."),
    }
}
