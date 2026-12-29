//! Compact five-hour allowance indicator for the chat composer toolbar.
//!
//! Reads only the validated `/api/device/limits` `windows.fiveHour` projection stored in the
//! signed-in account profile. Missing, expired, or unusable snapshots stay neutral instead of
//! rendering as full or exhausted, and signing out/account transitions clear the indicator
//! because only signed-in and refreshing states render.

use opencode_i18n::t;
use opencode_ui::focus::FocusExt;
use rune::{El, LocalTime, el, row};
use session_view::turn_errors::budget_time;

use crate::palette::Pal;
use crate::App;

use super::model::WindowView;
use super::{ACCOUNT_SLOT, State};

/// Total width of the toolbar control (battery body, nub, and 4 pt side padding), used by the
/// composer's narrow-width folding budget.
pub(crate) const COMPOSER_WIDTH: f32 = 29.0;

const BODY_W: f32 = 18.0;
const BODY_H: f32 = 11.0;
const NUB_W: f32 = 2.0;
const NUB_H: f32 = 5.0;
const TRACK_W: f32 = 12.0;
const TRACK_H: f32 = 5.0;
const MINUTE_MS: i64 = 60_000;
const FIVE_HOUR_MS: i64 = 5 * 60 * 60 * 1000;

fn fmt_count(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Rolling-window timing copy for the five-hour row and toolbar tooltip. `resetsAt` is only a
/// snapshot horizon, never a full reset promise; use a verified earliest credit return when the
/// server supplies one, otherwise say what the window is without inventing a countdown.
pub(super) fn timing_label(window: &WindowView, now_ms: i64) -> String {
    match window.next_credit_at_ms {
        Some(at) if at >= now_ms => t!(
            "rune.athelia.account.five_hour_next_credit",
            time = budget_time(LocalTime::at(at))
        ),
        _ => t!("rune.athelia.account.five_hour_rolling").to_owned(),
    }
}

fn minute_ceiling(ms: i64) -> i64 {
    let rem = ms.rem_euclid(MINUTE_MS);
    if rem == 0 { ms } else { ms.saturating_add(MINUTE_MS - rem) }
}

/// One finite wake at the next minute boundary when an available five-hour snapshot will cross
/// its first credit-return / snapshot-horizon / freshness boundary. This lets an idle window
/// become stale without a polling loop and keeps clock-driven changes out of pointer handlers.
pub(super) fn next_wake_at(profile: &super::model::Profile, now_ms: i64) -> Option<i64> {
    let now_min = now_ms.div_euclid(MINUTE_MS) * MINUTE_MS;
    if profile.refreshed_at_ms > 0 && profile.refreshed_at_ms.saturating_add(FIVE_HOUR_MS) <= now_min {
        return None;
    }
    let window = profile.windows.iter().find(|window| window.label == "5-hour")?;
    if window.limit == 0 {
        return None;
    }
    if window.resets_at_ms > 0 && window.resets_at_ms <= now_min {
        return None;
    }
    if window.next_credit_at_ms.is_some_and(|at| at < now_min) {
        return None;
    }
    let mut wake: Option<i64> = None;
    let mut consider = |boundary: i64| {
        let at = boundary.saturating_add(25);
        if at > now_ms {
            wake = Some(wake.map_or(at, |current| current.min(at)));
        }
    };
    if profile.refreshed_at_ms > 0 {
        consider(minute_ceiling(profile.refreshed_at_ms.saturating_add(FIVE_HOUR_MS)));
    }
    if window.resets_at_ms > 0 {
        consider(minute_ceiling(window.resets_at_ms));
    }
    if let Some(next) = window.next_credit_at_ms {
        consider(
            next.div_euclid(MINUTE_MS)
                .saturating_add(1)
                .saturating_mul(MINUTE_MS),
        );
    }
    wake
}

fn remaining_fill(window: &WindowView) -> f32 {
    let remaining = window.limit.saturating_sub(window.used);
    if remaining == 0 {
        return 0.0;
    }
    let ratio = remaining as f64 / window.limit as f64;
    ((ratio * TRACK_W as f64).round() as f32).clamp(1.0, TRACK_W)
}

/// Whether the signed-in account (or its in-flight refresh) owns a composer allowance indicator.
pub(crate) fn visible(s: &App) -> bool {
    let account = s.kernel.slots.get(&ACCOUNT_SLOT);
    matches!(
        &account.state,
        State::SignedIn { .. } | State::Refreshing { .. }
    )
}

fn indicator(
    p: &Pal,
    fill: Option<f32>,
    aria: String,
    tooltip: String,
    range: Option<(f64, f64, f64)>,
) -> El {
    let (outline, ink, track_fill) = if fill.is_some() {
        (p.muted.alpha(0.72), p.muted, p.muted.alpha(if p.dark { 0.16 } else { 0.11 }))
    } else {
        (p.faint, p.faint, p.faint)
    };
    let content = match fill {
        Some(fill_w) => el()
            .key("track")
            .size(TRACK_W, TRACK_H)
            .radius(1.0)
            .fill(track_fill)
            .children((fill_w > 0.0).then(|| el().key("remaining").size(fill_w, TRACK_H).radius(1.0).fill(ink))),
        None => el().key("unavailable-mark").size(5.0, 1.5).radius(0.75).fill(p.faint),
    };
    let battery = row()
        .key("battery")
        .gap(1.0)
        .center_y()
        .a11y_hidden()
        .child(
            el()
                .key("battery-body")
                .size(BODY_W, BODY_H)
                .radius(2.5)
                .border(1.0, outline)
                .center()
                .child(content),
        )
        .child(el().key("battery-nub").size(NUB_W, NUB_H).radius(1.0).fill(ink));
    let mut control = row()
        .key("five-hour-allowance")
        .role("meter")
        .label(aria)
        .focusable(true)
        .w(COMPOSER_WIDTH)
        .h(28.0)
        .center()
        .radius(6.0)
        .focus_inset(p)
        .hover(p.hover)
        .help(tooltip)
        .help_above()
        .child(battery);
    if let Some((value, min, max)) = range {
        control = control.range_value(value, min, max);
    }
    control
}

fn available(p: &Pal, window: &WindowView, now_ms: i64) -> El {
    let used = fmt_count(window.used);
    let limit = fmt_count(window.limit);
    let remaining_u64 = window.limit.saturating_sub(window.used);
    let remaining = fmt_count(remaining_u64);
    let timing = timing_label(window, now_ms);
    let aria = t!(
        "rune.athelia.account.five_hour_aria",
        used = used.as_str(),
        limit = limit.as_str(),
        remaining = remaining.as_str(),
        timing = timing.as_str()
    );
    let tooltip = t!(
        "rune.athelia.account.five_hour_tooltip",
        used = used.as_str(),
        limit = limit.as_str(),
        remaining = remaining.as_str(),
        timing = timing.as_str()
    );
    indicator(
        p,
        Some(remaining_fill(window)),
        aria,
        tooltip,
        Some((remaining_u64 as f64, 0.0, window.limit as f64)),
    )
}

enum Neutral {
    Stale,
    Unavailable,
    Refreshing,
}

fn unavailable(p: &Pal, reason: Neutral) -> El {
    let label = t!("rune.athelia.account.five_hour_unavailable").to_owned();
    let detail = match reason {
        Neutral::Stale => t!("rune.athelia.account.five_hour_stale_detail").to_owned(),
        Neutral::Unavailable => t!("rune.athelia.account.five_hour_unavailable_detail").to_owned(),
        Neutral::Refreshing => t!("rune.athelia.account.five_hour_refreshing_detail").to_owned(),
    };
    indicator(p, None, label.clone(), format!("{label} · {detail}"), None)
}

/// The composer toolbar's five-hour allowance battery, rendered only for a verified signed-in
/// profile or an in-flight refresh of it. Sign-out, revoke, and account changes clear it
/// immediately because those states return `None`.
pub(crate) fn composer(s: &App, p: &Pal) -> Option<El> {
    let account = s.kernel.slots.get(&ACCOUNT_SLOT);
    match &account.state {
        State::Refreshing { .. } => return Some(unavailable(p, Neutral::Refreshing)),
        State::SignedIn { profile, notice } => {
            if notice.is_some() {
                return Some(unavailable(p, Neutral::Stale));
            }
            let Some(window) = profile.windows.iter().find(|window| window.label == "5-hour") else {
                return Some(unavailable(p, Neutral::Unavailable));
            };
            if window.limit == 0 {
                return Some(unavailable(p, Neutral::Unavailable));
            }
            let now_ms = s.now_minute_ms();
            if profile.refreshed_at_ms > 0
                && profile.refreshed_at_ms.saturating_add(FIVE_HOUR_MS) <= now_ms
            {
                return Some(unavailable(p, Neutral::Stale));
            }
            if window.resets_at_ms > 0 && window.resets_at_ms <= now_ms {
                return Some(unavailable(p, Neutral::Stale));
            }
            if window.next_credit_at_ms.is_some_and(|at| at < now_ms) {
                return Some(unavailable(p, Neutral::Stale));
            }
            Some(available(p, window, now_ms))
        }
        _ => None,
    }
}
