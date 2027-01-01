//! Native Connect Athelia wizard, required-connection state, and Settings status surfaces.

use opencode_ui::dialog::TITLE;
use opencode_ui::focus::FocusExt;
use opencode_ui::palette::{kit, Pal};
use opencode_ui::widgets::{BODY, DialogKind, DialogSize, Fit, button, dialog_card, dialog_window, sized_modal};
use rune::{Cx, El, TextStyle, Tx, col, row, spacer, text};
use rune_kit::ButtonVariant;

use crate::App;
use crate::pickers::PickerHost as _;
use crate::view::athelia_design as design;

use super::types::*;
use super::{
    DeliveryBlock, INFERENCE_SLOT, cancel_connect, close_connect, continue_connect, dialog_open, disconnect, open_connect, reconcile_now,
};

const SMALL: TextStyle = TextStyle::new(12.0, 440.0).lh(17.0);
const LABEL: TextStyle = TextStyle::new(12.0, 530.0).lh(16.0);
const MONO: TextStyle = TextStyle::new(12.0, 520.0).lh(17.0).mono();
const SIGNUP_URL: &str = "https://openathelia.com/console";

/// Tracked read of the inference slot for render-time status surfaces (the Settings account card,
/// the open Connect dialog, and the draft welcome card). Inference events write through
/// `try_get_mut`, so a tracked read here refreshes pending, denied, failed, cancelled, connected
/// and disconnected states without waiting for an unrelated account profile update. Background
/// helpers outside `view` keep using untracked reads.
fn ui_slot(s: &App) -> Option<&Inference> {
    s.kernel.slots.try_get(&INFERENCE_SLOT)
}

fn ui_state(s: &App) -> Option<&State> {
    ui_slot(s).map(|inf| &inf.state)
}

fn action_button(p: &Pal, key: &str, label: &str, primary: bool, disabled: bool, on_press: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    let mut b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .focusable(!disabled)
        .h(28.0)
        .px(11.0)
        .center_y()
        .radius(7.0)
        .focus_inset(p)
        .child(
            text(label.to_owned())
                .font(LABEL)
                .color(if disabled { p.faint } else if primary { p.q.submit_text } else { p.text }),
        );
    if disabled {
        b = b.opacity(0.5).disabled(true);
    } else {
        b = b.on_press(on_press).hover(p.hover).press(p.pressed);
        b = if primary { b.fill(p.q.submit) } else { b.border(1.0, p.border_muted).fill(p.layer2) };
    }
    b
}

fn dialog_button(p: &Pal, key: &str, label: &str, variant: ButtonVariant, on_press: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    let key = key.to_owned();
    let label = label.to_owned();
    button(label, variant)
        .on_press(move |s: &mut App, tx: &mut Tx| on_press(s, tx))
        .build(&kit(p))
        .key(key)
}

fn host_of(url: &str) -> String {
    url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_else(|| "configured browser page".to_owned())
}

fn maybe_notice(p: &Pal, notice: Option<&str>) -> Option<El> {
    notice.filter(|n| !n.trim().is_empty()).map(|n| {
        text(n.to_owned())
            .key("athelia-connect-notice")
            .font(SMALL)
            .color(p.warning)
            .wrap()
            .w_full()
    })
}

