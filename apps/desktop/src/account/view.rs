//! Native Settings > General section for opting into Athelia browser sign-in.

use opencode_i18n::t;
use opencode_ui::focus::FocusExt;
use rune::{Color, El, TextStyle, Tx, col, icon, row, text};
use rune_theme_opencode::icons as ic;

use crate::App;
use crate::palette::Pal;
use crate::view::athelia_design as design;

use super::model::SignedOutReason;
use super::{ACCOUNT_SLOT, State, http};

pub(crate) const CARD_KEY: &str = "athelia-account-card";

const BODY: TextStyle = TextStyle::new(12.5, 440.0).lh(19.0).tracking(-0.01);
const SMALL: TextStyle = TextStyle::new(11.5, 440.0).lh(16.5);
const LABEL: TextStyle = TextStyle::new(12.0, 535.0).lh(16.0).tracking(-0.01);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    Neutral,
    Positive,
    Warning,
}

/// Compact state shared by workspace/session navigation entry points and the Settings card.
pub(crate) struct Summary {
    pub(crate) label: String,
    pub(crate) detail: String,
    tone: Tone,
}

impl Summary {
    pub(crate) fn color(&self, p: &Pal) -> Color {
        match self.tone {
            Tone::Neutral => p.muted,
            Tone::Positive => p.accent,
            Tone::Warning => p.warning,
        }
    }
}

fn configured() -> bool {
    http::configured_endpoint().is_some_and(|endpoint| http::configured_web_origin_for(&endpoint).is_some())
}

fn signed_out_status(reason: SignedOutReason, configured: bool) -> (&'static str, Tone) {
    if !configured {
        return (t!("rune.athelia.account.status_unavailable"), Tone::Warning);
    }
    match reason {
        SignedOutReason::SignedOut => (t!("rune.athelia.account.status_signed_out"), Tone::Neutral),
        SignedOutReason::Expired => (t!("rune.athelia.account.status_expired"), Tone::Warning),
        SignedOutReason::Revoked => (t!("rune.athelia.account.status_revoked"), Tone::Warning),
    }
}

fn summarize(account: &super::Account, configured: bool) -> Summary {
    match &account.state {
        State::Uninitialized | State::Restoring => Summary {
            label: t!("rune.athelia.account.status_checking").to_owned(),
            detail: t!("rune.athelia.account.summary_checking").to_owned(),
            tone: Tone::Neutral,
        },
        State::SignedOut { reason, notice } => {
            let (label, tone) = signed_out_status(*reason, configured);
            let detail = notice.clone().unwrap_or_else(|| {
                if configured {
                    t!("rune.athelia.account.summary_signed_out").to_owned()
                } else {
                    t!("rune.athelia.account.summary_unavailable").to_owned()
                }
            });
            Summary { label: label.to_owned(), detail, tone }
        }
        State::Starting { .. } => Summary {
            label: t!("rune.athelia.account.status_connecting").to_owned(),
            detail: t!("rune.athelia.account.summary_requesting").to_owned(),
            tone: Tone::Warning,
        },
        State::Waiting { .. } | State::Polling { .. } => Summary {
            label: t!("rune.athelia.account.status_waiting").to_owned(),
            detail: t!("rune.athelia.account.summary_waiting").to_owned(),
            tone: Tone::Warning,
        },
        State::Completing { .. } => Summary {
            label: t!("rune.athelia.account.status_connecting").to_owned(),
            detail: t!("rune.athelia.account.summary_completing").to_owned(),
            tone: Tone::Warning,
        },
        State::SignedIn { profile, notice } => Summary {
            label: t!("rune.athelia.account.status_signed_in").to_owned(),
            detail: notice.clone().unwrap_or_else(|| {
                t!(
                    "rune.athelia.account.summary_signed_in",
                    plan = profile.plan_label(),
                    count = fmt_count(profile.usage_requests),
                    days = profile.usage_days
                )
            }),
            tone: if notice.is_some() { Tone::Warning } else { Tone::Positive },
        },
        State::Refreshing { profile } => Summary {
            label: t!("rune.athelia.account.refreshing").to_owned(),
            detail: format!("{} · {}", profile.plan_label(), t!("rune.athelia.account.summary_refreshing")),
            tone: Tone::Warning,
        },
        State::Revoking { .. } => Summary {
            label: t!("rune.athelia.account.revoking").to_owned(),
            detail: t!("rune.athelia.account.summary_revoking").to_owned(),
            tone: Tone::Warning,
        },
        State::SigningOut { .. } => Summary {
            label: t!("rune.athelia.account.signing_out").to_owned(),
            detail: if http::memory_credentials_enabled() {
                t!("rune.athelia.account.summary_signing_out_preview").to_owned()
            } else {
                t!("rune.athelia.account.summary_signing_out").to_owned()
            },
            tone: Tone::Warning,
        },
        State::Failing { message } => Summary {
            label: t!("rune.athelia.account.status_unavailable").to_owned(),
            detail: message.clone(),
            tone: Tone::Warning,
        },
    }
}

