//! Opt-in Athelia inference connection with explicit browser OAuth + combined consent.
//!
//! Sign-in is never silent: an explicit `Continue in browser` opens the system browser, the
//! website authenticates the account and asks for one clear read + inference consent, then
//! redirects to an ephemeral IPv4 loopback listener with a one-time code + state. Native verifies
//! PKCE S256 and state, exchanges the code server-to-server for a read credential and a separate
//! device-bound gateway key, stores the gateway key only in the OS credential slot, and injects
//! the provider only through the managed sidecar child environment.

pub(crate) mod contract;
pub(crate) use contract::MEMORY_ACCOUNT_SCOPE_ENV;
mod oauth;
mod sidecar_env;
mod step;
mod store;
mod types;
mod view;
mod worker;

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::time::Duration;

use opencode_kernel::{Feature, KernelBuilder, OverlayRegistration, Slot};
use opencode_kit::client::Write;
use opencode_kit::model::{Delivery, ModelRef};
use rune::Tx;

use crate::App;
use crate::account::http::{self, Endpoint};
use crate::pickers::PickerHost as _;

use contract::{DESKTOP_AUTHORIZE_PATH, PROVIDER_ID};
use types::*;

pub(crate) use view::{required_banner, settings_section, welcome};

pub(crate) const CONNECT_OVERLAY_ID: &str = "overlay.athelia-connect";

static INFERENCE_SLOT: Slot<Inference> = Slot::new();

pub(super) const CARD_KEY: &str = "athelia-connect-card";

pub(crate) struct InferenceFeature;

impl Feature<App> for InferenceFeature {
    fn id(&self) -> &'static str {
        "feature.athelia-inference"
    }

    fn register(&self, builder: &mut KernelBuilder<App>) {
        builder.register_slot(&INFERENCE_SLOT);
        builder.register_overlay(
            OverlayRegistration::<App>::new(CONNECT_OVERLAY_ID)
                .with_render(crate::overlays::layer::ACTION_DIALOG, view::dialog)
                .with_dismiss(|s, tx| close_connect(s, tx)),
        );
        builder.schedule(crate::tick::stage::REACT_STATUS, "athelia.inference.poll", |s, _, tx| poll(s, tx));
        builder.add_close("athelia.inference.close", |s| {
            if let Some(inf) = s.kernel.slots.try_get_mut(&INFERENCE_SLOT)
                && let State::WaitingBrowser { stop, .. } = &inf.state
            {
                stop.store(true, Ordering::SeqCst);
            }
        });
    }
}

fn allowed_authorize_url(url: &str) -> bool {
    let Some(web_origin) = http::configured_web_origin() else { return false };
    let Ok(parsed) = url::Url::parse(url) else { return false };
    parsed.origin().ascii_serialization() == web_origin && parsed.path() == DESKTOP_AUTHORIZE_PATH && parsed.fragment().is_none() && parsed.query().is_some()
}

