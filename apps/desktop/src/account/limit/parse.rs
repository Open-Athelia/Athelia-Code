//! Parsing for server-authoritative Athelia plan/window limit refusals.

use serde_json::Value;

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
    let upgrade_url = parse_upgrade_url(inner);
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
    })
}