fn state_actions(s: &App, p: &Pal) -> (String, String, Vec<El>) {
    let Some(state) = ui_state(s) else {
        return ("Welcome to Athelia Code".to_owned(), "Checking your Athelia connection.".to_owned(), Vec::new());
    };
    match state {
        State::Checking | State::Restoring { .. } => (
            "Checking Athelia".to_owned(),
            "Checking your saved Athelia connection.".to_owned(),
            Vec::new(),
        ),
        State::Disconnected { notice, .. } => {
            let configured = crate::account::http::configured_endpoint().is_some() && crate::account::http::configured_web_origin().is_some();
            let mut actions = Vec::new();
            if configured {
                actions.push(action_button(p, "athelia-connect-start", "Sign in with Athelia", true, false, |s, tx| continue_connect(s, tx)));
            }
            actions.push(action_button(p, "athelia-connect-close", "Close", false, false, |s, tx| close_connect(s, tx)));
            (
                "Sign in with Athelia".to_owned(),
                notice.clone().unwrap_or_else(|| {
                    if configured {
                        "Use your browser to sign in and approve Athelia. Your draft stays exactly as you left it.".to_owned()
                    } else {
                        "Athelia sign-in is unavailable because the configured account address is not a trusted HTTPS origin. Remove or correct ATHELIA_ACCOUNT_URL and ATHELIA_ACCOUNT_WEB_ORIGIN.".to_owned()
                    }
                }),
                actions,
            )
        }
        State::StartingBrowser { .. } => (
            "Opening your browser".to_owned(),
            "Preparing a secure Athelia sign-in and consent page.".to_owned(),
            vec![action_button(p, "athelia-connect-cancel", "Cancel", false, false, |s, tx| cancel_connect(s, tx))],
        ),
        State::WaitingBrowser { flow, .. } => (
            "Finish signing in in your browser".to_owned(),
            format!(
                "Approve Athelia in your browser at {}. This window continues automatically; your draft is preserved.",
                host_of(&flow.authorize_url)
            ),
            vec![
                action_button(p, "athelia-connect-cancel", "Cancel", false, false, |s, tx| cancel_connect(s, tx)),
            ],
        ),
        State::Exchanging { .. } => (
            "Connecting Athelia".to_owned(),
            "Verifying your browser approval and securing the connection.".to_owned(),
            vec![action_button(p, "athelia-connect-cancel", "Cancel", false, false, |s, tx| cancel_connect(s, tx))],
        ),
        State::Applying { stage, .. } => {
            let detail = match stage {
                ApplyStage::Reloading => "Securing your Athelia connection.".to_owned(),
                ApplyStage::WaitingForIdle { .. } => {
                    "Your connection is secured. Setup applies after the current response finishes; no active turn is interrupted.".to_owned()
                }
            };
            (
                if matches!(stage, ApplyStage::WaitingForIdle { .. }) { "Waiting for current response" } else { "Applying connection" }.to_owned(),
                detail,
                vec![action_button(p, "athelia-connect-hide", "Hide", false, false, |s, tx| close_connect(s, tx))],
            )
        }
        State::Connected { key, notice, .. } => (
            "Athelia connected".to_owned(),
            notice.clone().unwrap_or_else(|| format!("Connected with a separate device-bound key ({}). Requests use your existing plan limits and usage.", key.prefix)),
            vec![
                action_button(p, "athelia-connect-disconnect", "Disconnect", false, false, |s, tx| disconnect(s, tx)),
                action_button(p, "athelia-connect-close", "Done", true, false, |s, tx| close_connect(s, tx)),
            ],
        ),
        State::Blocked { kind, notice, .. } => (
            "Connection needs attention".to_owned(),
            notice.clone().unwrap_or_else(|| kind.message().to_owned()),
            vec![
                action_button(
                    p,
                    "athelia-connect-retry",
                    if *kind == BlockKind::ProviderUnavailable { "Retry setup" } else { "Retry" },
                    true,
                    false,
                    |s, tx| reconcile_now(s, tx),
                ),
                action_button(p, "athelia-connect-close", "Close", false, false, |s, tx| close_connect(s, tx)),
            ],
        ),
        State::Disconnecting { .. } => (
            "Disconnecting Athelia".to_owned(),
            "Revoking the inference key on the server. Your account sign-in is kept.".to_owned(),
            vec![action_button(p, "athelia-connect-hide", "Hide", false, false, |s, tx| close_connect(s, tx))],
        ),
    }
}