fn apply_event(s: &mut App, tx: &mut Tx, event: Event) {
    let was_connected = is_connected(s);
    let event = match event {
        Event::ExchangeResult { id, origin, web_origin, mut outcome } => {
            let endpoint = Endpoint { origin: origin.clone() };
            let config_ok = http::endpoint_is_current(&endpoint)
                && http::configured_web_origin_for(&endpoint).as_deref() == Some(web_origin.as_str());
            if !config_ok {
                let _ = outcome.account.take();
                if let Ok(ready) = outcome.result {
                    ready.inference.completion.failure("The configured Athelia account changed during connection. Return to Athelia and try again.", false);
                    drop(ready.inference.cleanup);
                }
                outcome.result = Err("origin_changed".to_owned());
            } else {
                let adopted = match outcome.account.take() {
                    Some(account) => Some(super::adopt_browser_signed_in(s, tx, &endpoint, &web_origin, account.profile, account.guard)),
                    None => None,
                };
                if adopted == Some(true) {
                    let profile = super::signed_in_profile(s);
                    super::limit::sync_from_profile(s, profile.as_ref());
                }
                let account_ok = adopted.unwrap_or(true);
                if !account_ok {
                    if let Ok(ready) = outcome.result {
                        ready.inference.completion.failure("The Athelia account changed during connection. Return to Athelia and try again.", false);
                        drop(ready.inference.cleanup);
                    }
                    outcome.result = Err("credential_changed".to_owned());
                } else {
                    let wrong_identity = match &outcome.result {
                        Ok(ready) => {
                            super::live_identity().as_ref() != Some(&ready.inference.identity)
                                || ready.inference.identity.origin != endpoint.origin
                        }
                        Err(_) => false,
                    };
                    if wrong_identity {
                        if let Ok(ready) = outcome.result {
                            ready.inference.completion.failure("The Athelia account changed during connection. Return to Athelia and try again.", false);
                            drop(ready.inference.cleanup);
                        }
                        outcome.result = Err("identity_changed".to_owned());
                    }
                }
            }
            Event::ExchangeResult { id, origin, web_origin, outcome }
        }
        other => other,
    };
    let effects = {
        let Some(inf) = s.kernel.slots.try_get_mut(&INFERENCE_SLOT) else { return };
        step::step(inf, event)
    };
    apply_effects(s, tx, effects);
    let now_connected = is_connected(s);
    if was_connected != now_connected || !now_connected {
        // Project only models belonging to the currently verified Athelia connection. When the
        // connection drops, clear picker lists immediately; when it becomes ready, reload them
        // through the filtered host path rather than reusing unfiltered server cache data.
        if now_connected && s.live() {
            crate::connect::picker_reads::refresh_lists(
                s,
                &[crate::connect::PickerList::Providers, crate::connect::PickerList::Models],
            );
        } else if !now_connected {
            let empty = serde_json::Value::Array(Vec::new());
            crate::connect::ConnectHost::load_providers(s, &empty);
            crate::connect::ConnectHost::load_models(s, &empty);
        }
    }
    drive_deep_link_connect(s, tx);
    tx.instant();
}

fn apply_effects(s: &mut App, tx: &mut Tx, effects: rune::machine::Effects<Effect>) -> bool {
    let mut any = false;
    for effect in effects {
        any = true;
        match effect {
            Effect::Run(action) => worker::run_action(s, action),
            Effect::OpenBrowser(url) => {
                if allowed_authorize_url(&url) {
                    let _ = crate::open_in::open_external(tx, &url);
                }
            }
            Effect::WakeAtMs(at) => {
                let delay = at.saturating_sub(http::now_ms()).max(0) as u64;
                tx.wake_after(Duration::from_millis(delay));
            }
            Effect::TriggerAccountRefresh => super::refresh(s, tx),
            Effect::AcceptCleanup(cleanup) => cleanup.accept(),
            Effect::DiscardCleanup(cleanup) => drop(cleanup),
        }
    }
    any
}

fn next_deadline(state: &State) -> Option<i64> {
    match state {
        State::Disconnected { reload: ReloadState::Pending { next_check_ms }, .. } => Some(*next_check_ms),
        State::Applying { stage: ApplyStage::WaitingForIdle { next_check_ms }, .. } => Some(*next_check_ms),
        State::Connected { next_check_ms, .. } => Some(*next_check_ms),
        State::Blocked { next_check_ms, .. } => Some(*next_check_ms),
        _ => None,
    }
}

