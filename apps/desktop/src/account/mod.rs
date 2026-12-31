//! Opt-in Athelia account sign-in for the native desktop app.
//!
//! State machine: `Uninitialized -> Restoring -> SignedOut | SignedIn`, and an explicit browser
//! device flow `Starting -> Waiting -> Polling -> Completing -> SignedIn | SignedOut | Failing`.
//! All transitions are pure [`step`] calls returning [`Effect`]s; HTTP and OS credential-store
//! I/O run off the UI thread and land back as events. The per-device credential is stored only in
//! Rune's OS-backed credential store, isolated in the native host namespace and scoped to the
//! exact canonical issuer origin; it never enters plaintext files, logs, prompts or URLs. Account
//! sign-in is independent of local activity sharing and of model provider credentials.

pub(crate) mod five_hour;
mod http;
pub(crate) mod inference;
mod marketplace;
pub(crate) mod limit;
mod model;
mod offer_view;
mod offers;
mod ownership;
mod preview;
mod tick;
mod view;
mod worker;

pub(crate) use marketplace::{configured_marketplace_origin, marketplace_account_scope, marketplace_loopback_allowed};
pub(crate) use preview::revoke_preview_device_on_quit;
pub(crate) use view::{CARD_KEY, Summary, section, summary};

use std::time::Duration;

use opencode_kernel::{CommandEntry, Feature, KernelBuilder, Slot};
use rune::Tx;
use rune::machine::Effects;

use crate::App;
use http::{CredentialDelete, Credentials, Endpoint, RemoteRevoke};
use model::{CredentialIdentity, DeviceFlow, PollOutcome, Profile, SignedOutReason};
use ownership::{GrantGuard, live_clear_if, live_matches, live_set};
use preview::friendly_error;
use worker::{SignOutSuccess, complete_grant, refresh_grant, restore_grant, revoke_grant, sign_out_grant};

static ACCOUNT_SLOT: Slot<Account> = Slot::new();

#[derive(Default)]
enum State {
    #[default]
    Uninitialized,
    Restoring,
    SignedOut {
        reason: SignedOutReason,
        notice: Option<String>,
    },
    Starting {
        endpoint: Endpoint,
        web_origin: String,
    },
    Waiting {
        flow: DeviceFlow,
        next_poll_ms: i64,
    },
    Polling {
        flow: DeviceFlow,
    },
    Completing {
        endpoint: Endpoint,
        web_origin: String,
    },
    SignedIn {
        profile: Box<Profile>,
        notice: Option<String>,
    },
    Refreshing {
        profile: Box<Profile>,
    },
    Revoking {
        profile: Box<Profile>,
    },
    SigningOut {
        profile: Box<Profile>,
    },
    Failing {
        message: String,
    },
}

#[derive(Default)]
struct Account {
    state: State,
    generation: u64,
}

pub(super) struct RevokeSuccess {
    pub(super) already_invalid: bool,
    pub(super) local_removed: bool,
}

enum Action {
    Restore { id: u64, endpoint: Endpoint },
    Start { id: u64, endpoint: Endpoint, web_origin: String, client_name: String },
    Poll { id: u64, origin: String, device_code: String },
    Complete { id: u64, guard: GrantGuard },
    Refresh { id: u64, identity: CredentialIdentity },
    Revoke { id: u64, identity: CredentialIdentity },
    SignOutLocal { id: u64, identity: CredentialIdentity },
}

enum Event {
    Tick { now_ms: i64 },
    Start,
    Cancel,
    Refresh,
    Revoke,
    SignOutLocal,
    RestoreResult { id: u64, result: Result<Option<Profile>, String> },
    StartResult { id: u64, result: Result<DeviceFlow, String> },
    PollResult { id: u64, result: Result<PollOutcome, String> },
    CompleteResult { id: u64, result: Result<Profile, String>, guard: Option<GrantGuard> },
    RefreshResult { id: u64, result: Result<Profile, String> },
    RevokeResult { id: u64, result: Result<RevokeSuccess, String> },
    SignOutResult { id: u64, result: Result<SignOutSuccess, String> },
}