pub(super) fn dialog(s: &App, cx: &mut Cx<App>) -> Vec<El> {
    // Gate while closed without subscribing the window region, then take a tracked slot read once
    // open so every inference transition repaints the dialog.
    let open = s.kernel.slots.try_untracked(&INFERENCE_SLOT).is_some_and(|inf| inf.dialog == Dialog::Open);
    if !open {
        return Vec::new();
    }
    let Some(inf) = ui_slot(s) else { return Vec::new() };
    let p: &Pal = &crate::palette::pal(s.dark(cx));
    let (title, body, actions) = state_actions(s, p);
    let mut content = col()
        .key("athelia-connect-content")
        .w_full()
        .gap(10.0)
        .padding(16.0)
        .child(
            col()
                .key("athelia-connect-header")
                .w_full()
                .gap(4.0)
                .child(text(title.clone()).font(TITLE).color(p.text))
                .child(text(body).font(BODY).color(p.muted).wrap().w_full()),
        );
    if matches!(inf.state, State::Disconnected { .. }) {
        let key_storage_copy = if crate::account::http::memory_credentials_enabled() {
            "This preview run keeps the key only in memory; it is cleared when you quit or disconnect, and is supplied only to this app's managed local service."
        } else {
            "The key is stored in your system credential store and supplied only to this app's managed local service, never in prompts, URLs, logs or config."
        };
        content = content.child(
            col()
                .key("athelia-connect-consent-copy")
                .w_full()
                .gap(3.0)
                .child(text("• Sign in or create your Athelia account in your browser.").font(SMALL).color(p.muted).wrap())
                .child(text("• One clear consent covers read-only account access and Athelia inference.").font(SMALL).color(p.muted).wrap())
                .child(text("• Inference uses a separate device-bound key with your existing plan limits, metering and billing; no billing change is made here.").font(SMALL).color(p.muted).wrap())
                .child(text(key_storage_copy).font(SMALL).color(p.muted).wrap()),
        );
    }
    if let State::Connected { key, .. } = &inf.state {
        content = content.child(
            row()
                .key("athelia-connect-key")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(design::tonal_chip(p, "Device-bound inference key".to_owned(), p.accent))
                .child(text(key.prefix.clone()).font(MONO).color(p.text)),
        );
    }
    let dismiss = dialog_button(p, "athelia-connect-dismiss", "Close", ButtonVariant::Ghost, |s, tx| close_connect(s, tx));
    let mut footer = row().key("athelia-connect-footer").w_full().padding(16.0).gap(8.0).child(dismiss).child(spacer());
    for action in actions {
        footer = footer.child(action);
    }
    let card = dialog_card(p, DialogKind::Form)
        .key("athelia-connect-card")
        .role("dialog")
        .label(title)
        .clip_soft(0.0)
        .modal_tx(true, |s, tx| close_connect(s, tx))
        .child(content)
        .child(footer);
    sized_modal("athelia-connect", p, DialogSize::Large, Fit::Content, dialog_window(cx, s.effective_zoom()), card)
}

fn shell_button(p: &Pal, key: &str, label: &str, primary: bool, disabled: bool, on_press: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    action_button(p, key, label, primary, disabled, on_press)
}

fn link_button(p: &Pal, key: &str, label: &str, on_press: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    row()
        .key(key.to_owned())
        .role("link")
        .label(label.to_owned())
        .focusable(true)
        .h(28.0)
        .px(8.0)
        .center_y()
        .radius(design::RADIUS_SMALL)
        .focus_inset(p)
        .hover(p.hover)
        .press(p.pressed)
        .on_press(on_press)
        .child(text(label.to_owned()).font(LABEL).color(design::secondary(p)))
}

