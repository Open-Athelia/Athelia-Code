//! Server-derived Athelia run-out offers (`GET /api/device/offers`) contract validation.
//!
//! The account server owns all prices, credits, fees, renewal facts and availability. Native
//! validates and displays those values without calculating plan allowances, prices or checkout
//! actions. Every action simply opens the trusted `/console?tab=billing` page; unavailable offers
//! are display-only and never enabled.

use serde_json::Value;

use super::model::QuotaView;

const MAX_RECHARGE_OPTIONS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OfferCurrency {
    Inr,
    Usd,
}

impl OfferCurrency {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "INR" => Some(Self::Inr),
            "USD" => Some(Self::Usd),
            _ => None,
        }
    }

    pub(super) fn symbol(self) -> &'static str {
        match self {
            Self::Inr => "\u{20b9}",
            Self::Usd => "$",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RenewalView {
    pub(super) active: bool,
    pub(super) reason: Option<String>,
    pub(super) price_display: Option<String>,
    pub(super) next_at_ms: Option<i64>,
    pub(super) access_ends_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RechargeView {
    pub(super) pack_id: String,
    pub(super) label: String,
    pub(super) credits: u64,
    pub(super) price_display: String,
    pub(super) available: bool,
    pub(super) reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RechargeOffers {
    pub(super) available: bool,
    pub(super) recommended: Option<RechargeView>,
    pub(super) options: Vec<RechargeView>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UpgradeKind {
    Subscribe,
    Upgrade,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct UpgradeView {
    pub(super) kind: UpgradeKind,
    pub(super) available: bool,
    pub(super) reason: Option<String>,
    pub(super) to_plan_key: String,
    pub(super) to_plan_name: String,
    pub(super) price_display: String,
    pub(super) next_renewal_price_display: String,
    pub(super) allowance_delta: u64,
    pub(super) retains_renewal_date: bool,
    pub(super) renewal_date_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OffersView {
    pub(super) currency: OfferCurrency,
    pub(super) plan_name: String,
    pub(super) exhausted: bool,
    pub(super) quota: QuotaView,
    pub(super) wallet_recharge_credits: i64,
    pub(super) renewal: RenewalView,
    pub(super) recharge: RechargeOffers,
    pub(super) upgrade: Option<UpgradeView>,
    pub(super) upgrade_unavailable_reason: Option<String>,
}

fn invalid() -> String {
    "invalid_account_response".to_owned()
}

fn object<'a>(value: &'a Value, pointer: &str) -> Result<&'a Value, String> {
    value.pointer(pointer).filter(|value| value.is_object()).ok_or_else(invalid)
}

fn bool_field(obj: &Value, key: &str) -> Result<bool, String> {
    obj.get(key).and_then(Value::as_bool).ok_or_else(invalid)
}

fn u64_field(obj: &Value, key: &str) -> Result<u64, String> {
    obj.get(key).and_then(Value::as_u64).ok_or_else(invalid)
}

fn optional_u64(obj: &Value, key: &str) -> Result<Option<u64>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_u64().map(Some).ok_or_else(invalid),
    }
}

fn optional_i64_nonneg(obj: &Value, key: &str) -> Result<Option<i64>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_i64().filter(|value| *value >= 0).map(Some).ok_or_else(invalid),
    }
}

fn text_field(obj: &Value, key: &str, max_len: usize) -> Result<String, String> {
    let raw = obj.get(key).and_then(Value::as_str).ok_or_else(invalid)?;
    let cleaned = raw.trim();
    if cleaned.is_empty() || cleaned.len() > max_len || cleaned.chars().any(|ch| ch.is_control()) {
        return Err(invalid());
    }
    Ok(cleaned.to_owned())
}

fn safe_code(raw: &str, max_len: usize) -> Option<String> {
    let value = raw.trim();
    (!value.is_empty()
        && value.len() <= max_len
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'))
    .then(|| value.to_owned())
}

fn code_field(obj: &Value, key: &str, max_len: usize) -> Result<String, String> {
    let raw = obj.get(key).and_then(Value::as_str).ok_or_else(invalid)?;
    safe_code(raw, max_len).ok_or_else(invalid)
}

fn optional_code(obj: &Value, key: &str, max_len: usize) -> Result<Option<String>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(raw)) => safe_code(raw, max_len).map(Some).ok_or_else(invalid),
        _ => Err(invalid()),
    }
}

/// Display-only JSON number normalization. It never participates in billing, quota or price
/// arithmetic; the server's exact `priceMinor` remains authoritative.
fn display_number(value: &Value) -> Option<String> {
    let Value::Number(number) = value else { return None };
    if let Some(integer) = number.as_u64() {
        return Some(integer.to_string());
    }
    if number.as_i64().is_some_and(|integer| integer < 0) {
        return None;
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

fn required_price(obj: &Value, key: &str) -> Result<String, String> {
    obj.get(key).and_then(display_number).ok_or_else(invalid)
}

fn optional_price(obj: &Value, key: &str) -> Result<Option<String>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => display_number(value).map(Some).ok_or_else(invalid),
    }
}

