//! One pure transition function for the inference connection state machine.

use std::sync::atomic::Ordering;

use rune::machine::Effects;

use crate::account::http;

use super::oauth::CallbackOutcome;
use super::types::*;

fn msg(fx: &mut Effects<Effect>, effect: Effect) {
    fx.push(effect);
}

fn notice_notice(code: &str) -> String {
    notice_for(code)
}

fn cancel_waiting(inf: &mut Inference, code: &str) -> State {
    inf.generation = inf.generation.wrapping_add(1);
    State::Disconnected { notice: Some(notice_notice(code)), reload: ReloadState::Synced }
}

fn reload_pending(notice: Option<String>, now_ms: i64) -> State {
    State::Disconnected { notice, reload: ReloadState::Pending { next_check_ms: now_ms.saturating_add(RELOAD_RETRY_MS) } }
}

fn cancel_and_reload(inf: &mut Inference, code: &str, now_ms: i64) -> State {
    inf.generation = inf.generation.wrapping_add(1);
    reload_pending(Some(notice_notice(code)), now_ms)
}

pub(super) fn step(inf: &mut Inference, event: Event) -> Effects<Effect> {
    let mut fx = Effects::none();
    let now_ms = match &event {
        Event::Tick { now_ms } => *now_ms,
        _ => http::now_ms(),
    };
    let state = std::mem::replace(&mut inf.state, State::Checking);
    let next = match (state, event) {
        (state, Event::Open) => {
            inf.dialog = Dialog::Open;
            state
        }
        (State::Disconnected { notice, reload }, Event::Close) => {
            inf.dialog = Dialog::Closed;
            State::Disconnected { notice, reload }
        }
        (State::Connected { identity, key, notice, next_check_ms }, Event::Close) => {
            inf.dialog = Dialog::Closed;
            State::Connected { identity, key, notice, next_check_ms }
        }
        (State::Blocked { identity, key, kind, next_check_ms }, Event::Close) => {
            inf.dialog = Dialog::Closed;
            State::Blocked { identity, key, kind, next_check_ms }
        }
        (State::Applying { pending, stage }, Event::Close) => {
            inf.dialog = Dialog::Closed;
            State::Applying { pending, stage }
        }
        (State::WaitingBrowser { flow, stop }, Event::Close) => {
            stop.store(true, Ordering::SeqCst);
            inf.dialog = Dialog::Closed;
            cancel_waiting(inf, "cancelled")
        }
        (State::StartingBrowser { .. }, Event::Close) => {
            inf.dialog = Dialog::Closed;
            cancel_waiting(inf, "cancelled")
        }
        (State::Exchanging { .. }, Event::Close) => {
            inf.dialog = Dialog::Closed;
            cancel_waiting(inf, "cancelled")
        }
        (State::Disconnecting { identity, key }, Event::Close) => {
            inf.dialog = Dialog::Closed;
            State::Disconnecting { identity, key }
        }
        (state, Event::Close) => {
            inf.dialog = Dialog::Closed;
            state
        }
        (State::Disconnected { notice, reload }, Event::Cancel) => State::Disconnected { notice, reload },
        (State::Connected { identity, key, notice, next_check_ms }, Event::Cancel) => {
            State::Connected { identity, key, notice, next_check_ms }
        }
        (State::Blocked { identity, key, kind, next_check_ms }, Event::Cancel) => State::Blocked { identity, key, kind, next_check_ms },
        (State::Applying { pending, stage }, Event::Cancel) => State::Applying { pending, stage },
        (State::WaitingBrowser { stop, .. }, Event::Cancel) => {
            stop.store(true, Ordering::SeqCst);
            cancel_waiting(inf, "cancelled")
        }
        (State::StartingBrowser { .. }, Event::Cancel) => cancel_waiting(inf, "cancelled"),
        (State::Exchanging { .. }, Event::Cancel) => cancel_waiting(inf, "cancelled"),
        (State::Disconnecting { identity, key }, Event::Cancel) => State::Disconnecting { identity, key },
        (state, Event::Cancel) => state,
        (State::Disconnected { notice: _, reload }, Event::Rejected { message }) => State::Disconnected {
            notice: Some(notice_notice(&message)),
            reload,
        },
        (State::Checking, Event::Rejected { message }) => reload_pending(Some(notice_notice(&message)), now_ms),
        (state, Event::Rejected { .. }) => state,
        (State::Checking, Event::AccountSettled { identity }) => {
            inf.generation = inf.generation.wrapping_add(1);
            let id = inf.generation;
            msg(&mut fx, Effect::Run(Action::Restore { id, identity: identity.clone() }));
            State::Restoring { identity }
        }
        (State::Restoring { identity }, Event::RestoreResult { id, result }) if id == inf.generation => match result {
            RestoreOutcome::Connected { identity, key } => {
                inf.dialog = Dialog::Closed;
                State::Connected {
                    identity,
                    key,
                    notice: None,
                    next_check_ms: now_ms.saturating_add(CHECK_INTERVAL_MS),
                }
            }
            RestoreOutcome::Disconnected { notice, reload_pending } => {
                let reload = if reload_pending {
                    ReloadState::Pending { next_check_ms: now_ms.saturating_add(RELOAD_RETRY_MS) }
                } else {
                    ReloadState::Synced
                };
                State::Disconnected { notice, reload }
            }
            RestoreOutcome::Blocked { identity, key, kind } => State::Blocked {
                identity,
                key,
                kind,
                next_check_ms: now_ms.saturating_add(kind.retry_ms()),
            },
            RestoreOutcome::AccountInvalid => {
                msg(&mut fx, Effect::TriggerAccountRefresh);
                reload_pending(Some(notice_notice("expired")), now_ms)
            }
        },
        (State::Restoring { identity }, Event::RestoreResult { .. }) => State::Restoring { identity },
        (State::Disconnected { notice, reload }, Event::Continue { identity }) => {
            inf.dialog = Dialog::Open;
            inf.generation = inf.generation.wrapping_add(1);
            let id = inf.generation;
            msg(&mut fx, Effect::Run(Action::StartBrowser { id, identity: identity.clone() }));
            State::StartingBrowser { identity }
        }
        (State::Blocked { identity: _, key: _, .. }, Event::Continue { identity: account }) => {
            inf.dialog = Dialog::Open;
            inf.generation = inf.generation.wrapping_add(1);
            let id = inf.generation;
            msg(&mut fx, Effect::Run(Action::StartBrowser { id, identity: account.clone() }));
            State::StartingBrowser { identity: account }
        }
        (State::Checking, Event::Continue { identity }) => {
            inf.dialog = Dialog::Open;
            State::Checking
        }
        (state, Event::Continue { .. }) => {
            let _ = &state;
            state
        }
        (State::StartingBrowser { identity }, Event::StartResult { id, result }) if id == inf.generation => match result {
            Ok(start) => {
                let url = start.flow.authorize_url.clone();
                msg(&mut fx, Effect::OpenBrowser(url));
                State::WaitingBrowser { flow: start.flow, stop: start.stop }
            }
            Err(error) => State::Disconnected { notice: Some(notice_notice(&error)), reload: ReloadState::Synced },
        },
        (State::StartingBrowser { identity }, Event::StartResult { .. }) => State::StartingBrowser { identity },
        (State::WaitingBrowser { flow, stop }, Event::Callback { id, outcome }) if id == inf.generation => {
            stop.store(true, Ordering::SeqCst);
            match outcome {
                CallbackOutcome::Code(code) => {
                    msg(&mut fx, Effect::Run(Action::Exchange { id, flow, code }));
                    State::Exchanging { id }
                }
                CallbackOutcome::Denied(code) => State::Disconnected {
                    notice: Some(notice_notice(&code)),
                    reload: ReloadState::Synced,
                },
                CallbackOutcome::Invalid(code) => State::Disconnected {
                    notice: Some(notice_notice(&code)),
                    reload: ReloadState::Synced,
                },
                CallbackOutcome::TimedOut => State::Disconnected {
                    notice: Some(notice_notice("authorization_timed_out")),
                    reload: ReloadState::Synced,
                },
                CallbackOutcome::Cancelled => State::Disconnected {
                    notice: Some(notice_notice("cancelled")),
                    reload: ReloadState::Synced,
                },
            }
        }
        (State::WaitingBrowser { flow, stop }, Event::Callback { .. }) => State::WaitingBrowser { flow, stop },
        (State::Exchanging { id: waiting }, Event::ExchangeResult { id, outcome, .. }) => {
            if id == waiting && id == inf.generation {
                match outcome.result {
                    Ok(ready) => match ready.apply {
                        ApplyOutcome::Applied => {
                            msg(&mut fx, Effect::AcceptCleanup(ready.inference.cleanup));
                            inf.dialog = Dialog::Closed;
                            State::Connected {
                                identity: ready.inference.identity,
                                key: ready.inference.key,
                                notice: None,
                                next_check_ms: now_ms.saturating_add(CHECK_INTERVAL_MS),
                            }
                        }
                        ApplyOutcome::Busy => State::Applying {
                            pending: ready.inference,
                            stage: ApplyStage::WaitingForIdle { next_check_ms: now_ms.saturating_add(BUSY_RETRY_MS) },
                        },
                    },
                    Err(error) => reload_pending(Some(notice_notice(&error)), now_ms),
                }
            } else {
                if let Ok(ready) = outcome.result {
                    msg(&mut fx, Effect::DiscardCleanup(ready.inference.cleanup));
                }
                State::Exchanging { id: waiting }
            }
        }
        (State::Applying { pending, stage }, Event::Tick { now_ms }) => match stage {
            ApplyStage::WaitingForIdle { next_check_ms } if now_ms >= next_check_ms => {
                inf.generation = inf.generation.wrapping_add(1);
                let id = inf.generation;
                msg(&mut fx, Effect::Run(Action::ApplyPending { id, identity: pending.identity.clone() }));
                State::Applying { pending, stage: ApplyStage::Reloading }
            }
            stage => State::Applying { pending, stage },
        },
        (State::Applying { pending, .. }, Event::ApplyResult { id, result }) if id == inf.generation => match result {
            Ok(ApplyOutcome::Applied) => {
                msg(&mut fx, Effect::AcceptCleanup(pending.cleanup));
                inf.dialog = Dialog::Closed;
                State::Connected {
                    identity: pending.identity,
                    key: pending.key,
                    notice: None,
                    next_check_ms: now_ms.saturating_add(CHECK_INTERVAL_MS),
                }
            }
            Ok(ApplyOutcome::Busy) => State::Applying {
                pending,
                stage: ApplyStage::WaitingForIdle { next_check_ms: now_ms.saturating_add(BUSY_RETRY_MS) },
            },
            Err(error) => {
                msg(&mut fx, Effect::DiscardCleanup(pending.cleanup));
                reload_pending(Some(notice_notice(&error)), now_ms)
            }
        },
        (State::Applying { pending, stage }, Event::ApplyResult { .. }) => State::Applying { pending, stage },
        (State::Connected { identity, key, notice, next_check_ms }, Event::Tick { now_ms }) => {
            if now_ms >= next_check_ms {
                inf.generation = inf.generation.wrapping_add(1);
                let id = inf.generation;
                msg(&mut fx, Effect::Run(Action::Reconcile { id, identity: identity.clone(), key: key.clone() }));
                State::Connected { identity, key, notice, next_check_ms: now_ms.saturating_add(CHECK_INTERVAL_MS) }
            } else {
                State::Connected { identity, key, notice, next_check_ms }
            }
        }
        (State::Blocked { identity, key, kind, next_check_ms }, Event::Tick { now_ms }) => {
            if now_ms >= next_check_ms {
                inf.generation = inf.generation.wrapping_add(1);
                let id = inf.generation;
                msg(&mut fx, Effect::Run(Action::Reconcile { id, identity: identity.clone(), key: key.clone() }));
                State::Blocked { identity, key, kind, next_check_ms: now_ms.saturating_add(kind.retry_ms()) }
            } else {
                State::Blocked { identity, key, kind, next_check_ms }
            }
        }
        (State::Connected { identity, key, notice, next_check_ms }, Event::ReconcileResult { id, result }) if id == inf.generation => match result {
            ReconcileOutcome::StillConnected => State::Connected {
                identity,
                key,
                notice,
                next_check_ms: now_ms.saturating_add(CHECK_INTERVAL_MS),
            },
            ReconcileOutcome::Revoked { .. } => reload_pending(Some(notice_notice("revoked")), now_ms),
            ReconcileOutcome::AccountInvalid => {
                msg(&mut fx, Effect::TriggerAccountRefresh);
                reload_pending(Some(notice_notice("expired")), now_ms)
            }
            ReconcileOutcome::Unavailable { kind } => State::Blocked {
                identity,
                key,
                kind,
                next_check_ms: now_ms.saturating_add(kind.retry_ms()),
            },
        },
        (State::Connected { identity, key, notice, next_check_ms }, Event::ReconcileResult { .. }) => {
            State::Connected { identity, key, notice, next_check_ms }
        }
        (State::Blocked { identity, key, kind, next_check_ms }, Event::ReconcileResult { id, result }) if id == inf.generation => match result {
            ReconcileOutcome::StillConnected => {
                inf.dialog = Dialog::Closed;
                State::Connected {
                    identity,
                    key,
                    notice: None,
                    next_check_ms: now_ms.saturating_add(CHECK_INTERVAL_MS),
                }
            }
            ReconcileOutcome::Revoked { .. } => reload_pending(Some(notice_notice("revoked")), now_ms),
            ReconcileOutcome::AccountInvalid => {
                msg(&mut fx, Effect::TriggerAccountRefresh);
                reload_pending(Some(notice_notice("expired")), now_ms)
            }
            ReconcileOutcome::Unavailable { kind: next_kind } => State::Blocked {
                identity,
                key,
                kind: next_kind,
                next_check_ms: now_ms.saturating_add(next_kind.retry_ms()),
            },
        },
        (State::Blocked { identity, key, kind, next_check_ms }, Event::ReconcileResult { .. }) => {
            State::Blocked { identity, key, kind, next_check_ms }
        }
        (State::Connected { identity, key, .. }, Event::Disconnect { .. }) => {
            inf.generation = inf.generation.wrapping_add(1);
            let id = inf.generation;
            msg(&mut fx, Effect::Run(Action::Disconnect { id, identity: identity.clone() }));
            State::Disconnecting { identity, key }
        }
        (State::Blocked { identity, key, .. }, Event::Disconnect { .. }) => {
            inf.generation = inf.generation.wrapping_add(1);
            let id = inf.generation;
            msg(&mut fx, Effect::Run(Action::Disconnect { id, identity: identity.clone() }));
            State::Disconnecting { identity, key }
        }
        (State::Disconnecting { identity, key }, Event::DisconnectResult { id, result }) if id == inf.generation => match result {
            Ok(true) => reload_pending(Some("Disconnected Athelia inference from this computer.".to_owned()), now_ms),
            Ok(false) => {
                msg(&mut fx, Effect::TriggerAccountRefresh);
                reload_pending(Some(notice_notice("expired")), now_ms)
            }
            Err(error) => State::Connected {
                identity,
                key,
                notice: Some(format!("Could not disconnect: {}", notice_notice(&error))),
                next_check_ms: now_ms.saturating_add(CHECK_INTERVAL_MS),
            },
        },
        (State::Disconnecting { identity, key }, Event::DisconnectResult { .. }) => State::Disconnecting { identity, key },
        (State::Disconnected { notice, reload }, Event::Tick { now_ms }) => match reload {
            ReloadState::Pending { next_check_ms } if now_ms >= next_check_ms => {
                inf.generation = inf.generation.wrapping_add(1);
                let id = inf.generation;
                msg(&mut fx, Effect::Run(Action::ReloadManaged { id }));
                State::Disconnected { notice, reload: ReloadState::Running }
            }
            reload => State::Disconnected { notice, reload },
        },
        (State::Disconnected { notice, .. }, Event::ReloadResult { id, result }) if id == inf.generation => match result {
            Ok(ApplyOutcome::Applied) => State::Disconnected { notice, reload: ReloadState::Synced },
            Ok(ApplyOutcome::Busy) => State::Disconnected {
                notice,
                reload: ReloadState::Pending { next_check_ms: now_ms.saturating_add(RELOAD_RETRY_MS) },
            },
            Err(_) => State::Disconnected { notice, reload: ReloadState::Synced },
        },
        (State::Disconnected { notice, reload }, Event::ReloadResult { .. }) => State::Disconnected { notice, reload },
        (state, Event::AccountChanged) => match state {
            State::Disconnected { notice, reload } => State::Disconnected { notice, reload },
            State::Applying { pending, .. } => {
                msg(&mut fx, Effect::DiscardCleanup(pending.cleanup));
                cancel_and_reload(inf, "identity_changed", now_ms)
            }
            State::WaitingBrowser { stop, .. } => {
                stop.store(true, Ordering::SeqCst);
                cancel_and_reload(inf, "identity_changed", now_ms)
            }
            State::StartingBrowser { .. } | State::Exchanging { .. } | State::Connected { .. } | State::Blocked { .. } | State::Restoring { .. } | State::Disconnecting { .. } | State::Checking => {
                cancel_and_reload(inf, "identity_changed", now_ms)
            }
        },
        (State::Disconnected { notice, reload }, Event::ExchangeResult { .. })
        | (State::Disconnected { notice, reload }, Event::RestoreResult { .. })
        | (State::Disconnected { notice, reload }, Event::ApplyResult { .. })
        | (State::Disconnected { notice, reload }, Event::ReconcileResult { .. })
        | (State::Disconnected { notice, reload }, Event::DisconnectResult { .. })
        | (State::Disconnected { notice, reload }, Event::StartResult { .. })
        | (State::Disconnected { notice, reload }, Event::Callback { .. })
        | (State::Disconnected { notice, reload }, Event::AccountSettled { .. }) => State::Disconnected { notice, reload },
        (state, Event::Tick { .. }) | (state, Event::AccountSettled { .. }) => state,
        (state, Event::StartResult { .. })
        | (state, Event::Callback { .. })
        | (state, Event::ExchangeResult { .. })
        | (state, Event::ApplyResult { .. })
        | (state, Event::RestoreResult { .. })
        | (state, Event::ReconcileResult { .. })
        | (state, Event::DisconnectResult { .. })
        | (state, Event::ReloadResult { .. }) => state,
        (state, Event::Disconnect { .. }) => state,
    };
    inf.state = next;
    fx
}

/// The identity a state is bound to, when it has one.
pub(super) fn state_identity(state: &State) -> Option<&crate::account::model::CredentialIdentity> {
    match state {
        State::Connected { identity, .. }
        | State::Blocked { identity, .. }
        | State::Disconnecting { identity, .. } => Some(identity),
        State::Applying { pending, .. } => Some(&pending.identity),
        _ => None,
    }
}
