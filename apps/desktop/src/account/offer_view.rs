//! Native display for validated Athelia run-out offers.

use opencode_ui::focus::FocusExt;
use opencode_ui::palette::Pal;
use opencode_ui::style::{UI, UI_MED};
use rune::{El, LocalTime, Tx, col, row, text};
use session_view::composer::submit_surface;
use session_view::turn_errors::date_time;

use crate::App;

use super::offers::{OfferCurrency, OffersView, UpgradeKind};

fn format_count(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn format_signed_count(value: i64) -> String {
    if value < 0 {
        format!("-{}", format_count(value.unsigned_abs()))
    } else {
        format_count(value as u64)
    }
}

fn price_text(currency: OfferCurrency, amount: &str) -> String {
    format!("{}{amount}", currency.symbol())
}

fn date_text(ms: i64) -> String {
    date_time(LocalTime::at(ms))
}

fn reason_label(reason: Option<&str>) -> &'static str {
    match reason {
        Some("checkout_unavailable") => "Checkout is not configured on this server",
        Some("product_not_configured") => "Not configured for this market yet",
        Some("top_tier") => "Top plan active",
        Some("subscription_required") => "No active subscription to upgrade",
        Some("subscription_not_active") => "Upgrade needs an active subscription",
        Some("cancellation_pending") => "Cancellation is pending",
        Some("plan_change_pending") => "A plan change is already scheduled",
        Some("upgrade_sync_pending") => "Upgrade is syncing at renewal",
        Some("upgrade_checkout_pending") => "Upgrade checkout is pending",
        Some("subscription_provider_mismatch") => "Payment provider does not match this currency",
        Some("no_higher_plan_in_market") => "No higher plan is sold in this market",
        Some("current_plan_unavailable_in_currency") => "Current plan is not sold in this currency",
        _ => "Not available right now",
    }
}

fn open_billing_page() -> impl Fn(&mut App, &mut Tx) + 'static {
    |s: &mut App, tx: &mut Tx| {
        if !super::limit::open_billing(s, tx) {
            crate::status_toast::say(
                s,
                "Billing unavailable",
                "No trusted Athelia billing page is configured for this app.",
            );
        }
    }
}

fn offer_button(
    p: &Pal,
    key: String,
    label: String,
    primary: bool,
    disabled: bool,
    on_press: impl Fn(&mut App, &mut Tx) + 'static,
) -> El {
    let mut button = row()
        .key(key)
        .role("button")
        .label(label.clone())
        .h(26.0)
        .px(9.0)
        .center_y()
        .radius(6.0)
        .focus_inset(p)
        .child(text(label).font(UI_MED).color(if disabled {
            p.faint
        } else if primary {
            p.q.submit_text
        } else {
            p.text
        }));
    if disabled {
        button = button.focusable(false).opacity(0.5).disabled(true);
        if primary {
            button = button.fill(p.q.submit);
        } else {
            button = button.border(1.0, p.border_muted).fill(p.layer2);
        }
    } else {
        button = button.focusable(true).on_press(on_press).hover(p.hover).press(p.pressed);
        if primary {
            button = submit_surface(button, p, true);
        } else {
            button = button.border(1.0, p.border_muted).fill(p.layer2);
        }
    }
    button
}

fn offer_card(p: &Pal, key: String, label: &'static str) -> El {
    col()
        .key(key)
        .grow(1.0)
        .min_w(190.0)
        .padding(8.0)
        .gap(3.0)
        .radius(8.0)
        .fill(p.layer2)
        .child(text(label).font(UI).color(p.muted))
}