/// Current account status for navigation rows and the narrow drawer. Tracked on the account slot.
pub(crate) fn summary(s: &App) -> Summary {
    let account = s.kernel.slots.get(&ACCOUNT_SLOT);
    summarize(&account, configured())
}

fn status_tone(p: &Pal, label: String, color: Color) -> El {
    design::tonal_chip(p, label, color)
}

fn window_reset_label(resets_at_ms: i64, now_ms: i64) -> String {
    if resets_at_ms <= 0 {
        return t!("rune.athelia.account.window_reset_unknown").to_owned();
    }
    if resets_at_ms <= now_ms {
        return t!("rune.athelia.account.window_resets_due").to_owned();
    }
    t!(
        "rune.athelia.account.window_resets",
        time = opencode_ui::go_meter::format_clock(resets_at_ms, now_ms),
        duration = opencode_ui::go_meter::format_duration(resets_at_ms, now_ms)
    )
}

fn action_button(
    p: &Pal,
    key: &str,
    label: String,
    primary: bool,
    disabled: bool,
    on_press: impl Fn(&mut App, &mut Tx) + 'static,
) -> El {
    let mut button = row()
        .key(key.to_owned())
        .role("button")
        .label(label.clone())
        .focusable(!disabled)
        .h(28.0)
        .px(10.0)
        .center_y()
        .radius(7.0)
        .focus_inset(p)
        .child(
            text(label)
                .font(LABEL)
                .color(if disabled {
                    p.faint
                } else if primary {
                    p.q.submit_text
                } else {
                    p.text
                }),
        );
    if disabled {
        button = button.opacity(0.5).disabled(true);
    } else {
        button = button.on_press(on_press).hover(p.hover).press(p.pressed);
        if primary {
            button = button.fill(p.q.submit);
        } else {
            button = button.border(1.0, p.border_muted).fill(p.layer2);
        }
    }
    button
}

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

fn metric(p: &Pal, key: &str, label: String, value: String, detail: String) -> El {
    col()
        .key(key.to_owned())
        .grow(1.0)
        .min_w(120.0)
        .gap(2.0)
        .padding(10.0)
        .radius(9.0)
        .fill(p.layer2)
        .child(text(label).font(SMALL).color(p.muted))
        .child(text(value).font(LABEL).color(p.text))
        .child(text(detail).font(SMALL).color(p.faint))
}

fn cache_summary(p: &Pal, cache: &super::model::CacheUsageView) -> El {
    let mut copy = col()
        .key("athelia-account-cache-copy")
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(t!("rune.athelia.account.cache_hit_rate")).font(SMALL).color(p.muted));
    let (value, tone) = match cache.hit_rate {
        Some(rate) => (format!("{:.1}%", rate * 100.0), p.text),
        None => (t!("rune.athelia.account.cache_unavailable").to_owned(), p.warning),
    };
    copy = copy.child(text(value).font(LABEL).color(tone));
    if cache.hit_rate.is_some() {
        copy = copy
            .child(
                text(t!(
                    "rune.athelia.account.cache_tokens_detail",
                    cached = fmt_count(cache.cached_input_tokens),
                    eligible = fmt_count(cache.eligible_input_tokens)
                ))
                .font(SMALL)
                .color(p.faint)
                .wrap(),
            );
        let mut coverage = t!(
            "rune.athelia.account.cache_request_coverage",
            covered = cache.covered_requests,
            eligible = cache.eligible_requests
        )
        .to_owned();
        if cache.missing_telemetry_requests > 0 {
            coverage.push_str(" · ");
            coverage.push_str(&t!(
                "rune.athelia.account.cache_missing_excluded",
                count = cache.missing_telemetry_requests
            ));
        }
        if let Some(input_coverage) = cache.input_coverage {
            coverage.push_str(" · ");
            coverage.push_str(&t!(
                "rune.athelia.account.cache_input_coverage",
                percent = format!("{:.0}", input_coverage * 100.0)
            ));
        }
        copy = copy.child(text(coverage).font(SMALL).color(p.faint).wrap());
    } else {
        let reason = if cache.eligible_requests == 0 {
            t!("rune.athelia.account.cache_no_input").to_owned()
        } else {
            t!("rune.athelia.account.cache_no_telemetry").to_owned()
        };
        copy = copy.child(text(reason).font(SMALL).color(p.faint).wrap());
        if cache.missing_telemetry_requests > 0 {
            copy = copy.child(
                text(t!(
                    "rune.athelia.account.cache_missing_excluded",
                    count = cache.missing_telemetry_requests
                ))
                .font(SMALL)
                .color(p.faint)
                .wrap(),
            );
        }
    }
    copy = copy.child(text(t!("rune.athelia.account.cache_note")).font(SMALL).color(p.faint).wrap());
    row()
        .key("athelia-account-cache")
        .w_full()
        .gap(8.0)
        .padding(10.0)
        .radius(9.0)
        .fill(p.layer2)
        .child(copy)
}

