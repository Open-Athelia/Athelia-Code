//! Server-authoritative Athelia plan/window limit state and in-app limit panel.
//!
//! Native never calculates plan allowances or prices. A structured gateway refusal (or account
//! `/limits` `quota.ok:false`) activates the limit state, blocks speculative retries and new model
//! requests, preserves the transcript/draft, and offers trusted browser plan/billing links plus an
//! explicit refresh. Only an explicit refresh/return from billing can clear a plan limit early.

use std::collections::HashSet;
use std::time::Duration;

use opencode_kit::client::Write;
use opencode_ui::focus::FocusExt;
use opencode_ui::palette::Pal;
use opencode_ui::style::{UI, UI_MED, dock_w};
use opencode_kernel::{Feature, KernelBuilder, Slot};
use rune::{El, LocalTime, Tx, col, icon, row, text};
use rune_theme_opencode::icons as ic;
use serde_json::Value;
use session_view::turn_errors::{date_time, short_time};

use crate::App;

use super::http::{self, WebPage};
use super::model::{Profile, QuotaView};

const LIMIT_STORAGE: &str = "athelia.limit";
const MAX_HANDLED: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LimitKind {
    PlanLimit,
    RateLimited,
    ConcurrencyLimited,
    ModelNotAllowed,
    UpstreamBudget,
}

impl LimitKind {
    fn blocking(self) -> bool {
        !matches!(self, Self::ModelNotAllowed)
    }