fn recharge_card(p: &Pal, key_prefix: &str, offers: &OffersView) -> El {
    let mut card = offer_card(p, format!("{key_prefix}-offer-recharge"), "Recharge");
    if let Some(pack) = &offers.recharge.recommended {
        card = card
            .child(
                text(format!("{} - +{} credits", pack.label, format_count(pack.credits)))
                    .font(UI_MED)
                    .color(p.text)
                    .wrap(),
            )
            .child(
                text(format!(
                    "{} one-time - exact credits carry forward; plan and renewal date stay unchanged.",
                    price_text(offers.currency, &pack.price_display)
                ))
                .font(UI)
                .color(p.muted)
                .wrap(),
            );
        if offers.recharge.options.len() > 1 {
            card = card.child(
                text(format!("{} recharge packs offered in this market.", format_count(offers.recharge.options.len() as u64)))
                    .font(UI)
                    .color(p.faint)
                    .wrap(),
            );
        }
        let usable = offers.recharge.available && pack.available;
        card = card.child(offer_button(
            p,
            format!("{key_prefix}-offer-recharge-action-{}", pack.pack_id),
            if usable {
                "Review recharge in billing".to_owned()
            } else {
                reason_label(pack.reason.as_deref()).to_owned()
            },
            true,
            !usable,
            open_billing_page(),
        ));
    } else {
        card = card.child(
            text("No recharge packs are offered in this market.")
                .font(UI)
                .color(p.muted)
                .wrap(),
        );
    }
    card
}

fn upgrade_card(p: &Pal, key_prefix: &str, offers: &OffersView) -> El {
    let mut card = offer_card(p, format!("{key_prefix}-offer-upgrade"), "Next upgrade");
    if let Some(upgrade) = &offers.upgrade {
        let heading = match upgrade.kind {
            UpgradeKind::Subscribe => format!(
                "Subscribe to {} - +{} credits",
                upgrade.to_plan_name,
                format_count(upgrade.allowance_delta)
            ),
            UpgradeKind::Upgrade => format!(
                "Upgrade to {} - +{} credits",
                upgrade.to_plan_name,
                format_count(upgrade.allowance_delta)
            ),
        };
        let mut detail = format!(
            "{} now - next renewal {}/mo",
            price_text(offers.currency, &upgrade.price_display),
            price_text(offers.currency, &upgrade.next_renewal_price_display)
        );
        if upgrade.retains_renewal_date
            && let Some(renewal_date) = upgrade.renewal_date_ms
        {
            detail.push_str(&format!(" on {} (same renewal date)", date_text(renewal_date)));
        } else if upgrade.kind == UpgradeKind::Subscribe {
            detail.push_str(" after subscribing");
        }
        detail.push('.');
        card = card
            .child(text(heading).font(UI_MED).color(p.text).wrap())
            .child(text(detail).font(UI).color(p.muted).wrap());
        let action_label = if upgrade.available {
            match upgrade.kind {
                UpgradeKind::Subscribe => format!("Subscribe to {} in billing", upgrade.to_plan_name),
                UpgradeKind::Upgrade => format!("Review upgrade to {} in billing", upgrade.to_plan_name),
            }
        } else {
            reason_label(upgrade.reason.as_deref()).to_owned()
        };
        card = card.child(offer_button(
            p,
            format!("{key_prefix}-offer-upgrade-action-{}", upgrade.to_plan_key),
            action_label,
            true,
            !upgrade.available,
            open_billing_page(),
        ));
    } else {
        let top_tier = offers.upgrade_unavailable_reason.as_deref() == Some("top_tier");
        let heading = if top_tier { "Top plan active" } else { "No higher plan available" };
        let detail = if top_tier {
            format!(
                "{} is the highest monthly plan. Recharge credits carry forward and are never reset by renewal.",
                offers.plan_name
            )
        } else {
            reason_label(offers.upgrade_unavailable_reason.as_deref()).to_owned()
        };
        card = card
            .child(text(heading).font(UI_MED).color(p.text).wrap())
            .child(text(detail).font(UI).color(p.muted).wrap());
    }
    card
}