fn validate_ratio(obj: &Value) -> Result<(), String> {
    match obj.get("ratio") {
        None | Some(Value::Null) => Ok(()),
        Some(value) if value.is_object() => Ok(()),
        Some(_) => Err(invalid()),
    }
}

fn quota_from_offers(value: &Value) -> Result<QuotaView, String> {
    if !value.is_object() {
        return Err(invalid());
    }
    let ok = bool_field(value, "ok")?;
    if ok {
        return Ok(QuotaView { ok: true, code: None, reason: None, resets_at_ms: None, window: None });
    }
    let code = code_field(value, "code", 64)?;
    let reason = text_field(value, "reason", 16)?;
    if !matches!(reason.as_str(), "requests" | "tokens" | "cost") {
        return Err(invalid());
    }
    let raw_window = text_field(value, "window", 16)?;
    let window = match raw_window.as_str() {
        "fiveHour" | "daily" | "monthly" => Some(raw_window.clone()),
        // Stale legacy field: ignore its window label but preserve the server denial.
        "weekly" => None,
        _ => return Err(invalid()),
    };
    let resets_at_ms = optional_i64_nonneg(value, "resetsAt")?.ok_or_else(invalid)?;
    Ok(QuotaView {
        ok: false,
        code: Some(code),
        reason: Some(reason),
        resets_at_ms: Some(resets_at_ms),
        window,
    })
}

fn renewal_from_value(value: &Value) -> Result<RenewalView, String> {
    if !value.is_object() {
        return Err(invalid());
    }
    let active = bool_field(value, "active")?;
    let reason = optional_code(value, "reason", 64)?;
    let price_minor = optional_u64(value, "priceMinor")?;
    let price_display = optional_price(value, "price")?;
    if price_minor.is_some() != price_display.is_some() {
        return Err(invalid());
    }
    match value.get("interval") {
        None | Some(Value::Null) => {}
        Some(Value::String(interval)) if interval == "month" => {}
        _ => return Err(invalid()),
    }
    let interval_present = value.get("interval").is_some_and(|interval| interval.as_str() == Some("month"));
    let next_at_ms = optional_i64_nonneg(value, "nextAt")?;
    let access_ends_at_ms = optional_i64_nonneg(value, "accessEndsAt")?;
    if active && (reason.is_some() || price_display.is_none() || !interval_present || next_at_ms.is_none()) {
        return Err(invalid());
    }
    Ok(RenewalView { active, reason, price_display, next_at_ms, access_ends_at_ms })
}

fn recharge_offer_from_value(value: &Value, currency: OfferCurrency) -> Result<RechargeView, String> {
    if !value.is_object() {
        return Err(invalid());
    }
    let pack_id = code_field(value, "packId", 64)?;
    let label = text_field(value, "label", 64)?;
    let credits = u64_field(value, "credits")?;
    if credits == 0 {
        return Err(invalid());
    }
    let _price_minor = u64_field(value, "priceMinor")?;
    let price_display = required_price(value, "price")?;
    let offer_currency = OfferCurrency::parse(&text_field(value, "currency", 8)?).ok_or_else(invalid)?;
    if offer_currency != currency {
        return Err(invalid());
    }
    let _provider = code_field(value, "provider", 32)?;
    let available = bool_field(value, "available")?;
    let reason = optional_code(value, "reason", 64)?;
    if available != reason.is_none() {
        return Err(invalid());
    }
    validate_ratio(value)?;
    Ok(RechargeView { pack_id, label, credits, price_display, available, reason })
}

fn recharge_from_value(value: &Value, currency: OfferCurrency) -> Result<RechargeOffers, String> {
    if !value.is_object() {
        return Err(invalid());
    }
    let available = bool_field(value, "available")?;
    let recommended = match value.get("recommended") {
        None | Some(Value::Null) => None,
        Some(raw) => Some(recharge_offer_from_value(raw, currency)?),
    };
    let options_value = value.get("options").and_then(Value::as_array).ok_or_else(invalid)?;
    if options_value.len() > MAX_RECHARGE_OPTIONS {
        return Err(invalid());
    }
    let mut options = Vec::with_capacity(options_value.len());
    for raw in options_value {
        let offer = recharge_offer_from_value(raw, currency)?;
        if options.iter().any(|existing: &RechargeView| existing.pack_id == offer.pack_id) {
            return Err(invalid());
        }
        options.push(offer);
    }
    if options.iter().any(|offer| offer.available) != available {
        return Err(invalid());
    }
    if let Some(recommended) = &recommended
        && !options.iter().any(|offer| offer == recommended)
    {
        return Err(invalid());
    }
    if available && !recommended.as_ref().is_some_and(|offer| offer.available) {
        return Err(invalid());
    }
    Ok(RechargeOffers { available, recommended, options })
}