enum Effect {
    Run(Action),
    OpenBrowser(String),
    WakeAtMs(i64),
}

fn config_matches(origin: &str, web_origin: &str) -> bool {
    let endpoint = Endpoint { origin: origin.to_owned() };
    http::endpoint_is_current(&endpoint) && http::configured_web_origin_for(&endpoint).as_deref() == Some(web_origin)
}

fn step(account: &mut Account, event: Event) -> Effects<Effect> {
    match event {
        Event::Tick { now_ms } => {
            match &account.state {
                State::Uninitialized => {
                    let Some(endpoint) = http::configured_endpoint() else {
                        account.state = State::SignedOut { reason: SignedOutReason::SignedOut, notice: None };
                        return Effects::none();
                    };
                    account.generation = account.generation.wrapping_add(1);
                    let id = account.generation;
                    account.state = State::Restoring;
                    return Effects::one(Effect::Run(Action::Restore { id, endpoint }));
                }
                State::SignedIn { profile, .. } | State::Refreshing { profile } | State::Revoking { profile } | State::SigningOut { profile } => {
                    if !http::origin_is_current(&profile.identity.origin) {
                        account.generation = account.generation.wrapping_add(1);
                        live_clear_if(&profile.identity);
                        account.state = State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some(friendly_error("origin_changed")) };
                    } else if matches!(&account.state, State::SignedIn { .. }) && !live_matches(&profile.identity) {
                        // Another window signed out, revoked or replaced the saved credential. The
                        // in-memory marker is checked without touching the OS credential store.
                        account.generation = account.generation.wrapping_add(1);
                        account.state = State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some(friendly_error("credential_changed")) };
                    }
                    return Effects::none();
                }
                State::Starting { endpoint, web_origin } => {
                    if !http::endpoint_is_current(endpoint) || http::configured_web_origin_for(endpoint).as_deref() != Some(web_origin.as_str()) {
                        account.generation = account.generation.wrapping_add(1);
                        account.state = State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some(friendly_error("origin_changed")) };
                    }
                    return Effects::none();
                }
                State::Waiting { flow, next_poll_ms } => {
                    if !config_matches(&flow.origin, &flow.web_origin) {
                        account.generation = account.generation.wrapping_add(1);
                        account.state = State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some(friendly_error("origin_changed")) };
                        return Effects::none();
                    }
                    if now_ms >= flow.expires_at_ms {
                        account.state = State::SignedOut { reason: SignedOutReason::Expired, notice: Some("The browser sign-in code expired. Start again.".to_owned()) };
                        return Effects::none();
                    }
                    if now_ms < *next_poll_ms {
                        // Keep a deadline armed: an early wake must never strand the flow once the
                        // window goes idle, and asking on every poll never adds extra polls.
                        return Effects::one(Effect::WakeAtMs(*next_poll_ms));
                    }
                    let flow = flow.clone();
                    account.generation = account.generation.wrapping_add(1);
                    let id = account.generation;
                    account.state = State::Polling { flow: flow.clone() };
                    return Effects::one(Effect::Run(Action::Poll { id, origin: flow.origin, device_code: flow.device_code }));
                }
                State::Polling { flow } => {
                    if !config_matches(&flow.origin, &flow.web_origin) {
                        account.generation = account.generation.wrapping_add(1);
                        account.state = State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some(friendly_error("origin_changed")) };
                    }
                    return Effects::none();
                }
                State::Completing { endpoint, web_origin, .. } => {
                    if !http::endpoint_is_current(endpoint) || http::configured_web_origin_for(endpoint).as_deref() != Some(web_origin.as_str()) {
                        account.generation = account.generation.wrapping_add(1);
                        account.state = State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some(friendly_error("origin_changed")) };
                    }
                    return Effects::none();
                }
                _ => return Effects::none(),
            }
        }
        Event::Start => match &account.state {
            State::SignedOut { .. } | State::Failing { .. } | State::Uninitialized => {
                let Some(endpoint) = http::configured_endpoint() else {
                    account.state = State::Failing { message: friendly_error("account_not_configured") };
                    return Effects::none();
                };
                let Some(web_origin) = http::configured_web_origin_for(&endpoint) else {
                    account.state = State::Failing { message: friendly_error("origin_unconfigured") };
                    return Effects::none();
                };
                account.generation = account.generation.wrapping_add(1);
                let id = account.generation;
                let client_name = http::configured_client_name();
                account.state = State::Starting { endpoint: endpoint.clone(), web_origin: web_origin.clone() };
                Effects::one(Effect::Run(Action::Start { id, endpoint, web_origin, client_name }))
            }
            _ => Effects::none(),
        },
        Event::Cancel => match &account.state {
            State::Starting { .. } | State::Waiting { .. } | State::Polling { .. } => {
                account.generation = account.generation.wrapping_add(1);
                account.state = State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some("Browser sign-in was cancelled.".to_owned()) };
                Effects::none()
            }
            _ => Effects::none(),
        },
        Event::Refresh => match &account.state {
            State::SignedIn { profile, .. } => {
                let profile = profile.clone();
                account.generation = account.generation.wrapping_add(1);
                let id = account.generation;
                let identity = profile.identity.clone();
                account.state = State::Refreshing { profile };
                Effects::one(Effect::Run(Action::Refresh { id, identity }))
            }
            _ => Effects::none(),
        },
        Event::Revoke => match &account.state {
            State::SignedIn { profile, .. } => {
                let profile = profile.clone();
                account.generation = account.generation.wrapping_add(1);
                let id = account.generation;
                let identity = profile.identity.clone();
                account.state = State::Revoking { profile };
                Effects::one(Effect::Run(Action::Revoke { id, identity }))
            }
            _ => Effects::none(),
        },
        Event::SignOutLocal => match &account.state {
            State::SignedIn { profile, .. } => {
                let profile = profile.clone();
                account.generation = account.generation.wrapping_add(1);
                let id = account.generation;
                let identity = profile.identity.clone();
                account.state = State::SigningOut { profile };
                Effects::one(Effect::Run(Action::SignOutLocal { id, identity }))
            }
            _ => Effects::none(),
        },
        Event::RestoreResult { id, result } if id == account.generation => {
            if !matches!(&account.state, State::Restoring) {
                return Effects::none();
            }
            account.state = match result {
                Ok(Some(profile)) => {
                    if http::origin_is_current(&profile.identity.origin) && live_matches(&profile.identity) {
                        State::SignedIn { profile: Box::new(profile), notice: None }
                    } else {
                        State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some(friendly_error("credential_changed")) }
                    }
                }
                Ok(None) => State::SignedOut { reason: SignedOutReason::SignedOut, notice: None },
                Err(error) => {
                    let reason = if error == "invalid_device_credential" { SignedOutReason::Expired } else { SignedOutReason::SignedOut };
                    State::SignedOut { reason, notice: Some(friendly_error(&error)) }
                }
            };
            Effects::none()
        }
        Event::StartResult { id, result } if id == account.generation => {
            let expected = match &account.state {
                State::Starting { endpoint, web_origin } => Some((endpoint.clone(), web_origin.clone())),
                _ => None,
            };
            let Some((endpoint, web_origin)) = expected else { return Effects::none() };
            match result {
                Ok(flow) => {
                    if flow.origin != endpoint.origin
                        || flow.web_origin != web_origin
                        || !http::endpoint_is_current(&endpoint)
                        || http::configured_web_origin_for(&endpoint).as_deref() != Some(web_origin.as_str())
                    {
                        account.state = State::Failing { message: friendly_error("origin_changed") };
                        return Effects::none();
                    }
                    let next = http::now_ms().saturating_add(flow.interval_ms);
                    let uri = flow.verification_url.clone();
                    account.state = State::Waiting { flow, next_poll_ms: next };
                    Effects::two(Effect::OpenBrowser(uri), Effect::WakeAtMs(next))
                }
                Err(error) => {
                    account.state = State::Failing { message: friendly_error(&error) };
                    Effects::none()
                }
            }
        }
        Event::PollResult { id, result } if id == account.generation => {
            let flow = match &account.state {
                State::Polling { flow } => flow.clone(),
                _ => return Effects::none(),
            };
            match result {
                Ok(PollOutcome::Approved { token }) => {
                    let guard = GrantGuard::approved(http::default_store(), flow.origin.clone(), flow.web_origin.clone(), token);
                    let endpoint = Endpoint { origin: flow.origin.clone() };
                    account.state = State::Completing { endpoint, web_origin: flow.web_origin.clone() };
                    Effects::one(Effect::Run(Action::Complete { id, guard }))
                }
                other => {
                    if !config_matches(&flow.origin, &flow.web_origin) {
                        account.state = State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some(friendly_error("origin_changed")) };
                        return Effects::none();
                    }
                    match other {
                        Ok(PollOutcome::Pending) => {
                            let next = http::now_ms().saturating_add(flow.interval_ms);
                            account.state = State::Waiting { flow, next_poll_ms: next };
                            Effects::one(Effect::WakeAtMs(next))
                        }
                        Ok(PollOutcome::Denied) => {
                            account.state = State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some("Sign-in was denied in the browser.".to_owned()) };
                            Effects::none()
                        }
                        Ok(PollOutcome::Expired) => {
                            account.state = State::SignedOut { reason: SignedOutReason::Expired, notice: Some("The browser sign-in code expired. Start again.".to_owned()) };
                            Effects::none()
                        }
                        Ok(PollOutcome::Invalid) => {
                            account.state = State::SignedOut { reason: SignedOutReason::Expired, notice: Some("The browser sign-in request is no longer valid. Start again.".to_owned()) };
                            Effects::none()
                        }
                        Ok(PollOutcome::Approved { .. }) => Effects::none(),
                        Err(error) => {
                            account.state = State::Failing { message: friendly_error(&error) };
                            Effects::none()
                        }
                    }
                }
            }
        }
        Event::CompleteResult { id, result, guard } if id == account.generation => {
            let expected = match &account.state {
                State::Completing { endpoint, web_origin } => Some((endpoint.clone(), web_origin.clone())),
                _ => None,
            };
            let Some((endpoint, web_origin)) = expected else { return Effects::none() };
            match result {
                Ok(profile)
                    if guard.as_ref().is_some_and(GrantGuard::is_armed)
                        && profile.identity.origin == endpoint.origin
                        && http::endpoint_is_current(&endpoint)
                        && http::configured_web_origin_for(&endpoint).as_deref() == Some(web_origin.as_str()) =>
                {
                    live_set(&profile.identity);
                    account.state = State::SignedIn { profile: Box::new(profile), notice: None };
                    if let Some(guard) = guard {
                        guard.accept();
                    }
                }
                Ok(_) => {
                    account.state = State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some(friendly_error("credential_changed")) };
                }
                Err(error) if matches!(error.as_str(), "origin_changed" | "credential_already_present" | "credential_changed") => {
                    account.state = State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some(friendly_error(&error)) };
                }
                Err(error) => {
                    account.state = State::Failing { message: friendly_error(&error) };
                }
            }
            Effects::none()
        }
        Event::RefreshResult { id, result } if id == account.generation => {
            let profile = match &account.state {
                State::Refreshing { profile } => profile.clone(),
                _ => return Effects::none(),
            };
            account.state = match result {
                Ok(next) if next.identity == profile.identity && http::origin_is_current(&next.identity.origin) && live_matches(&next.identity) => {
                    State::SignedIn { profile: Box::new(next), notice: None }
                }
                Ok(_) => {
                    live_clear_if(&profile.identity);
                    State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some(friendly_error("credential_changed")) }
                }
                Err(error) if matches!(error.as_str(), "invalid_device_credential" | "credential_changed" | "origin_changed" | "stored_credential_invalid") => {
                    live_clear_if(&profile.identity);
                    let reason = if matches!(error.as_str(), "invalid_device_credential" | "stored_credential_invalid") { SignedOutReason::Expired } else { SignedOutReason::SignedOut };
                    State::SignedOut { reason, notice: Some(friendly_error(&error)) }
                }
                Err(error) if http::origin_is_current(&profile.identity.origin) && live_matches(&profile.identity) => {
                    State::SignedIn { profile, notice: Some(friendly_error(&error)) }
                }
                Err(_) => {
                    live_clear_if(&profile.identity);
                    State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some(friendly_error("credential_changed")) }
                }
            };
            Effects::none()
        }
        Event::RevokeResult { id, result } if id == account.generation => {
            let profile = match &account.state {
                State::Revoking { profile } => profile.clone(),
                _ => return Effects::none(),
            };
            account.state = match result {
                Ok(success) => {
                    let notice = if success.already_invalid && success.local_removed {
                        "The saved sign-in was already invalid and has been removed from this computer.".to_owned()
                    } else if success.already_invalid {
                        "The saved sign-in was already invalid on the server, but the saved copy could not be removed from protected storage. Remove it in your system credential settings.".to_owned()
                    } else if success.local_removed {
                        "Device credential revoked. You are signed out on this computer.".to_owned()
                    } else {
                        "Device credential revoked on the server, but the saved copy could not be removed from protected storage. Remove it in your system credential settings.".to_owned()
                    };
                    live_clear_if(&profile.identity);
                    State::SignedOut { reason: SignedOutReason::Revoked, notice: Some(notice) }
                }
                Err(error) if matches!(error.as_str(), "credential_changed" | "origin_changed" | "stored_credential_invalid") => {
                    live_clear_if(&profile.identity);
                    State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some(friendly_error(&error)) }
                }
                Err(error) if http::origin_is_current(&profile.identity.origin) && live_matches(&profile.identity) => State::SignedIn {
                    profile,
                    notice: Some(format!("Could not revoke the device credential. {}", friendly_error(&error))),
                },
                Err(_) => {
                    live_clear_if(&profile.identity);
                    State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some(friendly_error("credential_changed")) }
                }
            };
            Effects::none()
        }
        Event::SignOutResult { id, result } if id == account.generation => {
            let profile = match &account.state {
                State::SigningOut { profile } => profile.clone(),
                _ => return Effects::none(),
            };
            account.state = match result {
                Ok(SignOutSuccess { local_removed, remote }) => match (remote, local_removed) {
                    (Some(RemoteRevoke::Revoked), true) => {
                        live_clear_if(&profile.identity);
                        State::SignedOut {
                            reason: SignedOutReason::Revoked,
                            notice: Some("Preview device revoked and signed out on this computer.".to_owned()),
                        }
                    }
                    (Some(RemoteRevoke::Revoked), false) => {
                        live_clear_if(&profile.identity);
                        State::SignedOut {
                            reason: SignedOutReason::Revoked,
                            notice: Some("Preview device revoked on the server, but the local preview credential could not be removed. Restart Athelia to discard it.".to_owned()),
                        }
                    }
                    (Some(RemoteRevoke::AlreadyInvalid), true) => {
                        live_clear_if(&profile.identity);
                        State::SignedOut {
                            reason: SignedOutReason::Revoked,
                            notice: Some("The preview device was already invalid on the server and has been signed out on this computer.".to_owned()),
                        }
                    }
                    (Some(RemoteRevoke::AlreadyInvalid), false) => {
                        live_clear_if(&profile.identity);
                        State::SignedOut {
                            reason: SignedOutReason::Revoked,
                            notice: Some("The preview device was already invalid on the server, but the local preview credential could not be removed. Restart Athelia to discard it.".to_owned()),
                        }
                    }
                    (None, true) => {
                        live_clear_if(&profile.identity);
                        State::SignedOut {
                            reason: SignedOutReason::SignedOut,
                            notice: Some(if http::memory_credentials_enabled() {
                                "Signed out on this computer. No server device credential was found to revoke.".to_owned()
                            } else {
                                "Signed out on this computer. Revoke the device credential to invalidate it on the server.".to_owned()
                            }),
                        }
                    }
                    (None, false) if http::origin_is_current(&profile.identity.origin) && live_matches(&profile.identity) => State::SignedIn {
                        profile,
                        notice: Some("Could not remove the saved credential from protected storage.".to_owned()),
                    },
                    (None, false) => {
                        live_clear_if(&profile.identity);
                        State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some(friendly_error("credential_changed")) }
                    }
                },
                Err(error) if matches!(error.as_str(), "credential_changed" | "origin_changed" | "stored_credential_invalid") => {
                    live_clear_if(&profile.identity);
                    State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some(friendly_error(&error)) }
                }
                Err(error) if http::origin_is_current(&profile.identity.origin) && live_matches(&profile.identity) => State::SignedIn {
                    profile,
                    notice: Some(if http::memory_credentials_enabled() {
                        format!("Could not revoke the preview device on the server, so you are still signed in. {}", friendly_error(&error))
                    } else {
                        format!("Could not remove the saved credential from protected storage. {}", friendly_error(&error))
                    }),
                },
                Err(_) => {
                    live_clear_if(&profile.identity);
                    State::SignedOut { reason: SignedOutReason::SignedOut, notice: Some(friendly_error("credential_changed")) }
                }
            };
            Effects::none()
        }
        _ => Effects::none(),
    }
}