    fn clears_at_reset(self) -> bool {
        matches!(self, Self::PlanLimit | Self::RateLimited | Self::ConcurrencyLimited)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LimitUnit {
    Requests,
    Credits,
    Usd,
}

impl LimitUnit {
    fn parse(raw: Option<&str>, reason: Option<&str>) -> Option<Self> {
        match raw {
            Some("requests") => Some(Self::Requests),
            Some("credits") => Some(Self::Credits),
            Some("usd") => Some(Self::Usd),
            Some(_) => None,
            None => Self::from_reason(reason),
        }
    }

    fn from_reason(reason: Option<&str>) -> Option<Self> {
        match reason {
            Some("requests") => Some(Self::Requests),
            Some("tokens") => Some(Self::Credits),
            Some("cost") => Some(Self::Usd),
            _ => None,
        }
    }
}

/// Display-only parsed refusal amount. Requests/credits stay exact integers; USD stays a bounded
/// decimal string for display and is never used for quota, billing or other arithmetic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum LimitAmount {
    Integer(u64),
    Usd(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LimitNotice {
    pub(super) kind: LimitKind,
    pub(super) plan_id: Option<String>,
    pub(super) plan_name: Option<String>,
    pub(super) plan_group: Option<String>,
    pub(super) window: Option<String>,
    pub(super) reason: Option<String>,
    pub(super) unit: Option<LimitUnit>,
    pub(super) used: Option<LimitAmount>,
    pub(super) limit: Option<LimitAmount>,
    pub(super) remaining: Option<LimitAmount>,
    pub(super) resets_at_ms: Option<i64>,
    pub(super) hard_cap: bool,
    pub(super) balance: bool,
    pub(super) message: String,
    pub(super) upgrade_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum State {
    Inactive,
    Active { notice: LimitNotice },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Panel {
    #[default]
    Hidden,
    Shown,
}

#[derive(Default)]
pub(super) struct LimitState {
    pub(super) state: State,
    pub(super) panel: Panel,
    handled: HashSet<String>,
    interrupted: HashSet<String>,
    retry_interrupted: HashSet<String>,
    pending_refresh_on_focus: bool,
}

impl Default for State {
    fn default() -> Self {
        Self::Inactive
    }
}

static LIMIT: Slot<LimitState> = Slot::new();

pub(crate) fn version(s: &App) -> u64 {
    s.kernel.slots.version(&LIMIT)
}

pub(crate) struct LimitFeature;

impl Feature<App> for LimitFeature {
    fn id(&self) -> &'static str {
        "feature.athelia-limit"
    }

    fn register(&self, builder: &mut KernelBuilder<App>) {
        builder.register_slot(&LIMIT);
        builder.schedule(crate::tick::stage::REACT_STATUS, "athelia.limit.poll", |s, _, tx| poll(s, tx));
    }
}

fn clean_text(raw: &str, max: usize) -> Option<String> {
    let cleaned = raw
        .chars()
        .filter(|ch| !ch.is_control() || *ch == '\n' || *ch == '\t')
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!cleaned.is_empty()).then(|| cleaned.chars().take(max).collect())
}

fn valid_window(value: &str) -> bool {
    matches!(value, "fiveHour" | "daily" | "monthly")
}

fn window_view_label(window: &str) -> Option<&'static str> {
    match window {
        "fiveHour" => Some("5-hour"),
        "daily" => Some("Today"),
        "monthly" => Some("This month"),
        _ => None,
    }
}

fn notice_from_profile(profile: &Profile, quota: &QuotaView, previous: Option<&LimitNotice>) -> LimitNotice {
    let window = quota.window.clone();
    let reason = quota.reason.clone();
    let unit = LimitUnit::from_reason(reason.as_deref());
    // `/api/device/limits` window used/limit values are credit units; only use them for token
    // refusals. Request/cost refusals retain previously parsed server values (if any) so a credit
    // count is never displayed as requests or USD.
    let (used, limit, remaining) = if reason.as_deref() == Some("tokens") {
        window
            .as_deref()
            .and_then(window_view_label)
            .and_then(|label| profile.windows.iter().find(|win| win.label == label))
            .map(|win| (Some(LimitAmount::Integer(win.used)), Some(LimitAmount::Integer(win.limit)), Some(LimitAmount::Integer(win.limit.saturating_sub(win.used)))))
            .unwrap_or((
                previous.and_then(|p| p.used.clone()),
                previous.and_then(|p| p.limit.clone()),
                previous.and_then(|p| p.remaining.clone()),
            ))
    } else {
        (
            previous.and_then(|p| p.used.clone()),
            previous.and_then(|p| p.limit.clone()),
            previous.and_then(|p| p.remaining.clone()),
        )
    };
    let hard_cap = reason.as_deref() != Some("tokens");
    let plan_group = Some(profile.plan_group.clone()).filter(|g| !g.is_empty());
    let fallback = match reason.as_deref() {
        Some("requests") => format!("Your {} plan has reached its monthly request limit.", profile.plan_name),
        Some("tokens") => match window.as_deref() {
            Some("fiveHour") => format!("Your {} plan has reached its 5-hour credit limit.", profile.plan_name),
            Some("daily") => format!("Your {} plan has reached its daily credit limit.", profile.plan_name),
            Some("monthly") => format!("Your {} plan has reached its monthly credit limit.", profile.plan_name),
            _ => format!("Your {} plan has reached its current credit limit.", profile.plan_name),
        },
        Some("cost") => format!("Your {} plan has reached its monthly usage allowance.", profile.plan_name),
        _ => "Your Athelia plan has reached its current limit.".to_owned(),
    };
    LimitNotice {
        kind: LimitKind::PlanLimit,
        plan_id: Some(profile.plan_name.clone()),
        plan_name: Some(profile.plan_name.clone()),
        plan_group,
        window,
        reason,
        unit,
        used,
        limit,
        remaining,
        resets_at_ms: quota.resets_at_ms,
        hard_cap,
        balance: false,
        message: previous.map(|p| p.message.clone()).filter(|m| !m.is_empty()).unwrap_or(fallback),
        upgrade_url: previous.and_then(|p| p.upgrade_url.clone()),
    }
}

fn merge_profile(previous: Option<&LimitNotice>, next: LimitNotice) -> LimitNotice {
    if let Some(prev) = previous {
        if prev.unit.is_some()
            || prev.used.is_some()
            || prev.limit.is_some()
            || prev.upgrade_url.is_some()
            || prev.message != next.message
        {
            let mut merged = prev.clone();
            if merged.plan_name.is_none() {
                merged.plan_name = next.plan_name;
            }
            if merged.plan_group.is_none() {
                merged.plan_group = next.plan_group;
            }
            if merged.unit.is_none() {
                merged.unit = next.unit;
            }
            if merged.used.is_none() {
                merged.used = next.used;
            }
            if merged.limit.is_none() {
                merged.limit = next.limit;
            }
            if merged.upgrade_url.is_none() {
                merged.upgrade_url = next.upgrade_url;
            }
            if merged.resets_at_ms.is_none() {
                merged.resets_at_ms = next.resets_at_ms;
            }
            if merged.remaining.is_none() {
                merged.remaining = next.remaining;
            }
            if next.hard_cap {
                merged.hard_cap = true;
            }
            if next.balance {
                merged.balance = true;
            }
            return merged;
        }
    }
    next
}

/// Reconciles account `/limits` `quota` with the local limit state.
pub(crate) fn sync_from_profile(s: &mut App, profile: Option<&Profile>) {
    let Some(slot) = s.kernel.slots.try_get_mut(&LIMIT) else { return };
    let Some(profile) = profile else {
        if !matches!(slot.state, State::Inactive) || slot.panel != Panel::Hidden {
            slot.state = State::Inactive;
            slot.panel = Panel::Hidden;
        }
        return;
    };
    if profile.quota.ok {
        match &slot.state {
            State::Active { notice } if notice.kind == LimitKind::ModelNotAllowed => {}
            _ => {
                slot.state = State::Inactive;
                slot.panel = Panel::Hidden;
            }
        }
        return;
    }
    let previous = match &slot.state {
        State::Active { notice } => Some(notice.clone()),
        State::Inactive => None,
    };
    let kind_changed = previous.as_ref().is_none_or(|p| !matches!(p.kind, LimitKind::PlanLimit));
    let plan_changed = previous.as_ref().is_some_and(|p| {
        p.plan_name.as_deref() != Some(profile.plan_name.as_str()) || p.plan_group.as_deref() != Some(profile.plan_group.as_str())
    });
    if !kind_changed && !plan_changed && previous.as_ref().is_some_and(|p| p.resets_at_ms == profile.quota.resets_at_ms) {
        return;
    }
    let next = notice_from_profile(profile, &profile.quota, previous.as_ref());
    if previous.as_ref() == Some(&next) {
        return;
    }
    slot.state = State::Active { notice: merge_profile(previous.as_ref(), next) };
}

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

fn parse_notice(data: &Value) -> Option<LimitNotice> {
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

fn claim(handled: &mut HashSet<String>, key: String) -> bool {
    if handled.contains(&key) {
        return false;
    }
    if handled.len() >= MAX_HANDLED {
        handled.clear();
    }
    handled.insert(key);
    true
}

fn interrupt_once(s: &mut App, sid: &str, retry: bool) {
    if sid.is_empty() {
        return;
    }
    let write = {
        let Some(slot) = s.kernel.slots.try_get_mut(&LIMIT) else { return };
        let set = if retry { &mut slot.retry_interrupted } else { &mut slot.interrupted };
        if !set.insert(sid.to_owned()) {
            return;
        }
        if set.len() > MAX_HANDLED {
            set.clear();
            set.insert(sid.to_owned());
        }
        true
    };
    if write {
        let _ = s.write(Write::Interrupt(sid.to_owned()));
    }
}

/// Handles an authoritative structured gateway refusal from a live `session.step.failed` event.
pub(crate) fn on_step_failed(s: &mut App, sid: &str, data: &Value) -> bool {
    let Some(notice) = parse_notice(data) else { return false };
    let assistant = data.get("assistantMessageID").and_then(Value::as_str).unwrap_or("");
    let created = data.get("eventCreated").and_then(Value::as_i64).unwrap_or(0);
    let key = format!("{sid}:{assistant}:{created}");
    {
        let Some(slot) = s.kernel.slots.try_get_mut(&LIMIT) else { return false };
        if !claim(&mut slot.handled, key) {
            return false;
        }
        slot.state = State::Active { notice: notice.clone() };
        slot.panel = Panel::Shown;
    }
    if notice.kind == LimitKind::ModelNotAllowed {
        crate::status_toast::say(s, "Model unavailable on your plan", notice.message.clone());
    } else {
        interrupt_once(s, sid, false);
    }
    true
}

/// Suppresses speculative provider retries while an authoritative limit is active.
pub(crate) fn on_retry_scheduled(s: &mut App, sid: &str) -> bool {
    let active = match s.kernel.slots.try_untracked(&LIMIT) {
        Some(slot) => match &slot.state {
            State::Active { notice } => notice.kind != LimitKind::ModelNotAllowed,
            State::Inactive => false,
        },
        None => false,
    };
    if active {
        interrupt_once(s, sid, true);
    }
    active
}

pub(crate) fn on_session_deleted(s: &mut App, sid: &str) {
    if let Some(slot) = s.kernel.slots.try_get_mut(&LIMIT) {
        slot.interrupted.remove(sid);
        slot.retry_interrupted.remove(sid);
    }
}

/// Whether a plan/window/rate refusal currently blocks new model requests.
pub(crate) fn delivery_block(s: &App) -> bool {
    match s.kernel.slots.try_untracked(&LIMIT).map(|slot| &slot.state) {
        Some(State::Active { notice }) => notice.kind.blocking(),
        _ => false,
    }
}

pub(crate) fn open_panel(s: &mut App, tx: &mut Tx) {
    if let Some(slot) = s.kernel.slots.try_get_mut(&LIMIT)
        && matches!(slot.state, State::Active { .. })
    {
        slot.panel = Panel::Shown;
        tx.instant();
    }
}

pub(crate) fn dismiss_panel(s: &mut App, tx: &mut Tx) {
    if let Some(slot) = s.kernel.slots.try_get_mut(&LIMIT) {
        slot.panel = Panel::Hidden;
        tx.instant();
    }
}

fn active_notice(s: &App) -> Option<LimitNotice> {
    match s.kernel.slots.try_untracked(&LIMIT).map(|slot| &slot.state) {
        Some(State::Active { notice }) => Some(notice.clone()),
        _ => None,
    }
}

fn trusted_billing_url(s: &App, notice: Option<&LimitNotice>) -> Option<String> {
    if let Some(url) = notice.and_then(|n| n.upgrade_url.as_deref())
        && http::is_allowed_page_url(WebPage::Billing, url)
    {
        return Some(url.to_owned());
    }
    if let Some(profile) = super::signed_in_profile(s)
        && let Some(url) = profile.billing_url.as_deref()
        && http::is_allowed_page_url(WebPage::Billing, url)
    {
        return Some(url.to_owned());
    }
    let web = http::configured_web_origin()?;
    let candidate = format!("{web}/console?tab=billing");
    http::is_allowed_page_url(WebPage::Billing, &candidate).then_some(candidate)
}

pub(super) fn open_billing(s: &mut App, tx: &mut Tx) -> bool {
    let notice = active_notice(s);
    let Some(url) = trusted_billing_url(s, notice.as_ref()) else { return false };
    if crate::open_in::open_external(tx, &url) {
        if let Some(slot) = s.kernel.slots.try_get_mut(&LIMIT) {
            slot.pending_refresh_on_focus = true;
        }
        true
    } else {
        false
    }
}

fn format_amount(amount: &LimitAmount) -> String {
    match amount {
        LimitAmount::Integer(value) => value.to_string(),
        LimitAmount::Usd(value) => format!("${value}"),
    }
}

fn used_limit_line(notice: &LimitNotice) -> Option<String> {
    let (used, limit) = (notice.used.as_ref()?, notice.limit.as_ref()?);
    let suffix = match notice.unit {
        Some(LimitUnit::Requests) => " requests",
        Some(LimitUnit::Credits) => " credits",
        Some(LimitUnit::Usd) | None => "",
    };
    Some(format!("{} / {} used{suffix}", format_amount(used), format_amount(limit)))
}

pub(crate) fn refresh_now(s: &mut App, tx: &mut Tx) {
    super::refresh(s, tx);
    super::inference::reconcile_now(s, tx);
}

/// After returning from the browser plan/billing page, refresh once on window focus. Never
/// assumes an upgrade succeeded; the refreshed account quota remains authoritative.
pub(crate) fn on_window_focus(s: &mut App, focused: bool, tx: &mut Tx) {
    if !focused {
        return;
    }
    let pending = s.kernel.slots.try_untracked(&LIMIT).is_some_and(|slot| slot.pending_refresh_on_focus);
    if !pending {
        return;
    }
    if let Some(slot) = s.kernel.slots.try_get_mut(&LIMIT) {
        slot.pending_refresh_on_focus = false;
    }
    refresh_now(s, tx);
}

fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let (active, resets_at, clears) = match s.kernel.slots.try_untracked(&LIMIT).map(|slot| &slot.state) {
        Some(State::Active { notice }) => (true, notice.resets_at_ms, notice.kind.clears_at_reset()),
        _ => (false, None, false),
    };
    if !active || !clears {
        return false;
    }
    let Some(at) = resets_at else { return false };
    let now = http::now_ms();
    if now >= at {
        if let Some(slot) = s.kernel.slots.try_get_mut(&LIMIT) {
            slot.state = State::Inactive;
            slot.panel = Panel::Hidden;
        }
        return true;
    }
    let delay = (at - now).clamp(250, 3_600_000) as u64;
    tx.wake_after(Duration::from_millis(delay));
    false
}

fn window_label(window: &str) -> &'static str {
    match window {
        "fiveHour" => "5-hour window",
        "daily" => "Daily window",
        "monthly" => "Monthly window",
        _ => "Current window",
    }
}

fn reset_label(reset_at: Option<i64>, now_ms: i64) -> String {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ButtonTone {
    DangerOutline,
    Secondary,
    Quiet,
}

fn limit_button(p: &Pal, key: &str, label: &str, tone: ButtonTone, on_press: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    let label_owned = label.to_owned();
    let base = row()
        .key(key.to_owned())
        .role("button")
        .label(label_owned.clone())
        .h(28.0)
        .px(11.0)
        .center()
        .radius(6.0)
        .focusable(true)
        .focus_inset(p)
        .on_press(on_press)
        .child(text(label_owned).font(UI_MED.features("\"tnum\"")).color(p.text));
    match tone {
        // Restrained red outline for the primary recovery action; the label keeps the high-contrast
        // text colour so status never depends on colour alone.
        ButtonTone::DangerOutline => base.border(1.0, p.danger).fill(p.danger.alpha(0.10)).hover(p.danger.alpha(0.16)).press(p.danger.alpha(0.22)),
        ButtonTone::Secondary => base.border(1.0, p.border_muted).fill(p.layer2).hover(p.hover).press(p.pressed),
        ButtonTone::Quiet => base.hover(p.hover).press(p.pressed),
    }
}

fn credits_will_unlock(s: &App) -> (bool, bool) {
    let Some(profile) = super::signed_in_profile(s) else { return (false, false) };
    let recharge = profile.offers.recharge.available
        && profile.offers.recharge.recommended.as_ref().is_some_and(|pack| pack.available);
    let upgrade = profile.offers.upgrade.as_ref().is_some_and(|upgrade| upgrade.available);
    (recharge, upgrade)
}

fn window_title_label(window: Option<&str>) -> &'static str {
    match window {
        Some("fiveHour") => "5-hour",
        Some("daily") => "Daily",
        Some("monthly") => "Monthly",
        _ => "Plan",
    }
}

fn notice_title(notice: &LimitNotice) -> String {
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

fn remaining_line(notice: &LimitNotice) -> Option<String> {
    let remaining = notice.remaining.as_ref()?;
    let suffix = match notice.unit {
        Some(LimitUnit::Requests) => " requests",
        Some(LimitUnit::Credits) => " credits",
        Some(LimitUnit::Usd) | None => "",
    };
    Some(format!("Remaining: {}{suffix}", format_amount(remaining)))
}

/// Restrained red-outlined inline limit notice rendered in the composer dock. It preserves the
/// draft and transcript, never animates/flashes, and offers only eligible recovery actions:
/// Recharge (red outline, primary) when server offers say credits will unlock use, Upgrade plan
/// (secondary) when a higher plan is available, and reset guidance instead for hard caps.
pub(crate) fn tray(s: &App, p: &Pal) -> Option<El> {
    let slot = s.kernel.slots.try_untracked(&LIMIT)?;
    if slot.panel != Panel::Shown {
        return None;
    }
    let State::Active { notice } = &slot.state else { return None };
    let title = notice_title(notice);
    let body = notice.message.clone();
    let now_ms = s.now_minute_ms();
    let mut detail: Vec<String> = Vec::new();
    let (mut recharge_ok, mut upgrade_ok) = (false, false);
    match notice.kind {
        LimitKind::PlanLimit if notice.hard_cap => {
            detail.push("This is a hard plan limit; recharge credits or an upgrade do not lift it.".to_owned());
            if let Some(at) = notice.resets_at_ms {
                detail.push(reset_label(Some(at), now_ms));
            } else {
                detail.push("Wait for the limit window to reset before trying again.".to_owned());
            }
        }
        LimitKind::PlanLimit => {
            if let Some(window) = notice.window.as_deref() {
                detail.push(window_label(window).to_owned());
            }
            if !notice.balance {
                if let Some(used_limit) = used_limit_line(notice) {
                    detail.push(used_limit);
                }
            }
            if let Some(remaining) = remaining_line(notice) {
                detail.push(remaining);
            }
            if let Some(at) = notice.resets_at_ms {
                detail.push(reset_label(Some(at), now_ms));
            }
            let (recharge, upgrade) = credits_will_unlock(s);
            recharge_ok = recharge;
            upgrade_ok = upgrade;
            if !recharge_ok && !upgrade_ok {
                detail.push("No recharge or upgrade option is available for this limit right now.".to_owned());
            }
        }
        LimitKind::UpstreamBudget => {
            detail.push("This gateway budget cap cannot be lifted by recharge or an upgrade. Try again next month.".to_owned());
            if let Some(at) = notice.resets_at_ms {
                detail.push(reset_label(Some(at), now_ms));
            }
        }
        LimitKind::ModelNotAllowed => {
            detail.push("Switch to an Athelia model included in your plan.".to_owned());
        }
        LimitKind::RateLimited | LimitKind::ConcurrencyLimited => {
            if let Some(at) = notice.resets_at_ms {
                detail.push(reset_label(Some(at), now_ms));
            }
        }
    }
    let mut actions = row().key("athelia-limit-actions").gap(6.0).center_y().wrap().justify_end();
    if recharge_ok {
        actions = actions.child(limit_button(p, "athelia-limit-recharge", "Recharge", ButtonTone::DangerOutline, |s, tx| {
            if !open_billing(s, tx) {
                crate::status_toast::say(s, "Recharge unavailable", "No trusted Athelia billing page is configured for this app.");
            }
        }));
    }
    if upgrade_ok {
        actions = actions.child(limit_button(p, "athelia-limit-upgrade", "Upgrade plan", ButtonTone::Secondary, |s, tx| {
            if !open_billing(s, tx) {
                crate::status_toast::say(s, "Plan changes unavailable", "No trusted Athelia plans/billing page is configured for this app.");
            }
        }));
    }
    actions = actions
        .child(limit_button(p, "athelia-limit-refresh", "Refresh status", ButtonTone::Quiet, |s, tx| refresh_now(s, tx)))
        .child(limit_button(p, "athelia-limit-dismiss", "Dismiss", ButtonTone::Quiet, |s, tx| dismiss_panel(s, tx)));
    let detail_text = detail.join(" \u{2014} ");
    let mut card = col()
        .key("athelia-limit-tray")
        .role("alert")
        .label(title.clone())
        .w_full()
        .max_w(dock_w())
        .padding(10.0)
        .gap(5.0)
        .radius(10.0)
        .fill(p.danger.alpha(0.06))
        .border(1.0, p.danger.alpha(0.75))
        .child(
            row()
                .key("athelia-limit-head")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(icon(&ic::WARNING, 16.0).color(p.danger).shrink())
                .child(text(title).font(UI_MED).color(p.text).wrap().grow(1.0)),
        )
        .child(text(body).font(UI).color(p.text).wrap().w_full());
    if !detail_text.is_empty() {
        card = card.child(text(detail_text).font(UI).color(p.muted).wrap().w_full());
    }
    card = card.child(actions);
    Some(card)
}

/// Compact blocking strip for sessions when the full panel was dismissed; Dismiss preserves history
/// and keeps the next send blocked by the limit state.
pub(crate) fn dismissed_banner(s: &App, p: &Pal) -> Option<El> {
    let slot = s.kernel.slots.try_untracked(&LIMIT)?;
    if slot.panel != Panel::Hidden {
        return None;
    }
    let State::Active { notice } = &slot.state else { return None };
    if !notice.kind.blocking() {
        return None;
    }
    Some(
        row()
            .key("athelia-limit-collapsed")
            .role("status")
            .label("Limit reached - sending is paused")
            .w_full()
            .max_w(dock_w())
            .padding(8.0)
            .gap(8.0)
            .center_y()
            .radius(8.0)
            .fill(p.danger.alpha(0.06))
            .border(1.0, p.danger.alpha(0.65))
            .child(icon(&ic::WARNING, 15.0).color(p.danger))
            .child(text("Limit reached - sending is paused.").font(UI).color(p.text).grow(1.0))
            .child(limit_button(p, "athelia-limit-show", "View limit", ButtonTone::Secondary, |s, tx| open_panel(s, tx))),
    )
}