/// Minimal monochrome Athelia welcome surface shown instead of the workspace until connected.
/// Drafts remain in app state; completing sign-in returns to the connected workspace with them
/// intact.
pub(crate) fn welcome(s: &App, p: &Pal) -> Option<El> {
    let state = ui_state(s);
    if super::is_connected(s) || matches!(state, Some(State::Connected { .. })) {
        return None;
    }
    let configured = crate::account::http::configured_endpoint().is_some() && crate::account::http::configured_web_origin().is_some();
    let can_connect = state.is_some_and(|state| matches!(state, State::Disconnected { .. }))
        && configured
        && s.live()
        && crate::servers::sidecar::provider_injection_supported();
    let mut detail: Option<String> = None;
    let mut actions: Vec<El> = Vec::new();
    let mut show_signup = false;
    let mut wait = false;
    match state {
        None | Some(State::Checking) | Some(State::Restoring { .. }) => {
            detail = Some("Checking your Athelia connection.".to_owned());
            wait = true;
        }
        Some(State::Disconnected { notice, .. }) => {
            show_signup = true;
            detail = Some(notice.clone().unwrap_or_else(|| {
                if can_connect {
                    "Sign in with your browser. Your draft stays exactly as you left it.".to_owned()
                } else if !s.live() || !crate::servers::sidecar::provider_injection_supported() {
                    "Sign-in requires the managed local workspace with a valid trusted account address.".to_owned()
                } else {
                    "Athelia sign-in is unavailable because the configured account address is not a trusted HTTPS origin. Remove or correct ATHELIA_ACCOUNT_URL and ATHELIA_ACCOUNT_WEB_ORIGIN.".to_owned()
                }
            }));
            if can_connect {
                let on_press: fn(&mut App, &mut Tx) = if dialog_open(s) { open_connect } else { continue_connect };
                actions.push(action_button(p, "athelia-welcome-continue", "Sign in with Athelia", true, false, on_press).h(36.0).px(18.0));
            }
        }
        Some(State::StartingBrowser { .. }) => {
            wait = true;
            detail = Some("Opening your browser.".to_owned());
            actions.push(action_button(p, "athelia-welcome-cancel", "Cancel", false, false, |s, tx| cancel_connect(s, tx)));
        }
        Some(State::WaitingBrowser { flow, .. }) => {
            wait = true;
            detail = Some(format!(
                "Waiting for you to approve Athelia in your browser at {}. Your draft is preserved; this window continues automatically.",
                host_of(&flow.authorize_url)
            ));
            actions.push(action_button(p, "athelia-welcome-cancel", "Cancel", false, false, |s, tx| cancel_connect(s, tx)));
        }
        Some(State::Exchanging { .. }) => {
            wait = true;
            detail = Some("Connecting your Athelia account.".to_owned());
            actions.push(action_button(p, "athelia-welcome-cancel", "Cancel", false, false, |s, tx| cancel_connect(s, tx)));
        }
        Some(State::Applying { stage, .. }) => {
            wait = true;
            detail = Some(match stage {
                ApplyStage::Reloading => "Securing your Athelia connection.".to_owned(),
                ApplyStage::WaitingForIdle { .. } => "Connection secured. Finishing setup after the current response.".to_owned(),
            });
        }
        Some(State::Blocked { kind, notice, .. }) => {
            detail = Some(notice.clone().unwrap_or_else(|| kind.message().to_owned()));
            actions.push(
                action_button(
                    p,
                    "athelia-welcome-retry",
                    if *kind == BlockKind::ProviderUnavailable { "Retry setup" } else { "Retry" },
                    true,
                    false,
                    |s, tx| reconcile_now(s, tx),
                )
                .h(36.0)
                .px(18.0),
            );
        }
        Some(State::Disconnecting { .. }) => {
            wait = true;
            detail = Some("Disconnecting Athelia.".to_owned());
        }
        Some(State::Connected { .. }) => return None,
    }
    let mut surface = design::card_surface(p)
        .key("athelia-welcome-connect")
        .role("region")
        .label("Welcome to Athelia Code".to_owned())
        .w_full()
        .max_w(560.0) // dialog-size: ok (in-page welcome card, not a dialog; connect dialog uses DialogSize::Large)
        .items_center()
        .padding(32.0)
        .gap(0.0)
        .child(design::brand(p, 30.0, 23.0, design::primary(p)))
        .child(
            text("Welcome to Athelia Code")
                .font(design::DISPLAY)
                .color(design::primary(p))
                .align(rune::Align::Center)
                .mt(18.0),
        );
    if let Some(detail) = detail {
        let mut detail_el = text(detail).font(design::BODY).color(design::secondary(p)).align(rune::Align::Center).wrap().w_full().max_w(430.0).mt(10.0); // dialog-size: ok (welcome card copy measure, not a dialog)
        if wait {
            detail_el = detail_el.key("athelia-welcome-waiting");
        }
        surface = surface.child(detail_el);
    }
    if !actions.is_empty() {
        surface = surface.child(row().key("athelia-welcome-actions").gap(8.0).center_y().mt(22.0).children(actions));
    }
    if show_signup {
        surface = surface.child(link_button(p, "athelia-welcome-create", "Create a free account", |_s, tx| {
            let _ = crate::open_in::open_external(tx, SIGNUP_URL);
        }).mt(10.0));
    }
    Some(surface)
}