pub(crate) struct AccountFeature;

impl Feature<App> for AccountFeature {
    fn id(&self) -> &'static str {
        "feature.account"
    }

    fn register(&self, builder: &mut KernelBuilder<App>) {
        builder.register_slot(&ACCOUNT_SLOT);
        builder.add_command(
            CommandEntry::<App>::from_key(
                "account",
                opencode_i18n::key!("rune.athelia.account.command.open"),
                crate::commands::order::ACCOUNT,
                |s, tx| s.open_account(tx),
            ),
        );
        builder
            .schedule(crate::tick::stage::REACT_STATUS, "account.poll", |s, _, tx| poll(s, tx));
    }
}

/// Tracks the account state slot for navigation snapshots that cache outside its view.
pub(crate) fn version(s: &App) -> u64 {
    s.kernel.slots.version(&ACCOUNT_SLOT)
}

fn apply_event(s: &mut App, tx: &mut Tx, event: Event) {
    let effects = {
        let Some(account) = s.kernel.slots.try_get_mut(&ACCOUNT_SLOT) else { return };
        step(account, event)
    };
    let changed = apply_effects(s, tx, effects);
    let profile = signed_in_profile(s);
    limit::sync_from_profile(s, profile.as_ref());
    if changed {
        tx.instant();
    }
}

