//! Parsing, destination validation and display copy for server-authoritative Athelia plan/window
//! limit refusals.

use rune::LocalTime;
use serde_json::Value;
use session_view::turn_errors::{date_time, short_time};

use super::{LimitAmount, LimitKind, LimitNotice, LimitUnit, clean_text, valid_window};
use crate::account::http::{self, WebPage};

fn parse_plan_field(err: &Value) -> (Option<String>, Option<String>, Option<String>) {
    match err.get("plan") {
        Some(Value::String(id)) => (
            Some(id.chars().take(64).collect()),
            err.get("planName").and_then(Value::as_str).and_then(|s| clean_text(s, 64)),
            err.get("planGroup").and_then(Value::as_str).and_then(|s| clean_text(s, 64)),
        ),
        Some(Value::Object(obj)) => (
            obj.get("id").and_then(Value::as_str).map(|s| s.chars().take(64).collect()),
            obj.get("name").and_then(Value::as_str).and_then(|s| clean_text(s, 64)),
            obj.get("group").and_then(Value::as_str).and_then(|s| clean_text(s, 64)),
        ),
        _ => (None, None, None),
    }
}

fn parse_amount(value: Option<&Value>, unit: Option<LimitUnit>) -> Option<LimitAmount> {
    let value = value?;
    match unit {
        Some(LimitUnit::Usd) => parse_usd_display(value).map(LimitAmount::Usd),
        Some(LimitUnit::Requests | LimitUnit::Credits) | None => value.as_u64().map(LimitAmount::Integer),
    }
}

/// Formats a finite non-negative JSON decimal (for example `0.25` or `1e-7`) as a bounded display
/// string using string operations only. It performs no floating-point arithmetic and is never used
/// for billing or quota calculations.
fn parse_usd_display(value: &Value) -> Option<String> {
    let Value::Number(number) = value else { return None };
    if let Some(integer) = number.as_u64() {
        return Some(integer.to_string());
    }
    normalize_decimal(&number.to_string())
}