/// Plain required-connection banner shown above composers/session docks. Never replaces or clears
/// the draft, and never sends a request.
pub(crate) fn required_banner(s: &App, p: &Pal) -> Option<El> {
    if super::is_connected(s) && !matches!(super::delivery_block(s, Some(&s.selection().model)), Some(DeliveryBlock::Connection | DeliveryBlock::Model)) {
        return None;
    }
    let block = super::delivery_block(s, Some(&s.selection().model))?;
    match block {
        DeliveryBlock::Limit => None,
        DeliveryBlock::Connection => {
            let (mut title, mut detail, can_connect) = super::required_connection_copy(s);
            let active_turn = matches!(&*s.route, crate::Route::Session { id, .. } if s.busy(id));
            let is_disconnected = matches!(
                s.kernel.slots.try_untracked(&INFERENCE_SLOT).map(|i| &i.state),
                Some(State::Disconnected { .. })
            );
            let is_blocked = matches!(
                s.kernel.slots.try_untracked(&INFERENCE_SLOT).map(|i| &i.state),
                Some(State::Blocked { .. })
            );
            if active_turn && is_disconnected {
                title = "Athelia connection required for the next message".to_owned();
                detail = "This response keeps running. Reconnect in your browser to send another message; your draft and history are preserved.".to_owned();
            } else if active_turn && is_blocked {
                title = "Athelia connection needs attention for the next message".to_owned();
                detail = "This response keeps running. Choose Retry setup to apply your saved Athelia connection; you do not need to sign in again. Your draft and history are preserved.".to_owned();
            }
            let busy = matches!(
                s.kernel.slots.try_untracked(&INFERENCE_SLOT).map(|i| &i.state),
                Some(State::Connected { .. } | State::Blocked { .. })
            );
            let mut banner = design::card_surface(p)
                .key("athelia-required-connection")
                .role("status")
                .w_full()
                .max_w(session_view::style::dock_w())
                .padding(10.0)
                .gap(4.0)
                .child(text(title).font(LABEL).color(p.text).wrap().w_full())
                .child(text(detail).font(SMALL).color(p.muted).wrap().w_full());
            if is_blocked {
                // Blocked retains the saved grant; retry setup must never restart browser auth.
                banner = banner.child(
                    row().key("athelia-required-actions").gap(8.0).child(shell_button(
                        p,
                        "athelia-required-retry",
                        "Retry setup",
                        true,
                        false,
                        |s, tx| reconcile_now(s, tx),
                    )),
                );
            } else if can_connect && s.live() {
                let label = if dialog_open(s) { "Open sign-in" } else { "Sign in with Athelia" };
                let on_press: fn(&mut App, &mut Tx) = if dialog_open(s) { open_connect } else { continue_connect };
                banner = banner.child(
                    row().key("athelia-required-actions").gap(8.0).child(shell_button(p, "athelia-required-continue", label, true, false, on_press)),
                );
            } else if busy && dialog_open(s) {
                banner = banner.child(
                    row().key("athelia-required-actions").gap(8.0).child(shell_button(p, "athelia-required-open", "Sign in details", false, false, open_connect)),
                );
            }
            Some(banner)
        }
        DeliveryBlock::Model => Some(
            design::card_surface(p)
                .key("athelia-required-model")
                .role("status")
                .w_full()
                .max_w(session_view::style::dock_w())
                .padding(10.0)
                .gap(4.0)
                .child(text("Choose an Athelia model to send").font(LABEL).color(p.text))
                .child(
                    text("Only connected Athelia provider models can send requests in this build. Your draft is preserved.")
                        .font(SMALL)
                        .color(p.muted)
                        .wrap()
                        .w_full(),
                ),
        ),
    }
}

/// Settings account-card section for the inference connection.
pub(crate) fn settings_section(s: &App, p: &Pal) -> El {
    let (title, body, actions) = state_actions(s, p);
    let mut section = col()
        .key("athelia-inference-settings")
        .w_full()
        .gap(6.0)
        .pt(8.0)
        .child(
            row()
                .key("athelia-inference-head")
                .w_full()
                .center_y()
                .gap(8.0)
                .child(text("Athelia inference").font(LABEL).color(p.text).grow(1.0))
                .child(design::tonal_chip(
                    p,
                    if super::is_connected(s) { "Connected" } else { "Not connected" }.to_owned(),
                    if super::is_connected(s) { p.accent } else { p.muted },
                )),
        )
        .child(text(title).font(SMALL).color(p.text).wrap().w_full())
        .child(text(body).font(SMALL).color(p.muted).wrap().w_full());
    if let Some(notice) = maybe_notice(p, match ui_state(s) {
        Some(State::Connected { notice, .. }) => notice.as_deref(),
        _ => None,
    }) {
        section = section.child(notice);
    }
    if !actions.is_empty() {
        section = section.child(row().key("athelia-inference-actions").w_full().gap(8.0).wrap().children(actions));
    }
    section
}