fn account_mismatch(_s: &App, state: &State) -> bool {
    match state {
        State::Connected { identity, .. }
        | State::Blocked { identity, .. }
        | State::Disconnecting { identity, .. } => {
            !http::origin_is_current(&identity.origin) || super::live_identity().as_ref() != Some(identity)
        }
        State::Applying { pending, .. } => {
            !http::origin_is_current(&pending.identity.origin) || super::live_identity().as_ref() != Some(&pending.identity)
        }
        State::WaitingBrowser { flow, .. } => {
            let endpoint = Endpoint { origin: flow.origin.clone() };
            !http::endpoint_is_current(&endpoint)
                || http::configured_web_origin_for(&endpoint).as_deref() != Some(flow.web_origin.as_str())
                || flow.identity.as_ref().is_some_and(|identity| super::live_identity().as_ref() != Some(identity))
        }
        State::StartingBrowser { identity: Some(identity) }
        | State::Restoring { identity: Some(identity) } => {
            !http::origin_is_current(&identity.origin) || super::live_identity().as_ref() != Some(identity)
        }
        _ => false,
    }
}

fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let snapshot = {
        let Some(inf) = s.kernel.slots.try_untracked(&INFERENCE_SLOT) else { return false };
        match &inf.state {
            State::Checking => Some((true, None, None, true)),
            State::Restoring { .. } => None,
            state => {
                let deadline = next_deadline(state);
                let mismatch = account_mismatch(s, state);
                let checking = false;
                if deadline.is_none() && !mismatch && !checking {
                    None
                } else {
                    Some((checking, deadline, mismatch.then_some(()), false))
                }
            }
        }
    };
    let Some((checking, deadline, mismatch, _)) = snapshot else { return false };
    if checking {
        if let Some(identity) = super::settled_identity(s) {
            apply_event(s, tx, Event::AccountSettled { identity });
            return true;
        }
        return false;
    }
    if mismatch.is_some() {
        // Account live-identity/origin changed: revoke the published memory scope immediately
        // instead of waiting for the inference reload retry to respawn the sidecar.
        crate::workspace::servers::sidecar::ief_plugin::clear_memory_scope_snapshot();
        apply_event(s, tx, Event::AccountChanged);
        return true;
    }
    if let Some(at) = deadline {
        let now = http::now_ms();
        if now >= at {
            apply_event(s, tx, Event::Tick { now_ms: now });
            return true;
        }
        tx.wake_after(Duration::from_millis(at.saturating_sub(now).max(0) as u64));
    }
    false
}

/// Opens the Connect Athelia explainer / progress dialog. Does not start authentication.
pub(crate) fn version(s: &App) -> u64 {
    s.kernel.slots.version(&INFERENCE_SLOT)
}

/// Opens the Connect Athelia explainer / progress dialog. Does not start authentication.
pub(crate) fn open_connect(s: &mut App, tx: &mut Tx) {
    apply_event(s, tx, Event::Open);
}

/// Exact website `athelia://connect` handoff: never takes any identity, URL or code from the
/// link. Starts the same fresh browser PKCE/loopback flow as the explicit Connect button only
/// when disconnected; a pending flow, existing connection, or retryable Blocked state is brought
/// forward without a duplicate or a reauthorization loop.
pub(crate) fn connect_from_deep_link(s: &mut App, tx: &mut Tx) {
    enum Action {
        Arm,
        Continue,
        Show,
    }
    let action = {
        let Some(inf) = s.kernel.slots.try_get_mut(&INFERENCE_SLOT) else {
            return;
        };
        match &inf.state {
            State::Checking | State::Restoring { .. } => {
                inf.deep_link_connect = true;
                inf.dialog = Dialog::Open;
                Action::Arm
            }
            State::Disconnected { .. } => {
                inf.deep_link_connect = false;
                inf.dialog = Dialog::Open;
                Action::Continue
            }
            State::Blocked { .. } => {
                // Never restart browser authorization from a provider-retry state; the saved
                // grant is still present and the dialog exposes Retry setup without reauth.
                inf.deep_link_connect = false;
                inf.dialog = Dialog::Open;
                Action::Show
            }
            State::StartingBrowser { .. }
            | State::WaitingBrowser { .. }
            | State::Exchanging { .. }
            | State::Applying { .. }
            | State::Connected { .. }
            | State::Disconnecting { .. } => {
                inf.deep_link_connect = false;
                Action::Show
            }
        }
    };
    match action {
        Action::Continue => continue_connect(s, tx),
        Action::Arm | Action::Show => apply_event(s, tx, Event::Open),
    }
}