fn apply_effects(s: &mut App, tx: &mut Tx, effects: Effects<Effect>) -> bool {
    let mut any = false;
    for effect in effects {
        any = true;
        match effect {
            Effect::Run(action) => run_action(s, tx, action),
            Effect::OpenBrowser(url) => {
                if http::is_allowed_verification_url(&url) {
                    let _ = crate::open_in::open_external(tx, &url);
                }
            }
            Effect::WakeAtMs(at) => {
                let delay = at.saturating_sub(http::now_ms()).max(0) as u64;
                tx.wake_after(Duration::from_millis(delay));
            }
        }
    }
    any
}

fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let now = http::now_ms();
    let due = s
        .kernel
        .slots
        .try_untracked(&ACCOUNT_SLOT)
        .map_or(tick::TickDue::Idle, |account| tick::due(account, now));
    match due {
        tick::TickDue::Idle => return false,
        tick::TickDue::WakeAt(at) => {
            tx.wake_after(Duration::from_millis(at.saturating_sub(now).max(0) as u64));
            return false;
        }
        tick::TickDue::Step => {}
    }
    let effects = {
        let Some(account) = s.kernel.slots.try_get_mut(&ACCOUNT_SLOT) else { return false };
        step(account, Event::Tick { now_ms: now })
    };
    let changed = apply_effects(s, tx, effects);
    if changed {
        tx.instant();
    }
    changed
}