fn renewal_card(p: &Pal, key_prefix: &str, offers: &OffersView) -> El {
    let card = offer_card(p, format!("{key_prefix}-offer-renewal"), "Next renewal");
    let (heading, detail) = if offers.renewal.active
        && let Some(price) = &offers.renewal.price_display
    {
        let next = offers
            .renewal
            .next_at_ms
            .map(|ms| format!(" on {}", date_text(ms)))
            .unwrap_or_default();
        (
            format!("{}/mo", price_text(offers.currency, price)),
            format!(
                "Next renewal{next} for the current {} plan. Renewal resets the monthly plan allowance only; purchased recharge credits are preserved.",
                offers.plan_name
            ),
        )
    } else {
        match offers.renewal.reason.as_deref() {
            Some("free_plan") => (
                "No renewal charge".to_owned(),
                "Free has no recurring payment. Recharge credits carry forward, and no renewal price or subscription is invented."
                    .to_owned(),
            ),
            Some("cancellation_scheduled") => {
                let ends = offers
                    .renewal
                    .access_ends_at_ms
                    .map(|ms| format!("; paid access ends {}", date_text(ms)))
                    .unwrap_or_default();
                (
                    "No future renewal".to_owned(),
                    format!("Cancellation is scheduled{ends}. Recharge credits remain in your balance."),
                )
            }
            Some("cancellation_pending") => (
                "Cancellation pending".to_owned(),
                "Paid access ends only after the signed provider cancellation webhook. Recharge credits remain in your balance."
                    .to_owned(),
            ),
            _ => (
                "No active renewal".to_owned(),
                "No paid subscription renewal is recorded for this account. Recharge credits remain in your balance."
                    .to_owned(),
            ),
        }
    };
    card
        .child(text(heading).font(UI_MED).color(p.text).wrap())
        .child(text(detail).font(UI).color(p.muted).wrap())
        .child(
            text(format!(
                "Recharge balance: {} credits",
                format_signed_count(offers.wallet_recharge_credits)
            ))
            .font(UI)
            .color(p.faint)
            .wrap(),
        )
}

/// Limited run-out panel shown with the active limit tray and in the Settings account card when
/// the server reports the plan allowance exhausted.
pub(super) fn run_out_section(p: &Pal, offers: &OffersView, key_prefix: &str) -> Option<El> {
    if !offers.exhausted {
        return None;
    }
    let intro = if !offers.quota.ok {
        let window = match offers.quota.window.as_deref() {
            Some("fiveHour") => "5-hour",
            Some("daily") => "Daily",
            Some("monthly") => "Monthly",
            _ => "current",
        };
        let reason = match offers.quota.reason.as_deref() {
            Some("requests") => "request",
            Some("cost") => "spending",
            _ => "credit",
        };
        format!(
            "Your {window} {reason} allowance is exhausted. Options come from the server; nothing is charged or granted until the provider confirms it."
        )
    } else {
        "Options come from the server; nothing is charged or granted until the provider confirms it."
            .to_owned()
    };
    Some(
        col()
            .key(format!("{key_prefix}-runout"))
            .w_full()
            .gap(6.0)
            .child(
                row()
                    .key(format!("{key_prefix}-runout-head"))
                    .w_full()
                    .center_y()
                    .gap(8.0)
                    .child(text("Allowance reached - keep working now").font(UI_MED).color(p.text).grow(1.0).wrap())
                    .child(text("Run-out options").font(UI).color(p.warning)),
            )
            .child(text(intro).font(UI).color(p.muted).wrap().w_full())
            .child(
                row()
                    .key(format!("{key_prefix}-runout-grid"))
                    .w_full()
                    .gap(8.0)
                    .wrap()
                    .child(recharge_card(p, key_prefix, offers))
                    .child(upgrade_card(p, key_prefix, offers))
                    .child(renewal_card(p, key_prefix, offers)),
            ),
    )
}

/// Run-out section for the active limit tray; reads the signed-in profile's validated offers.
pub(super) fn tray_section(s: &App, p: &Pal) -> Option<El> {
    let profile = super::signed_in_profile(s)?;
    run_out_section(p, &profile.offers, "athelia-limit")
}