/// Runs a deferred website handoff once startup restore has settled; cancels it if the user
/// closed the dialog before then, and never starts a second flow while one exists.
fn drive_deep_link_connect(s: &mut App, tx: &mut Tx) {
    let settled = super::settled_identity(s).is_some();
    let start = {
        let Some(inf) = s.kernel.slots.try_get_mut(&INFERENCE_SLOT) else {
            return;
        };
        if !inf.deep_link_connect {
            return;
        }
        if inf.dialog != Dialog::Open {
            inf.deep_link_connect = false;
            return;
        }
        match &inf.state {
            State::Checking | State::Restoring { .. } => false,
            State::Disconnected { .. } if settled => {
                inf.deep_link_connect = false;
                true
            }
            State::Disconnected { .. } => false,
            _ => {
                inf.deep_link_connect = false;
                false
            }
        }
    };
    if start {
        continue_connect(s, tx);
    }
}

/// Explicit single browser action: starts the browser OAuth + PKCE redirect flow.
pub(crate) fn continue_connect(s: &mut App, tx: &mut Tx) {
    let active = crate::servers::runtime::active(s);
    if !s.live()
        || !crate::servers::sidecar::provider_injection_supported()
        || !active.is_sidecar()
        || !crate::servers::runtime::is_local_sidecar(active)
    {
        apply_event(s, tx, Event::Rejected { message: "managed_service_required".to_owned() });
        return;
    }
    let Some(settled) = super::settled_identity(s) else {
        apply_event(s, tx, Event::Rejected { message: "account_checking".to_owned() });
        return;
    };
    if http::configured_endpoint().is_none() || http::configured_web_origin().is_none() {
        apply_event(s, tx, Event::Rejected { message: "account_not_configured".to_owned() });
        return;
    }
    apply_event(s, tx, Event::Continue { identity: settled });
}

pub(crate) fn close_connect(s: &mut App, tx: &mut Tx) {
    apply_event(s, tx, Event::Close);
}

pub(crate) fn cancel_connect(s: &mut App, tx: &mut Tx) {
    apply_event(s, tx, Event::Cancel);
}

pub(crate) fn disconnect(s: &mut App, tx: &mut Tx) {
    apply_event(s, tx, Event::Disconnect);
}

/// Explicit status/limit refresh reconciliation (no timer-driven network polling beyond the
/// bounded connected reconciliation interval).
pub(crate) fn reconcile_now(s: &mut App, tx: &mut Tx) {
    let action = {
        let Some(inf) = s.kernel.slots.try_get_mut(&INFERENCE_SLOT) else { return };
        match &inf.state {
            State::Connected { identity, key, .. } => {
                inf.generation = inf.generation.wrapping_add(1);
                let id = inf.generation;
                Some(Action::Reconcile { id, identity: identity.clone(), key: key.clone() })
            }
            State::Blocked { identity, kind: BlockKind::ProviderUnavailable, .. } => {
                // Retry setup re-applies the already-saved device grant after fixing the local
                // sidecar/readiness failure; no second browser authorization is required.
                inf.generation = inf.generation.wrapping_add(1);
                let id = inf.generation;
                Some(Action::ApplyPending { id, identity: identity.clone() })
            }
            State::Blocked { identity, key, .. } => {
                inf.generation = inf.generation.wrapping_add(1);
                let id = inf.generation;
                Some(Action::Reconcile { id, identity: identity.clone(), key: key.clone() })
            }
            _ => None,
        }
    };
    if let Some(action) = action {
        worker::run_action(s, action);
        tx.instant();
    }
}

pub(crate) fn apply_sidecar_env(env: &mut BTreeMap<String, String>) -> Result<(), String> {
    worker::apply_sidecar_env(env)
}