fn spawn_work(app: &mut App, work: impl FnOnce() -> Event + Send + 'static, failed: impl FnOnce() -> Event + Send + 'static) {
    let deliver = app.deliverer();
    let fail_deliver = app.deliverer();
    let spawned = rune::task::spawn("athelia-account", move || {
        let event = work();
        deliver(Box::new(move |s: &mut App, tx: &mut Tx| apply_event(s, tx, event)));
    });
    if spawned.is_err() {
        let event = failed();
        fail_deliver(Box::new(move |s: &mut App, tx: &mut Tx| apply_event(s, tx, event)));
    }
}

fn run_action(app: &mut App, _tx: &mut Tx, action: Action) {
    match action {
        Action::Restore { id, endpoint } => {
            let store = http::default_store();
            spawn_work(
                app,
                move || Event::RestoreResult { id, result: restore_grant(&store, &endpoint) },
                move || Event::RestoreResult { id, result: Err("task_unavailable".to_owned()) },
            );
        }
        Action::Start { id, endpoint, web_origin, client_name } => {
            spawn_work(
                app,
                move || Event::StartResult { id, result: http::start_device(&endpoint, &web_origin, &client_name) },
                move || Event::StartResult { id, result: Err("task_unavailable".to_owned()) },
            );
        }
        Action::Poll { id, origin, device_code } => {
            spawn_work(
                app,
                move || Event::PollResult { id, result: http::poll_device(&origin, &device_code) },
                move || Event::PollResult { id, result: Err("task_unavailable".to_owned()) },
            );
        }
        Action::Complete { id, guard } => {
            spawn_work(
                app,
                move || {
                    let result = complete_grant(&guard);
                    Event::CompleteResult { id, result, guard: Some(guard) }
                },
                move || Event::CompleteResult { id, result: Err("task_unavailable".to_owned()), guard: None },
            );
        }
        Action::Refresh { id, identity } => {
            let store = http::default_store();
            spawn_work(
                app,
                move || Event::RefreshResult { id, result: refresh_grant(&store, &identity) },
                move || Event::RefreshResult { id, result: Err("task_unavailable".to_owned()) },
            );
        }
        Action::Revoke { id, identity } => {
            let store = http::default_store();
            spawn_work(
                app,
                move || Event::RevokeResult { id, result: revoke_grant(&store, &identity) },
                move || Event::RevokeResult { id, result: Err("task_unavailable".to_owned()) },
            );
        }
        Action::SignOutLocal { id, identity } => {
            let store = http::default_store();
            spawn_work(
                app,
                move || Event::SignOutResult { id, result: sign_out_grant(&store, &identity) },
                move || Event::SignOutResult { id, result: Err("task_unavailable".to_owned()) },
            );
        }
    }
}