fn normalize_decimal(raw: &str) -> Option<String> {
    let raw = raw.strip_prefix('+').unwrap_or(raw);
    if raw.is_empty() || raw.starts_with('-') {
        return None;
    }
    let (mantissa, exponent) = match raw.find(['e', 'E']) {
        Some(at) => {
            let exp: i32 = raw[at + 1..].parse().ok()?;
            if !(-12..=12).contains(&exp) {
                return None;
            }
            (&raw[..at], exp)
        }
        None => (raw, 0),
    };
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if int.is_empty()
        || !int.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
        || int.len() + frac.len() > 24
    {
        return None;
    }
    let mut digits = String::with_capacity(int.len() + frac.len());
    digits.push_str(int);
    digits.push_str(frac);
    let point = int.len() as i32 + exponent;
    if !(-24..=36).contains(&point) {
        return None;
    }
    let plain = if point <= 0 {
        let zeros = usize::try_from(-point).ok()?;
        if zeros > 24 {
            return None;
        }
        format!("0.{}{digits}", "0".repeat(zeros))
    } else if (point as usize) >= digits.len() {
        let zeros = point as usize - digits.len();
        if zeros > 24 {
            return None;
        }
        format!("{digits}{}", "0".repeat(zeros))
    } else {
        let at = point as usize;
        format!("{}.{}", &digits[..at], &digits[at..])
    };
    let (whole, fraction) = plain.split_once('.').unwrap_or((plain.as_str(), ""));
    let whole = whole.trim_start_matches('0');
    let whole = if whole.is_empty() { "0" } else { whole };
    let fraction = fraction.trim_end_matches('0');
    let normalized = if fraction.is_empty() { whole.to_owned() } else { format!("{whole}.{fraction}") };
    (normalized.len() <= 40).then_some(normalized)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConsoleAction {
    Upgrade,
    Recharge,
}

fn valid_plan_key(value: &str) -> bool {
    let mut chars = value.bytes();
    let Some(first) = chars.next() else { return false };
    value.len() <= 32
        && first.is_ascii_lowercase()
        && value != "free"
        && chars.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Accepts only the exact canonical server-owned console action URLs:
/// `{origin}/console?tab=billing&action=upgrade&plan={key}&currency={INR|USD}` or
/// `{origin}/console?tab=billing&action=recharge&pack={pack}&currency={INR|USD}`.
/// No other origin, path, query key, ordering, fragment or encoding is allowed.
fn valid_action_url(raw: &str, action: ConsoleAction) -> Option<String> {
    let origin = http::configured_web_origin()?;
    if raw.len() > 512 {
        return None;
    }
    let prefix = match action {
        ConsoleAction::Upgrade => format!("{origin}/console?tab=billing&action=upgrade&plan="),
        ConsoleAction::Recharge => format!("{origin}/console?tab=billing&action=recharge&pack="),
    };
    let rest = raw.strip_prefix(prefix.as_str())?;
    let (value, currency) = rest.split_once("&currency=")?;
    if !matches!(currency, "INR" | "USD") {
        return None;
    }
    let valid = match action {
        ConsoleAction::Upgrade => valid_plan_key(value),
        ConsoleAction::Recharge => matches!(value, "mini" | "small" | "medium" | "large" | "mega"),
    };
    valid.then(|| raw.to_owned())
}

fn parse_action_url(raw: Option<&str>, action: ConsoleAction) -> Option<String> {
    let raw = raw?;
    if let Some(url) = valid_action_url(raw, action) {
        return Some(url);
    }
    if !raw.starts_with("/console?") || raw.len() > 512 {
        return None;
    }
    let origin = http::configured_web_origin()?;
    let candidate = format!("{origin}{raw}");
    valid_action_url(&candidate, action)
}

pub(super) fn is_trusted_notice_url(url: &str) -> bool {
    url.len() <= 512
        && (http::is_allowed_page_url(WebPage::Billing, url)
            || valid_action_url(url, ConsoleAction::Upgrade).is_some()
            || valid_action_url(url, ConsoleAction::Recharge).is_some())
}

fn parse_upgrade_url(err: &Value) -> Option<String> {
    let origin = http::configured_web_origin()?;
    let allowed = |url: &str| url.len() <= 512 && http::is_allowed_page_url(WebPage::Billing, url);
    if let Some(url) = err.get("upgradeUrl").and_then(Value::as_str) {
        return allowed(url).then(|| url.to_owned());
    }
    let path = err
        .get("upgradePath")
        .and_then(Value::as_str)
        .or_else(|| err.pointer("/links/billing").and_then(Value::as_str))?;
    if path != "/console?tab=billing" {
        return None;
    }
    let candidate = format!("{origin}{path}");
    allowed(&candidate).then_some(candidate)
}

pub(super) fn parse_notice(data: &Value) -> Option<LimitNotice> {
    let err = data.get("error")?;
    let body = err.pointer("/response/body").and_then(Value::as_str)?;
    let parsed: Value = serde_json::from_str(body).ok()?;
    let inner = parsed.get("error")?;
    let code = inner.get("code").and_then(Value::as_str)?;
    // Only authoritative hard-cap / plan-limit refusals enter this limit state. Transient 429s
    // (rate_limited, concurrency_limited, provider_priority_limited, upstream_rate_limited) and
    // service/availability errors are left to the ordinary turn error/retry surface: they never
    // show purchase actions or a hard-cap notice here.
    let kind = match code {
        "plan_limit" => LimitKind::PlanLimit,
        "model_not_allowed_for_plan" => LimitKind::ModelNotAllowed,
        "upstream_budget_exhausted" => LimitKind::UpstreamBudget,
        _ => return None,
    };
    let status = err.get("status").and_then(Value::as_u64);
    if kind == LimitKind::PlanLimit && status != Some(429) {
        return None;
    }
    if kind == LimitKind::ModelNotAllowed && status != Some(403) {
        return None;
    }
    let resets_at_ms = inner.get("resetsAt").and_then(Value::as_i64);
    let (plan_id, plan_name, plan_group) = parse_plan_field(inner);
    let window = inner.get("window").and_then(Value::as_str).filter(|w| valid_window(w)).map(str::to_owned);
    let reason = inner.get("reason").and_then(Value::as_str).and_then(|s| clean_text(s, 32));
    let unit = LimitUnit::parse(inner.get("unit").and_then(Value::as_str), reason.as_deref());
    let used = parse_amount(inner.get("used"), unit);
    let limit = parse_amount(inner.get("limit"), unit);
    let remaining = parse_amount(inner.get("remaining").or_else(|| inner.get("available")), unit);
    let message = inner
        .get("message")
        .and_then(Value::as_str)
        .and_then(|s| clean_text(s, 300))
        .unwrap_or_else(|| match kind {
            LimitKind::PlanLimit => "Your Athelia plan has reached its current limit.".to_owned(),
            LimitKind::RateLimited => "Too many requests on this account. Wait briefly before trying again.".to_owned(),
            LimitKind::ConcurrencyLimited => "This account already has its allowed requests running.".to_owned(),
            LimitKind::ModelNotAllowed => "This model is not available on your plan.".to_owned(),
            LimitKind::UpstreamBudget => "The Athelia gateway budget is exhausted for this period.".to_owned(),
        });
    let hard_cap = match inner.get("hardCap").and_then(Value::as_bool) {
        Some(value) => value,
        None => match kind {
            LimitKind::PlanLimit => reason.as_deref() != Some("tokens"),
            LimitKind::UpstreamBudget | LimitKind::ModelNotAllowed => true,
            _ => false,
        },
    };
    let balance = inner
        .get("balanceExhausted")
        .and_then(Value::as_bool)
        .or_else(|| inner.get("balance").and_then(Value::as_bool))
        .unwrap_or_else(|| {
            kind == LimitKind::PlanLimit
                && reason.as_deref() == Some("tokens")
                && (inner.get("kind").and_then(Value::as_str).is_some_and(|k| matches!(k, "balance" | "balance_exhausted" | "credits"))
                    || message.to_ascii_lowercase().contains("recharge balance")
                    || message.to_ascii_lowercase().contains("balance is exhausted"))
        });
    // Server-authoritative eligibility (when present) gates the Recharge/Upgrade actions and supplies
    // the exact allowlisted target-specific console URLs. Older servers without `eligibility` keep
    // the local offers-based fallback in the tray.
    let eligibility = inner.get("eligibility").filter(|value| value.is_object());
    let legacy_upgrade_url = parse_upgrade_url(inner);
    let eligibility_upgrade_url = parse_action_url(
        eligibility.and_then(|e| e.pointer("/upgrade/url")).and_then(Value::as_str),
        ConsoleAction::Upgrade,
    );
    let eligibility_recharge_url = parse_action_url(
        eligibility.and_then(|e| e.pointer("/recharge/url")).and_then(Value::as_str),
        ConsoleAction::Recharge,
    )
    .or_else(|| parse_action_url(inner.get("rechargeUrl").and_then(Value::as_str), ConsoleAction::Recharge))
    .or_else(|| parse_action_url(inner.get("rechargePath").and_then(Value::as_str), ConsoleAction::Recharge));
    let (recharge_eligible, upgrade_eligible, upgrade_url, recharge_url) = match eligibility {
        Some(eligible) => {
            let recharge_ok = eligible.pointer("/recharge/eligible").and_then(Value::as_bool).unwrap_or(false);
            let upgrade_ok = eligible.pointer("/upgrade/eligible").and_then(Value::as_bool).unwrap_or(false);
            (
                Some(recharge_ok),
                Some(upgrade_ok),
                if upgrade_ok { eligibility_upgrade_url.or(legacy_upgrade_url) } else { None },
                if recharge_ok { eligibility_recharge_url } else { None },
            )
        }
        None => (None, None, legacy_upgrade_url, eligibility_recharge_url),
    };
    Some(LimitNotice {
        kind,
        plan_id,
        plan_name,
        plan_group,
        window,
        reason,
        unit,
        used,
        limit,
        remaining,
        resets_at_ms,
        hard_cap,
        balance,
        message,
        upgrade_url,
        recharge_url,
        recharge_eligible,
        upgrade_eligible,
    })
}

fn format_amount(amount: &LimitAmount) -> String {
    match amount {
        LimitAmount::Integer(value) => value.to_string(),
        LimitAmount::Usd(value) => format!("${value}"),
    }
}

pub(super) fn used_limit_line(notice: &LimitNotice) -> Option<String> {
    let (used, limit) = (notice.used.as_ref()?, notice.limit.as_ref()?);
    let suffix = match notice.unit {
        Some(LimitUnit::Requests) => " requests",
        Some(LimitUnit::Credits) => " credits",
        Some(LimitUnit::Usd) | None => "",
    };
    Some(format!("{} / {} used{suffix}", format_amount(used), format_amount(limit)))
}

pub(super) fn window_label(window: &str) -> &'static str {
    match window {
        "fiveHour" => "5-hour window",
        "daily" => "Daily window",
        "monthly" => "Monthly window",
        _ => "Current window",
    }
}

pub(super) fn reset_label(reset_at: Option<i64>, now_ms: i64) -> String {
    let Some(at) = reset_at else { return "Reset time unavailable".to_owned() };
    let when = if at > now_ms {
        let (t, today) = (LocalTime::at(at), LocalTime::at(now_ms));
        let same_day = (t.year, t.month, t.day) == (today.year, today.month, today.day) && at - now_ms < 86_400_000;
        if same_day { short_time(t) } else { date_time(t) }
    } else {
        "soon".to_owned()
    };
    format!("Resets {when}")
}

fn window_title_label(window: Option<&str>) -> &'static str {
    match window {
        Some("fiveHour") => "5-hour",
        Some("daily") => "Daily",
        Some("monthly") => "Monthly",
        _ => "Plan",
    }
}