pub(crate) fn preflight_sidecar_env(env: &BTreeMap<String, String>) -> Result<(), String> {
    worker::preflight_sidecar_env(env)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeliveryBlock {
    Connection,
    Model,
    Limit,
}

pub(crate) fn connected_models(s: &App) -> Vec<String> {
    let Some(inf) = s.kernel.slots.try_untracked(&INFERENCE_SLOT) else { return Vec::new() };
    let State::Connected { identity, key, .. } = &inf.state else { return Vec::new() };
    if http::origin_is_current(&identity.origin) && super::live_identity().as_ref() == Some(identity) {
        key.models.clone()
    } else {
        Vec::new()
    }
}

pub(crate) fn is_connected(s: &App) -> bool {
    !connected_models(s).is_empty()
}

fn session_model(s: &App, session: &str) -> Option<ModelRef> {
    s.session_untracked(session).and_then(|info| info.model.as_deref().cloned())
}

/// The single local, non-model server command allowed without Athelia model-dispatch delivery gates.
pub(crate) const LOCAL_MEMORY_COMMAND: &str = "memory";

/// True only for an explicit local `/memory` server-command prompt. `Prompt::command` is set
/// exclusively by the composer's resolved server-command path; arbitrary prompt text — including
/// model/API text that merely starts with `/memory` — never matches.
pub(crate) fn is_local_memory_command(prompt: &opencode_kit::client::Prompt) -> bool {
    prompt.command.as_deref() == Some(LOCAL_MEMORY_COMMAND)
}

/// True only when `/memory` can be the app-owned optional IEF memory command: the managed local
/// sidecar loader deployed that plugin with its trust marker, the linked account is connected
/// (the plugin requires the host-derived account scope), and the current workspace is explicitly
/// trusted. A project or user command that merely shares the name `memory` stays behind the
/// normal model-delivery gate.
pub(crate) fn local_memory_command_allowed(s: &App) -> bool {
    if matches!(*s.source, crate::Source::Fixture) || s.fixture_run.stage.is_some() {
        return true;
    }
    let active = crate::servers::runtime::active(s);
    crate::workspace::servers::sidecar::ief_plugin::memory_command_deployed()
        && crate::servers::runtime::is_local_sidecar(active)
        && is_connected(s)
        && crate::view::workspace_validation::is_trusted_directory(s, &s.composer_directory())
}

fn local_memory_command_write(s: &App, write: &Write) -> bool {
    let prompt = match write {
        Write::Send { prompt, .. }
        | Write::SendFromRevert { prompt, .. }
        | Write::StartAs { prompt, .. }
        | Write::StartInNewWorktree { prompt, .. }
        | Write::Start { prompt, .. } => prompt,
        Write::Tracked { write, .. } => return local_memory_command_write(s, write),
        #[cfg(not(target_arch = "wasm32"))]
        Write::Gated { write, .. } => return local_memory_command_write(s, write),
        _ => return false,
    };
    is_local_memory_command(prompt) && local_memory_command_allowed(s)
}

/// Model payload for writes that dispatch model input to the server. `None` means the write is not
/// a model request (shell, permission reply, session metadata, etc.).
pub(crate) fn model_write_model(s: &App, write: &Write) -> Option<Option<ModelRef>> {
    match write {
        Write::Prompt { session, .. } => Some(session_model(s, session).or_else(|| Some(s.selection().model))),
        Write::Create { .. } => Some(Some(s.selection().model)),
        Write::Send { session, prompt }
        | Write::SendFromRevert { session, prompt }
        | Write::StartAs { session, prompt, .. }
        | Write::StartInNewWorktree { session, prompt, .. } => {
            Some(prompt.model.clone().or_else(|| session_model(s, session)).or_else(|| Some(s.selection().model)))
        }
        Write::Start { prompt, .. } => Some(prompt.model.clone().or_else(|| Some(s.selection().model))),
        Write::Compact { session, model, .. } => Some(model.clone().or_else(|| session_model(s, session)).or_else(|| Some(s.selection().model))),
        // An empty title asks the server to regenerate the title with a model call (for example
        // bare `/rename` or the session menus' Generate/Regenerate title actions).
        Write::Rename { session, title } if title.is_empty() => {
            Some(session_model(s, session).or_else(|| Some(s.selection().model)))
        }
        Write::Deliver { session, delivery: Delivery::Steer, .. } => {
            Some(session_model(s, session).or_else(|| Some(s.selection().model)))
        }
        Write::Tracked { write, .. } => model_write_model(s, write),
        #[cfg(not(target_arch = "wasm32"))]
        Write::Gated { write, .. } => model_write_model(s, write),
        _ => None,
    }
}

/// Checks and presents the required-connection / model / limit state for a model-input write.
/// Returns true when the write may proceed; false leaves the draft/outbox row untouched.
pub(crate) fn allow_model_write(s: &mut App, write: &Write, tx: &mut Tx) -> bool {
    if local_memory_command_write(s, write) {
        return true;
    }
    let Some(model) = model_write_model(s, write) else { return true };
    let model = model.unwrap_or_else(|| s.selection().model);
    if let Some(block) = delivery_block(s, Some(&model)) {
        show_delivery_block(s, block, tx);
        false
    } else {
        true
    }
}

pub(crate) fn dialog_open(s: &App) -> bool {
    s.kernel.slots.try_untracked(&INFERENCE_SLOT).is_some_and(|inf| inf.dialog == Dialog::Open)
}

pub(crate) fn delivery_block(s: &App, model: Option<&ModelRef>) -> Option<DeliveryBlock> {
    if matches!(*s.source, crate::Source::Fixture) || s.fixture_run.stage.is_some() {
        return None;
    }
    let active = crate::servers::runtime::active(s);
    if !crate::servers::sidecar::provider_injection_supported()
        || !active.is_sidecar()
        || !crate::servers::runtime::is_local_sidecar(active)
    {
        return Some(DeliveryBlock::Connection);
    }
    let inf = s.kernel.slots.try_untracked(&INFERENCE_SLOT)?;
    let State::Connected { identity, key, .. } = &inf.state else {
        return Some(DeliveryBlock::Connection);
    };
    if !http::origin_is_current(&identity.origin) || super::live_identity().as_ref() != Some(identity) {
        return Some(DeliveryBlock::Connection);
    }
    let Some(model) = model else { return Some(DeliveryBlock::Model) };
    if model.provider != PROVIDER_ID || !key.models.iter().any(|m| m == &model.id) {
        return Some(DeliveryBlock::Model);
    }
    if super::limit::delivery_block(s) {
        return Some(DeliveryBlock::Limit);
    }
    None
}

pub(crate) fn show_delivery_block(s: &mut App, block: DeliveryBlock, tx: &mut Tx) {
    match block {
        DeliveryBlock::Connection => open_connect(s, tx),
        DeliveryBlock::Model => {
            crate::status_toast::say(
                s,
                opencode_i18n::t!("rune.athelia.required_model.title"),
                opencode_i18n::t!("rune.athelia.required_model.description"),
            );
            tx.instant();
        }
        DeliveryBlock::Limit => super::limit::open_panel(s, tx),
    }
}

/// Filters `/api/provider` to the connected Athelia provider only.
pub(crate) fn filter_providers(s: &App, value: &serde_json::Value) -> serde_json::Value {
    let models = connected_models(s);
    if models.is_empty() {
        return serde_json::Value::Array(Vec::new());
    }
    let Some(items) = value.as_array() else { return serde_json::Value::Array(Vec::new()) };
    serde_json::Value::Array(
        items
            .iter()
            .filter(|p| p.get("id").and_then(serde_json::Value::as_str) == Some(PROVIDER_ID))
            .cloned()
            .collect(),
    )
}

/// Filters `/api/model` to the saved Athelia catalogue while connected; empty otherwise.
pub(crate) fn filter_models(s: &App, value: &serde_json::Value) -> serde_json::Value {
    let models = connected_models(s);
    if models.is_empty() {
        return serde_json::Value::Array(Vec::new());
    }
    let Some(items) = value.as_array() else { return serde_json::Value::Array(Vec::new()) };
    serde_json::Value::Array(
        items
            .iter()
            .filter(|m| {
                m.get("providerID").and_then(serde_json::Value::as_str) == Some(PROVIDER_ID)
                    && m.get("id").and_then(serde_json::Value::as_str).is_some_and(|id| models.iter().any(|allowed| allowed == id))
            })
            .cloned()
            .collect(),
    )
}

pub(crate) fn is_provider_row_allowed(s: &App, id: &str) -> bool {
    id == PROVIDER_ID && is_connected(s)
}

/// Human-readable plain required-connection state for the composer banner/welcome surfaces.
pub(crate) fn required_connection_copy(s: &App) -> (String, String, bool) {
    let Some(inf) = s.kernel.slots.try_untracked(&INFERENCE_SLOT) else {
        return ("Sign in with Athelia".to_owned(), "Checking the Athelia connection.".to_owned(), false);
    };
    match &inf.state {
        State::Checking | State::Restoring { .. } => (
            "Checking Athelia connection".to_owned(),
            "Verifying the saved connection before messages can be sent.".to_owned(),
            false,
        ),
        State::Disconnected { notice, .. } => {
            let configured = crate::account::http::configured_endpoint().is_some() && crate::account::http::configured_web_origin().is_some();
            if configured {
                (
                    "Sign in with Athelia to send messages".to_owned(),
                    notice.clone().unwrap_or_else(|| "Sign in with Athelia in your browser. Your draft is kept exactly as typed.".to_owned()),
                    true,
                )
            } else {
                (
                    "Athelia sign-in is not configured".to_owned(),
                    "Athelia sign-in is unavailable because the configured account address is not a trusted HTTPS origin. Remove or correct ATHELIA_ACCOUNT_URL and ATHELIA_ACCOUNT_WEB_ORIGIN.".to_owned(),
                    false,
                )
            }
        }
        State::StartingBrowser { .. } | State::WaitingBrowser { .. } => (
            "Waiting for your browser".to_owned(),
            "Approve Athelia in your browser; this window continues automatically and your draft is preserved.".to_owned(),
            false,
        ),
        State::Exchanging { .. } => (
            "Connecting Athelia".to_owned(),
            "Verifying the browser approval and securing the device connection.".to_owned(),
            false,
        ),
        State::Applying { stage, .. } => match stage {
            ApplyStage::Reloading => (
                "Applying Athelia connection".to_owned(),
                "Preparing the local workspace provider. No turn is interrupted.".to_owned(),
                false,
            ),
            ApplyStage::WaitingForIdle { .. } => (
                "Athelia connection waits for this response".to_owned(),
                "The current generation keeps running. Sending is paused until it finishes and the provider is applied.".to_owned(),
                false,
            ),
        },
        State::Connected { key, notice, .. } => (
            if notice.is_some() { "Athelia needs attention".to_owned() } else { "Athelia ready".to_owned() },
            notice.clone().unwrap_or_else(|| format!("Connected with a device-bound key ({}) using your plan limits and usage.", key.prefix)),
            false,
        ),
        State::Blocked { kind, notice, .. } => (
            "Connection needs attention".to_owned(),
            notice.clone().unwrap_or_else(|| kind.message().to_owned()),
            false,
        ),
        State::Disconnecting { .. } => ("Disconnecting Athelia".to_owned(), "Revoking the inference connection on the server.".to_owned(), false),
    }
}

pub(crate) fn connected_summary(s: &App) -> Option<(String, Option<String>)> {
    let inf = s.kernel.slots.try_untracked(&INFERENCE_SLOT)?;
    match &inf.state {
        State::Connected { key, notice, .. } => Some((key.prefix.clone(), notice.clone())),
        _ => None,
    }
}

pub(crate) fn state_identity_bound(state: &State) -> Option<crate::account::model::CredentialIdentity> {
    step::state_identity(state).cloned()
}
