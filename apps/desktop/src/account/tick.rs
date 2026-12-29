//! Cheap per-frame due check for the account state machine.
//!
//! Reads the account state without bumping its tracked slot: an idle account card must not be
//! invalidated just because `account.poll` ran. The actual transition still goes through the one
//! pure `step` function in the parent module.

use super::{Account, State, config_matches, http, live_matches};

pub(super) enum TickDue {
    Idle,
    WakeAt(i64),
    Step,
}

pub(super) fn due(account: &Account, now_ms: i64) -> TickDue {
    match &account.state {
        State::Uninitialized => TickDue::Step,
        State::Starting { endpoint, web_origin } | State::Completing { endpoint, web_origin } => {
            if !http::endpoint_is_current(endpoint)
                || http::configured_web_origin_for(endpoint).as_deref() != Some(web_origin.as_str())
            {
                TickDue::Step
            } else {
                TickDue::Idle
            }
        }
        State::Waiting { flow, next_poll_ms } => {
            if !config_matches(&flow.origin, &flow.web_origin) || now_ms >= flow.expires_at_ms {
                TickDue::Step
            } else if now_ms < *next_poll_ms {
                TickDue::WakeAt(*next_poll_ms)
            } else {
                TickDue::Step
            }
        }
        State::Polling { flow } => {
            if config_matches(&flow.origin, &flow.web_origin) {
                TickDue::Idle
            } else {
                TickDue::Step
            }
        }
        State::SignedIn { profile, .. } => {
            if http::origin_is_current(&profile.identity.origin) && live_matches(&profile.identity) {
                TickDue::Idle
            } else {
                TickDue::Step
            }
        }
        State::Refreshing { profile } | State::Revoking { profile } | State::SigningOut { profile } => {
            if http::origin_is_current(&profile.identity.origin) {
                TickDue::Idle
            } else {
                TickDue::Step
            }
        }
        State::Restoring | State::SignedOut { .. } | State::Failing { .. } => TickDue::Idle,
    }
}