fn profile_view(s: &App, p: &Pal, profile: &super::model::Profile, notice: Option<&str>, busy_label: Option<&str>, actions: bool) -> El {
    let mut body = col()
        .key("athelia-account-profile")
        .w_full()
        .gap(12.0)
        .child(
            row()
                .key("athelia-account-identity")
                .w_full()
                .center_y()
                .gap(10.0)
                .child(
                    col()
                        .key("copy")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text(profile.email.clone()).font(LABEL).color(p.text).truncate())
                        .child(
                            text(format!(
                                "{} · {} · {}",
                                profile.plan_label(),
                                profile.device_name,
                                profile.device_prefix
                            ))
                            .font(SMALL)
                            .color(p.muted)
                            .truncate(),
                        ),
                )
                .children(busy_label.map(|label| status_tone(p, label.to_owned(), p.warning))),
        )
        .child(
            row()
                .key("athelia-account-metrics")
                .w_full()
                .gap(8.0)
                .wrap()
                .child(metric(
                    p,
                    "usage-requests",
                    t!("rune.athelia.account.requests").to_owned(),
                    fmt_count(profile.usage_requests),
                    t!("rune.athelia.account.usage_window", days = profile.usage_days).to_owned(),
                ))
                .child(metric(
                    p,
                    "usage-tokens",
                    t!("rune.athelia.account.tokens").to_owned(),
                    fmt_count(profile.usage_total_tokens),
                    t!("rune.athelia.account.usage_window", days = profile.usage_days).to_owned(),
                ))
                .child(metric(
                    p,
                    "usage-credits",
                    t!("rune.athelia.account.credits").to_owned(),
                    fmt_count(profile.usage_credits),
                    t!("rune.athelia.account.usage_window", days = profile.usage_days).to_owned(),
                ))
                .child(metric(
                    p,
                    "usage-spend",
                    t!("rune.athelia.account.spend").to_owned(),
                    format!("${:.4}", profile.usage_cost_usd),
                    t!("rune.athelia.account.usage_window", days = profile.usage_days).to_owned(),
                )),
        )
        .child(cache_summary(p, &profile.cache))
        .child(
            row()
                .key("athelia-account-limits")
                .w_full()
                .gap(8.0)
                .wrap()
                .child(design::tonal_chip(
                    p,
                    t!("rune.athelia.account.plan_requests", count = fmt_count(profile.monthly_requests)).to_owned(),
                    p.muted,
                ))
                .child(design::tonal_chip(
                    p,
                    t!("rune.athelia.account.plan_credits", count = fmt_count(profile.monthly_tokens)).to_owned(),
                    p.muted,
                ))
                .child(design::tonal_chip(
                    p,
                    t!("rune.athelia.account.rate_limit", count = profile.requests_per_minute).to_owned(),
                    p.muted,
                ))
                .child(design::tonal_chip(
                    p,
                    t!("rune.athelia.account.concurrent", count = profile.max_concurrent).to_owned(),
                    p.muted,
                )),
        );
    if !profile.windows.is_empty() {
        let now_ms = s.now_minute_ms();
        body = body.child(
            col()
                .key("athelia-account-windows")
                .w_full()
                .gap(4.0)
                .child(text(t!("rune.athelia.account.windows_title")).font(SMALL).color(p.muted))
                .children(profile.windows.iter().enumerate().map(|(index, window)| {
                    row()
                        .key(format!("athelia-account-window-{index}"))
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(text(window.label).font(SMALL).color(p.muted).w(80.0))
                        .child(
                            col()
                                .key("usage")
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(1.0)
                                .child(
                                    text(format!("{} / {}", fmt_count(window.used), fmt_count(window.limit)))
                                        .font(SMALL)
                                        .color(p.text),
                                )
                                .child(
                                    text(if window.label == "5-hour" {
                                        super::five_hour::timing_label(window, now_ms)
                                    } else {
                                        window_reset_label(window.resets_at_ms, now_ms)
                                    })
                                        .key("reset")
                                        .font(SMALL)
                                        .color(p.faint)
                                        .wrap(),
                                ),
                        )
                })),
        );
    }
    if !profile.quota.ok {
        let detail = match profile.quota.window.as_deref() {
            Some(window) => format!("Limit reached ({}): {}", window, profile.quota.reason.as_deref().unwrap_or("plan limit")),
            None => format!("Plan limit reached: {}", profile.quota.reason.as_deref().unwrap_or("plan limit")),
        };
        body = body.child(
            text(detail)
                .key("athelia-account-limit")
                .font(SMALL)
                .color(p.warning)
                .wrap()
                .w_full(),
        );
    }
    if let Some(offers) = super::offer_view::run_out_section(p, &profile.offers, "athelia-account") {
        body = body.child(offers);
    }
    if let Some(notice) = notice {
        body = body.child(
            text(notice.to_owned())
                .key("athelia-account-notice")
                .font(SMALL)
                .color(p.warning)
                .wrap()
                .w_full(),
        );
    }
    if actions {
        let mut actions_row = row()
            .key("athelia-account-actions")
            .w_full()
            .gap(8.0)
            .wrap()
            .child(action_button(
                p,
                "athelia-account-refresh",
                t!("rune.athelia.account.refresh").to_owned(),
                false,
                false,
                |s, tx| super::refresh(s, tx),
            ))
            .child(action_button(
                p,
                "athelia-account-revoke",
                t!("rune.athelia.account.revoke").to_owned(),
                false,
                false,
                |s, tx| super::revoke(s, tx),
            ))
            .child(action_button(
                p,
                "athelia-account-signout",
                if http::memory_credentials_enabled() {
                    t!("rune.athelia.account.sign_out_preview").to_owned()
                } else {
                    t!("rune.athelia.account.sign_out_local").to_owned()
                },
                false,
                false,
                |s, tx| super::sign_out_local(s, tx),
            ));
        if let Some(url) = profile.billing_url.as_deref() {
            let url = url.to_owned();
            actions_row = actions_row.child(action_button(
                p,
                "athelia-account-billing",
                t!("rune.athelia.account.billing").to_owned(),
                true,
                false,
                move |_s, tx| {
                    if http::is_allowed_page_url(http::WebPage::Billing, &url) {
                        let _ = crate::open_in::open_external(tx, &url);
                    }
                },
            ));
        }
        if let Some(url) = profile.settings_url.as_deref() {
            let url = url.to_owned();
            actions_row = actions_row.child(action_button(
                p,
                "athelia-account-web-settings",
                t!("rune.athelia.account.manage").to_owned(),
                false,
                false,
                move |_s, tx| {
                    if http::is_allowed_page_url(http::WebPage::Settings, &url) {
                        let _ = crate::open_in::open_external(tx, &url);
                    }
                },
            ));
        }
        body = body.child(actions_row);
    }
    body
}