#[allow(dead_code)]
pub(super) fn start(s: &mut App, tx: &mut Tx) {
    apply_event(s, tx, Event::Start);
}

pub(super) fn cancel(s: &mut App, tx: &mut Tx) {
    apply_event(s, tx, Event::Cancel);
}

pub(super) fn refresh(s: &mut App, tx: &mut Tx) {
    apply_event(s, tx, Event::Refresh);
}

pub(super) fn revoke(s: &mut App, tx: &mut Tx) {
    apply_event(s, tx, Event::Revoke);
}

pub(super) fn sign_out_local(s: &mut App, tx: &mut Tx) {
    apply_event(s, tx, Event::SignOutLocal);
}

/// The account phase the inference machine may act on: `None` while startup/device/refresh
/// transitions are in flight, `Some(None)` when signed out, `Some(Some(identity))` when signed in.
pub(super) fn settled_identity(s: &App) -> Option<Option<CredentialIdentity>> {
    let account = s.kernel.slots.try_untracked(&ACCOUNT_SLOT)?;
    match &account.state {
        State::SignedIn { profile, .. }
        | State::Refreshing { profile }
        | State::Revoking { profile }
        | State::SigningOut { profile } => Some(Some(profile.identity.clone())),
        State::SignedOut { .. } | State::Failing { .. } => Some(None),
        State::Uninitialized
        | State::Restoring
        | State::Starting { .. }
        | State::Waiting { .. }
        | State::Polling { .. }
        | State::Completing { .. } => None,
    }
}