fn upgrade_from_value(value: &Value) -> Result<UpgradeView, String> {
    if !value.is_object() {
        return Err(invalid());
    }
    let kind = match text_field(value, "kind", 16)?.as_str() {
        "subscribe" => UpgradeKind::Subscribe,
        "upgrade" => UpgradeKind::Upgrade,
        _ => return Err(invalid()),
    };
    let action = text_field(value, "action", 16)?;
    if !matches!(
        (kind, action.as_str()),
        (UpgradeKind::Subscribe, "checkout") | (UpgradeKind::Upgrade, "upgrade")
    ) {
        return Err(invalid());
    }
    let _provider = code_field(value, "provider", 32)?;
    let available = bool_field(value, "available")?;
    let reason = optional_code(value, "reason", 64)?;
    if available != reason.is_none() {
        return Err(invalid());
    }
    let _from_plan_key = code_field(value, "fromPlanKey", 64)?;
    let _from_plan_name = text_field(value, "fromPlanName", 128)?;
    let to_plan_key = code_field(value, "toPlanKey", 64)?;
    let to_plan_name = text_field(value, "toPlanName", 128)?;
    let _from_price_minor = u64_field(value, "fromPriceMinor")?;
    let _target_price_minor = u64_field(value, "targetPriceMinor")?;
    let price_minor = u64_field(value, "priceMinor")?;
    if price_minor == 0 {
        return Err(invalid());
    }
    let price_display = required_price(value, "price")?;
    let _next_renewal_price_minor = u64_field(value, "nextRenewalPriceMinor")?;
    let next_renewal_price_display = required_price(value, "nextRenewalPrice")?;
    let allowance_delta = u64_field(value, "allowanceDelta")?;
    let _target_monthly_tokens = u64_field(value, "targetMonthlyTokens")?;
    if allowance_delta == 0 {
        return Err(invalid());
    }
    let retains_renewal_date = bool_field(value, "retainsRenewalDate")?;
    let renewal_date_ms = optional_i64_nonneg(value, "renewalDate")?;
    validate_ratio(value)?;
    Ok(UpgradeView {
        kind,
        available,
        reason,
        to_plan_key,
        to_plan_name,
        price_display,
        next_renewal_price_display,
        allowance_delta,
        retains_renewal_date,
        renewal_date_ms,
    })
}

/// Strictly validates the additive `GET /api/device/offers` response. Malformed values are never
/// defaulted or shown as fabricated offers.
pub(super) fn parse_device_offers(value: &Value) -> Result<OffersView, String> {
    if value.pointer("/object").and_then(Value::as_str) != Some("athelia.device.offers")
        || value.pointer("/schema").and_then(Value::as_str) != Some("athelia.billing-offers.v1")
    {
        return Err(invalid());
    }
    let _generated_at_ms = value.get("generatedAt").and_then(Value::as_i64).filter(|value| *value >= 0).ok_or_else(invalid)?;
    let currency = OfferCurrency::parse(&text_field(value, "currency", 8)?).ok_or_else(invalid)?;
    let plan = object(value, "/plan")?;
    let _plan_id = code_field(plan, "id", 64)?;
    let plan_name = text_field(plan, "name", 128)?;
    let _plan_group = text_field(plan, "group", 128)?;
    let _description = text_field(plan, "description", 1024)?;
    let _plan_available = bool_field(plan, "available")?;
    let prices = plan.get("prices").and_then(Value::as_object).ok_or_else(invalid)?;
    for key in ["INR", "USD"] {
        match prices.get(key) {
            Some(Value::Null) => {}
            Some(number) if display_number(number).is_some() => {}
            _ => return Err(invalid()),
        }
    }
    let _price_usd = optional_price(plan, "priceUsd")?;
    let _price_inr = optional_price(plan, "priceInr")?;
    let limits = plan.get("limits").and_then(Value::as_object).ok_or_else(invalid)?;
    for key in ["monthlyRequests", "monthlyTokens", "requestsPerMinute", "maxConcurrent"] {
        let _ = limits.get(key).and_then(Value::as_u64).ok_or_else(invalid)?;
    }
    let monthly_tokens = u64_field(value, "monthlyTokens")?;
    if monthly_tokens == 0 {
        return Err(invalid());
    }
    let _monthly_tokens = monthly_tokens;
    let exhausted = bool_field(value, "exhausted")?;
    let quota = quota_from_offers(value.get("quota").ok_or_else(invalid)?)?;
    if exhausted != !quota.ok {
        return Err(invalid());
    }
    let wallet = object(value, "/wallet")?;
    let wallet_recharge_credits = wallet.get("rechargeCredits").and_then(Value::as_i64).ok_or_else(invalid)?;
    let renewal = renewal_from_value(value.get("renewal").ok_or_else(invalid)?)?;
    let recharge = recharge_from_value(value.get("recharge").ok_or_else(invalid)?, currency)?;
    let upgrade = match value.get("upgrade") {
        None | Some(Value::Null) => None,
        Some(raw) => Some(upgrade_from_value(raw)?),
    };
    let upgrade_unavailable_reason = optional_code(value, "upgradeUnavailableReason", 64)?;
    Ok(OffersView {
        currency,
        plan_name,
        exhausted,
        quota,
        wallet_recharge_credits,
        renewal,
        recharge,
        upgrade,
        upgrade_unavailable_reason,
    })
}