pub(super) fn notice_title(notice: &LimitNotice) -> String {
    match notice.kind {
        LimitKind::ModelNotAllowed => "Model not available on this plan".to_owned(),
        LimitKind::RateLimited => "Rate limit reached - try again shortly".to_owned(),
        LimitKind::ConcurrencyLimited => "Concurrent request limit reached".to_owned(),
        LimitKind::UpstreamBudget => "Athelia usage budget reached".to_owned(),
        LimitKind::PlanLimit if notice.hard_cap => match notice.reason.as_deref() {
            Some("requests") => format!("{} request limit reached", window_title_label(notice.window.as_deref())),
            Some("cost") => format!("{} usage allowance reached", window_title_label(notice.window.as_deref())),
            Some("tokens") => format!("{} credit limit reached", window_title_label(notice.window.as_deref())),
            _ => "Plan limit reached".to_owned(),
        },
        LimitKind::PlanLimit if notice.balance => "Balance exhausted".to_owned(),
        LimitKind::PlanLimit => match notice.window.as_deref() {
            Some(window) => format!("{} limit reached", window_title_label(Some(window))),
            None => "Credit limit reached".to_owned(),
        },
    }
}

pub(super) fn remaining_line(notice: &LimitNotice) -> Option<String> {
    let remaining = notice.remaining.as_ref()?;
    let suffix = match notice.unit {
        Some(LimitUnit::Requests) => " requests",
        Some(LimitUnit::Credits) => " credits",
        Some(LimitUnit::Usd) | None => "",
    };
    Some(format!("Remaining: {}{suffix}", format_amount(remaining)))
}