pub(super) fn signed_in_profile(s: &App) -> Option<Profile> {
    let account = s.kernel.slots.try_untracked(&ACCOUNT_SLOT)?;
    match &account.state {
        State::SignedIn { profile, .. } => Some((**profile).clone()),
        _ => None,
    }
}

pub(super) fn live_identity() -> Option<CredentialIdentity> {
    ownership::live_identity()
}

/// Creates the read credential from a verified browser OAuth grant. The guard owns cleanup until
/// the inference machine's event is accepted by the UI; dropping it revokes the read credential.
pub(super) fn complete_browser_account(
    store: Credentials,
    endpoint: &Endpoint,
    web_origin: &str,
    read_token: &str,
) -> Result<(Profile, GrantGuard), String> {
    let guard = GrantGuard::approved(store, endpoint.origin.clone(), web_origin.to_owned(), read_token.to_owned());
    let profile = complete_grant(&guard)?;
    Ok((profile, guard))
}

/// Adopts a browser OAuth combined sign-in after both credentials were verified and stored.
pub(super) fn adopt_browser_signed_in(
    s: &mut App,
    tx: &mut Tx,
    endpoint: &Endpoint,
    web_origin: &str,
    profile: Profile,
    guard: GrantGuard,
) -> bool {
    if !http::endpoint_is_current(endpoint)
        || http::configured_web_origin_for(endpoint).as_deref() != Some(web_origin)
        || profile.identity.origin != endpoint.origin
        || ownership::live_identity().is_some()
    {
        return false;
    }
    let Some(account) = s.kernel.slots.try_get_mut(&ACCOUNT_SLOT) else { return false };
    if !matches!(account.state, State::SignedOut { .. } | State::Failing { .. } | State::Uninitialized) {
        return false;
    }
    let identity = profile.identity.clone();
    account.generation = account.generation.wrapping_add(1);
    account.state = State::SignedIn { profile: Box::new(profile), notice: None };
    live_set(&identity);
    guard.accept();
    tx.instant();
    true
}

/// Refresh verified account/limits after an actual live usage change so fresh server values can
/// update account surfaces (including the five-hour indicator). No polling timer is added; the
/// state machine ignores further usage events while a refresh is already in flight.
pub(crate) fn refresh_on_usage(s: &mut App, tx: &mut Tx) {
    let signed_in = matches!(
        s.kernel.slots.try_untracked(&ACCOUNT_SLOT).map(|account| &account.state),
        Some(State::SignedIn { .. })
    );
    if signed_in && s.live() {
        refresh(s, tx);
    }
}

/// Reconciles an explicit account refresh with the limit state.
pub(super) fn refresh_with_limit(s: &mut App, tx: &mut Tx) {
    refresh(s, tx);
}