/// The native Settings > General section. Purely presentational; every action is an explicit
/// press and every displayed value comes from the verified account response or connection state.
pub(crate) fn section(s: &App, p: &Pal) -> El {
    let account = s.kernel.slots.get(&ACCOUNT_SLOT);
    let configured = configured();
    let status = summarize(&account, configured);
    let color = status.color(p);
    let content = match &account.state {
        State::Uninitialized | State::Restoring => col()
            .key("athelia-account-restoring")
            .gap(6.0)
            .child(text(t!("rune.athelia.account.checking_saved")).font(BODY).color(p.muted)),
        State::SignedOut { notice, .. } => {
            let mut content = col().key("athelia-account-signed-out").w_full().gap(10.0).child(
                text(if configured {
                    t!("rune.athelia.account.signed_out_copy").to_owned()
                } else {
                    t!("rune.athelia.account.not_configured").to_owned()
                })
                .font(BODY)
                .color(p.muted)
                .wrap()
                .w_full(),
            );
            if let Some(notice) = notice {
                content = content.child(
                    text(notice.clone())
                        .key("athelia-account-notice")
                        .font(SMALL)
                        .color(p.warning)
                        .wrap()
                        .w_full(),
                );
            }
            if configured {
                content = content.child(
                    row()
                        .key("athelia-account-actions")
                        .gap(8.0)
                        .child(action_button(
                            p,
                            "athelia-account-signin",
                            t!("rune.athelia.account.sign_in_browser").to_owned(),
                            true,
                            false,
                            |s, tx| crate::account::inference::continue_connect(s, tx),
                        )),
                );
            }
            content
        }
        State::Starting { .. } => col()
            .key("athelia-account-starting")
            .w_full()
            .gap(8.0)
            .child(text(t!("rune.athelia.account.requesting_code")).font(BODY).color(p.muted))
            .child(action_button(
                p,
                "athelia-account-cancel",
                t!("common.cancel").to_owned(),
                false,
                false,
                |s, tx| super::cancel(s, tx),
            )),
        State::Waiting { .. } | State::Polling { .. } => col()
            .key("athelia-account-waiting")
            .w_full()
            .gap(10.0)
            .child(text("Finish signing in in your browser").font(BODY).color(p.text).wrap())
            .child(
                text("Finish sign-in and consent in your browser. This window continues automatically; no code needs to be typed or copied.")
                    .font(SMALL)
                    .color(p.muted)
                    .wrap()
                    .w_full(),
            )
            .child(action_button(
                p,
                "athelia-account-cancel",
                t!("common.cancel").to_owned(),
                false,
                false,
                |s, tx| super::cancel(s, tx),
            )),
        State::Completing { .. } => col()
            .key("athelia-account-completing")
            .gap(6.0)
            .child(text(t!("rune.athelia.account.completing")).font(BODY).color(p.muted)),
        State::SignedIn { profile, notice } => {
            profile_view(s, p, profile, notice.as_deref(), None, true)
        }
        State::Refreshing { profile } => {
            profile_view(s, p, profile, None, Some(t!("rune.athelia.account.refreshing")), false)
        }
        State::Revoking { profile } => {
            profile_view(s, p, profile, None, Some(t!("rune.athelia.account.revoking")), false)
        }
        State::SigningOut { profile } => {
            profile_view(s, p, profile, None, Some(t!("rune.athelia.account.signing_out")), false)
        }
        State::Failing { message } => {
            let mut content = col()
                .key("athelia-account-failing")
                .w_full()
                .gap(10.0)
                .child(text(message.clone()).font(BODY).color(p.warning).wrap().w_full());
            if configured {
                content = content.child(
                    row()
                        .key("athelia-account-actions")
                        .gap(8.0)
                        .child(action_button(
                            p,
                            "athelia-account-retry",
                            t!("rune.athelia.account.sign_in_browser").to_owned(),
                            true,
                            false,
                            |s, tx| crate::account::inference::continue_connect(s, tx),
                        )),
                );
            }
            content
        }
    };
    design::card_surface(p)
        .key(CARD_KEY)
        .role("region")
        .label(t!("rune.athelia.account.title").to_owned())
        .focusable(true)
        .focus_inset(p)
        .w_full()
        .padding(16.0)
        .gap(10.0)
        .child(
            row()
                .key("athelia-account-head")
                .w_full()
                .center_y()
                .gap(8.0)
                .child(icon(&ic::PROVIDERS, 15.0).color(p.icon_muted).shrink())
                .child(text(t!("rune.athelia.account.title")).font(LABEL).color(p.text).grow(1.0))
                .child(status_tone(p, status.label, color)),
        )
        .child(
            text(t!("rune.athelia.account.description"))
                .font(BODY)
                .color(p.muted)
                .wrap()
                .w_full(),
        )
        .child(content)
        .child(crate::account::inference::settings_section(s, p))
        .child(
            text(if http::memory_credentials_enabled() {
                t!("rune.athelia.account.storage_note_memory").to_owned()
            } else {
                t!("rune.athelia.account.storage_note").to_owned()
            })
                .font(SMALL)
                .color(p.faint)
                .wrap()
                .w_full(),
        )
        .child(
            text(t!("rune.athelia.account.independent_note"))
                .font(SMALL)
                .color(p.faint)
                .wrap()
                .w_full(),
        )
}
